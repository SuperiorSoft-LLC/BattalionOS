// SPDX-License-Identifier: MPL-2.0
//! PCREPO-1: what is served from the "My apps" repo, read-only.
//!
//! - The catalog lists an entry only when its `publicKey` is this PC's device key (the rule of `local_catalog`), and only
//!   when every channel is a feed `apps/<id>/<name>.json` inside the repo. Channel urls are rewritten relative
//!   (`apps/<id>/stable.json`), so the phone resolves them against the server's `/v1/` base.
//! - A feed is served only when the catalog names it; its package urls are rewritten to the bare file name.
//! - A package or signature (`.bosapp`, `.minisig`, `.sig`) is served unchanged, only from `apps/<id>/` of a listed entry,
//!   after the path is canonicalised and checked to stay inside the repo.
//!
//! Names on the wire must match `[A-Za-z0-9._-]+` and not start with a dot, so `..`, separators and drive letters never
//! reach the file system. Linked repos (ARMORY-LOCAL-2) are never served.

use crate::armory::file_url_path;
use crate::paths::Paths;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

pub const PACKAGE_EXTS: &[&str] = &[".bosapp", ".minisig", ".sig"];

/// A file or id name allowed on the wire.
pub fn safe_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 200 && !s.starts_with('.') && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// The folder of the local repo named `name` under `<home>/local-repos/` (or os.json `armory.localRepos`). A linked
/// repo (its repo.json carries `path`) is not served.
pub fn find(paths: &Paths, name: &str) -> Option<PathBuf> {
    let want = name.trim();
    if let Ok(rd) = std::fs::read_dir(paths.root().join("local-repos")) {
        let mut dirs: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        for d in dirs {
            let Some(v) = std::fs::read(d.join("repo.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { continue };
            if v.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.trim().eq_ignore_ascii_case(want)) {
                let linked = v.get("path").and_then(|p| p.as_str()).is_some_and(|p| !p.trim().is_empty());
                return (!linked).then_some(d);
            }
        }
    }
    crate::armory::Settings::load(paths).local_repos.into_iter().find(|r| r.name.trim().eq_ignore_ascii_case(want) && !r.path.trim().is_empty()).map(|r| PathBuf::from(r.path))
}

fn norm(p: &str) -> String {
    let s = p.replace('\\', "/");
    s.trim_start_matches("//?/").trim_end_matches('/').to_string()
}

/// `url` (a `file:` url, or a relative path) as a path relative to `base`, with `/` separators; `None` when it is
/// outside `base`, absolute elsewhere, or names a parent.
fn relative(base: &Path, url: &str) -> Option<String> {
    let rel = if url.starts_with("file:") {
        let p = norm(&file_url_path(url)?.to_string_lossy());
        let b = norm(&base.to_string_lossy());
        if p.len() <= b.len() + 1 || !p.is_char_boundary(b.len()) || !p[..b.len()].eq_ignore_ascii_case(&b) || p.as_bytes()[b.len()] != b'/' {
            return None;
        }
        p[b.len() + 1..].to_string()
    } else if url.contains(':') || url.starts_with('/') || url.starts_with('\\') {
        return None;
    } else {
        norm(url)
    };
    rel.split('/').all(safe_name).then_some(rel)
}

/// The served catalog: the body, its ETag, and the feed files each listed id may serve.
pub struct CatalogView {
    pub body: Vec<u8>,
    pub etag: String,
    pub feeds: BTreeMap<String, BTreeSet<String>>,
}

pub fn catalog(dir: Option<&Path>, key: Option<&str>, max_bytes: u64) -> io::Result<CatalogView> {
    let mut apps = Vec::new();
    let mut feeds = BTreeMap::new();
    if let (Some(dir), Some(key)) = (dir, key) {
        let path = dir.join("catalog.json");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > max_bytes) {
            return Err(io::Error::other("catalog.json is too large"));
        }
        let v: serde_json::Value = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or(serde_json::Value::Null),
            Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::Value::Null,
            Err(e) => return Err(e),
        };
        for mut e in v.get("apps").and_then(|a| a.as_array()).cloned().unwrap_or_default() {
            let Some(id) = e.get("id").and_then(|i| i.as_str()).map(str::to_string).filter(|i| safe_name(i)) else { continue };
            if e.get("publicKey").and_then(|k| k.as_str()).map(str::trim) != Some(key.trim()) {
                continue;
            }
            let Some(chans) = e.get_mut("channels").and_then(|c| c.as_object_mut()) else { continue };
            let mut files = BTreeSet::new();
            let mut ok = !chans.is_empty();
            for url in chans.values_mut() {
                let rel = url.as_str().and_then(|u| relative(dir, u));
                match rel.as_deref().map(|r| r.split('/').collect::<Vec<_>>()) {
                    Some(parts) if parts.len() == 3 && parts[0] == "apps" && parts[1] == id && parts[2].ends_with(".json") => {
                        files.insert(parts[2].to_string());
                        *url = rel.unwrap().into();
                    }
                    _ => ok = false,
                }
            }
            if ok && !feeds.contains_key(&id) {
                feeds.insert(id, files);
                apps.push(e);
            }
        }
    }
    let body = (serde_json::to_string_pretty(&serde_json::json!({"schema": 2, "apps": apps})).unwrap() + "\n").into_bytes();
    let etag = format!("\"{}\"", Sha256::digest(&body).iter().take(16).map(|b| format!("{b:02x}")).collect::<String>());
    Ok(CatalogView { body, etag, feeds })
}

