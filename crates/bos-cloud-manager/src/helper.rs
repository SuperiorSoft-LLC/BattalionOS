// SPDX-License-Identifier: MPL-2.0
//! Helper modes (design section 7.4): the manager runs a short-lived container from its own image with the volumes it
//! needs mounted, and one of these modes does the file work. Reusing the manager image means no extra image to pull,
//! sign or trust. The engine (CM-A11) starts the helper containers; this module is the work inside them.
//!
//! - `snapshot`: each `--volume <name>=<dir>` becomes `<out>/<name>.tar.zst`; `<out>/manifest.json` gets the caller's
//!   `--meta` object plus `files: {<name>.tar.zst: {sha256, bytes}}`.
//! - `restore`: checks every archive against `manifest.json`, then empties each target dir and unpacks into it.
//!   Ownership and modes are kept (a Postgres data dir must stay owned by its user).
//! - `write-secret`: stdin into `<dir>/<name>` (mode 0400), atomically. The value never reaches argv or the log.

use battalion_host::store;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

/// Helper limits and choices. Defaults are the cheapest that work.
#[derive(Debug, Clone)]
pub struct HelperSettings {
    /// zstd level (`--level`).
    pub level: i32,
    /// The largest secret `write-secret` accepts (`--max-secret-bytes`).
    pub max_secret_bytes: usize,
}

impl Default for HelperSettings {
    fn default() -> Self {
        HelperSettings { level: 3, max_secret_bytes: 64 * 1024 }
    }
}

/// A volume name used as a file name: `[a-z0-9][a-z0-9_.-]*`, no `..`.
fn safe_name(name: &str) -> io::Result<&str> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && !name.contains("..")
        && name.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-'));
    if ok {
        Ok(name)
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, format!("not a safe name: {name:?}")))
    }
}

/// Parse `<name>=<dir>`.
pub fn parse_volume(arg: &str) -> io::Result<(String, PathBuf)> {
    let (n, d) = arg.split_once('=').ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected <name>=<dir>"))?;
    Ok((safe_name(n)?.to_string(), PathBuf::from(d)))
}

struct HashingWriter<W: Write> {
    inner: W,
    hash: Sha256,
    bytes: u64,
}
impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hash.update(&buf[..n]);
        self.bytes += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn hex(d: impl AsRef<[u8]>) -> String {
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_file(path: &Path) -> io::Result<(String, u64)> {
    let mut f = BufReader::new(File::open(path)?);
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex(h.finalize()), total))
}

/// Write `<out>/<name>.tar.zst` for each volume and `<out>/manifest.json`. Returns the manifest.
pub fn snapshot(out: &Path, volumes: &[(String, PathBuf)], meta: Map<String, Value>, s: &HelperSettings) -> io::Result<Value> {
    std::fs::create_dir_all(out)?;
    let mut files = BTreeMap::new();
    for (name, dir) in volumes {
        let file = format!("{}.tar.zst", safe_name(name)?);
        let tmp = out.join(format!(".{file}.part"));
        let w = HashingWriter { inner: BufWriter::new(File::create(&tmp)?), hash: Sha256::new(), bytes: 0 };
        let enc = zstd::Encoder::new(w, s.level)?;
        let mut tar = tar::Builder::new(enc);
        tar.follow_symlinks(false);
        tar.mode(tar::HeaderMode::Complete);
        tar.append_dir_all(".", dir)?;
        let enc = tar.into_inner()?;
        let mut w = enc.finish()?;
        w.flush()?;
        let (sha, bytes) = (hex(w.hash.finalize()), w.bytes);
        w.inner.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        std::fs::rename(&tmp, out.join(&file))?;
        files.insert(file, json!({"sha256": sha, "bytes": bytes}));
    }
    let mut manifest = meta;
    manifest.insert("files".into(), serde_json::to_value(files)?);
    let manifest = Value::Object(manifest);
    store::write_json(&out.join("manifest.json"), &manifest)?;
    Ok(manifest)
}

/// Check each archive against `<from>/manifest.json`, then replace each target dir's contents.
pub fn restore(from: &Path, volumes: &[(String, PathBuf)]) -> io::Result<()> {
    let manifest: Value = store::read_json(&from.join("manifest.json"))?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "manifest.json is missing"))?;
    // Check every archive before touching any volume: a bad snapshot changes nothing.
    for (name, _) in volumes {
        let file = format!("{}.tar.zst", safe_name(name)?);
        let want = manifest["files"][&file]["sha256"].as_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{file} is not in manifest.json")))?;
        let (got, _) = sha256_file(&from.join(&file))?;
        if got != want {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{file} does not match its sha256 in manifest.json")));
        }
    }
    for (name, dir) in volumes {
        std::fs::create_dir_all(dir)?;
        for entry in std::fs::read_dir(dir)? {
            let p = entry?.path();
            if p.is_dir() && !p.is_symlink() {
                std::fs::remove_dir_all(&p)?;
            } else {
                std::fs::remove_file(&p)?;
            }
        }
        let f = BufReader::new(File::open(from.join(format!("{name}.tar.zst")))?);
        let mut ar = tar::Archive::new(zstd::Decoder::new(f)?);
        ar.set_preserve_permissions(true);
        ar.set_preserve_ownerships(true);
        ar.set_overwrite(true);
        // `unpack` refuses entries that would land outside `dir` (absolute paths, `..`, through a symlink).
        ar.unpack(dir)?;
    }
    Ok(())
}

/// Write stdin's bytes to `<dir>/<name>`, mode 0400. The name is an env-style or file-style name.
pub fn write_secret(dir: &Path, name: &str, input: &mut dyn Read, s: &HelperSettings) -> io::Result<()> {
    let name = safe_secret_name(name)?;
    let mut buf = Vec::new();
    input.take(s.max_secret_bytes as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > s.max_secret_bytes {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the secret is larger than --max-secret-bytes"));
    }
    let path = dir.join(name);
    store::write_atomic(&path, &buf)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400))?;
    }
    Ok(())
}

fn safe_secret_name(name: &str) -> io::Result<&str> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    if ok {
        Ok(name)
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "not a safe secret file name"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(dir: &Path) {
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), b"alpha").unwrap();
        std::fs::write(dir.join("sub/b.bin"), vec![7u8; 100_000]).unwrap();
    }

    #[test]
    fn snapshot_then_restore_round_trips_and_replaces_contents() {
        let t = tempfile::tempdir().unwrap();
        let (src, out, dst) = (t.path().join("src"), t.path().join("out"), t.path().join("dst"));
        fill(&src);
        let meta: Map<String, Value> = serde_json::from_str(r#"{"version":"1.2.0","stateSchema":2}"#).unwrap();
        let m = snapshot(&out, &[("data".into(), src.clone())], meta, &HelperSettings::default()).unwrap();
        assert_eq!(m["version"], "1.2.0");
        let sha = m["files"]["data.tar.zst"]["sha256"].as_str().unwrap();
        assert_eq!(sha, sha256_file(&out.join("data.tar.zst")).unwrap().0);
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("stale.txt"), b"old").unwrap();
        restore(&out, &[("data".into(), dst.clone())]).unwrap();
        assert!(!dst.join("stale.txt").exists());
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(std::fs::read(dst.join("sub/b.bin")).unwrap().len(), 100_000);
    }

    #[test]
    fn a_tampered_archive_changes_nothing() {
        let t = tempfile::tempdir().unwrap();
        let (src, out, dst) = (t.path().join("src"), t.path().join("out"), t.path().join("dst"));
        fill(&src);
        snapshot(&out, &[("data".into(), src)], Map::new(), &HelperSettings::default()).unwrap();
        let mut bytes = std::fs::read(out.join("data.tar.zst")).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(out.join("data.tar.zst"), bytes).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("keep.txt"), b"keep").unwrap();
        assert!(restore(&out, &[("data".into(), dst.clone())]).is_err());
        assert_eq!(std::fs::read(dst.join("keep.txt")).unwrap(), b"keep");
    }

    #[test]
    fn unsafe_names_are_refused() {
        for n in ["", "../x", "A", "a/b", "-x", "a..b"] {
            assert!(parse_volume(&format!("{n}=/tmp")).is_err(), "{n}");
        }
        assert!(parse_volume("pgdata=/v").is_ok());
        let t = tempfile::tempdir().unwrap();
        for n in ["", "../x", ".hidden", "a/b"] {
            assert!(write_secret(t.path(), n, &mut &b"v"[..], &HelperSettings::default()).is_err(), "{n}");
        }
    }

    #[test]
    fn write_secret_writes_and_enforces_the_limit() {
        let t = tempfile::tempdir().unwrap();
        let s = HelperSettings { max_secret_bytes: 4, ..Default::default() };
        write_secret(t.path(), "DB_PASSWORD", &mut &b"pass"[..], &s).unwrap();
        assert_eq!(std::fs::read(t.path().join("DB_PASSWORD")).unwrap(), b"pass");
        assert!(write_secret(t.path(), "BIG", &mut &b"12345"[..], &s).is_err());
        assert!(!t.path().join("BIG").exists());
    }
}