/// The feed `apps/<id>/<file>` with its package urls as bare file names (a platform whose package is elsewhere is dropped).
pub fn feed(dir: &Path, id: &str, file: &str, max_bytes: u64) -> io::Result<Vec<u8>> {
    let path = inside(dir, id, file).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if std::fs::metadata(&path)?.len() > max_bytes {
        return Err(io::Error::other("feed is too large"));
    }
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?).map_err(|_| io::Error::other("feed is not json"))?;
    let app_dir = dir.join("apps").join(id);
    if let Some(plats) = v.get_mut("platforms").and_then(|p| p.as_object_mut()) {
        plats.retain(|_, p| {
            let rel = p.get("url").and_then(|u| u.as_str()).and_then(|u| relative(&app_dir, u)).filter(|r| !r.contains('/'));
            match rel {
                Some(r) => {
                    p["url"] = r.into();
                    true
                }
                None => false,
            }
        });
    }
    Ok((serde_json::to_string_pretty(&v).unwrap() + "\n").into_bytes())
}

/// `<dir>/apps/<id>/<file>`, canonicalised, when it is a file that stays inside `<dir>`.
pub fn inside(dir: &Path, id: &str, file: &str) -> Option<PathBuf> {
    if !safe_name(id) || !safe_name(file) {
        return None;
    }
    let root = std::fs::canonicalize(dir).ok()?;
    let p = std::fs::canonicalize(dir.join("apps").join(id).join(file)).ok()?;
    (p.starts_with(&root) && p.is_file()).then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_names_refuse_traversal() {
        for bad in ["", ".", "..", "../x", "a/b", "a\\b", "C:x", ".hidden", "a b", "%2e%2e"] {
            assert!(!safe_name(bad), "{bad}");
        }
        assert!(safe_name("notes-1.2.0-windows-x64.bosapp.minisig"));
    }

    #[test]
    fn relative_urls_stay_inside_the_base() {
        let base = Path::new("C:/bos/local-repos/my-apps");
        assert_eq!(relative(base, "file:///C:/bos/local-repos/my-apps/apps/x/stable.json").as_deref(), Some("apps/x/stable.json"));
        assert_eq!(relative(base, "file:///c:/BOS/local-repos/my-apps/apps/x/stable.json").as_deref(), Some("apps/x/stable.json"));
        assert_eq!(relative(base, "file:///C:/bos/local-repos/my-apps-2/apps/x/stable.json"), None);
        assert_eq!(relative(base, "file:///C:/bos/local-repos/my-apps/apps/../../x.json"), None);
        assert_eq!(relative(base, "https://example.com/apps/x/stable.json"), None);
        assert_eq!(relative(base, "apps/x/stable.json").as_deref(), Some("apps/x/stable.json"));
        assert_eq!(relative(base, "/etc/passwd"), None);
    }
}
