// SPDX-License-Identifier: MPL-2.0
//! The package check, in the order that keeps a bad package from touching anything real:
//! plan (platform, contract) -> download with a size cap -> sha256 -> signature (pinned key)
//! -> unzip with path, count and size limits -> manifest (id, version, contract, minOs).
//!
//! Everything here writes only under `<home>/staging/`.

use super::*;
use crate::supervisor::platform_key;
use battalion_app_api::manifest::safe_rel_path;
use battalion_app_api::{CatalogApp, Feed, FeedPlatform, Manifest, ManifestError, CONTRACT};
use progress::Progress;
use std::io::Read;

impl Armory {
    /// Checks that need no download: the app's and the feed's contract, then the platform entry.
    pub(crate) fn plan(&self, app: &CatalogApp, feed: &Feed) -> Result<FeedPlatform> {
        if CONTRACT < app.contract.min || CONTRACT > app.contract.max {
            return Err(ArmoryError::ContractNotSupported { id: app.id.clone(), os: CONTRACT, min: app.contract.min, max: app.contract.max });
        }
        if feed.contract > CONTRACT {
            return Err(ArmoryError::ContractNotSupported { id: app.id.clone(), os: CONTRACT, min: feed.contract, max: feed.contract });
        }
        if app.platforms.as_ref().is_some_and(|p| !p.contains(&platform_key())) {
            return Err(ArmoryError::NoPlatform(platform_key()));
        }
        feed.platforms.get(&platform_key()).cloned().ok_or_else(|| ArmoryError::NoPlatform(platform_key()))
    }

    /// Download into `dest`, never more than the feed's size, and check size and sha256.
    /// A connection that dies half way is an error and leaves nothing behind.
    pub(crate) fn download(&self, plat: &FeedPlatform, dest: &Path, who: (&str, &str)) -> Result<()> {
        let r = self.download_inner(plat, dest, who);
        if r.is_err() {
            let _ = std::fs::remove_file(dest);
        }
        r
    }

    fn download_inner(&self, plat: &FeedPlatform, dest: &Path, who: (&str, &str)) -> Result<()> {
        let limit = self.settings.max_package_bytes;
        if plat.size > limit {
            return Err(ArmoryError::TooLarge { what: "package", limit });
        }
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut report = |got: u64, total: u64| self.report(Progress::bytes(who.0, who.1, got, total));
        net::fetch_to(&*self.fetcher, &plat.url, dest, net::Size::Exact(plat.size), Some(&plat.sha256), &mut report)?;
        Ok(())
    }

    /// Minisign over the package bytes, streamed, plus the ML-DSA signature when the key has a post-quantum key
    /// (PQ-SIG-1, [`sig::verify_dual`]). `key` is the pinned key.
    pub(crate) fn verify_signature(&self, file: &Path, sigs: &sig::PackageSigs, key: &str) -> Result<()> {
        sig::verify_dual(&self.paths, file, sigs, key)
    }

    /// Unzip `zip_path` into the empty-or-new folder `dest`. Refuses a path that leaves the
    /// package, a link, an encrypted or duplicate entry, and anything over the size and count
    /// limits (measured on the bytes actually written, not on what the header claims).
    pub(crate) fn unpack(&self, zip_path: &Path, dest: &Path) -> Result<()> {
        let r = self.unpack_inner(zip_path, dest);
        if r.is_err() {
            let _ = remove_tree(dest);
        }
        r
    }

    fn unpack_inner(&self, zip_path: &Path, dest: &Path) -> Result<()> {
        let st = &self.settings;
        let file = std::fs::File::open(zip_path)?;
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| ArmoryError::Zip(e.to_string()))?;
        if zip.len() > st.max_entries {
            return Err(ArmoryError::ZipLimit(format!("{} entries, limit {}", zip.len(), st.max_entries)));
        }
        std::fs::create_dir_all(dest)?;
        let mut seen = std::collections::BTreeSet::new();
        let (mut declared_total, mut written_total) = (0u64, 0u64);
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| ArmoryError::Zip(e.to_string()))?;
            let name = entry.name().map(|n| n.into_owned()).map_err(|e| ArmoryError::Zip(e.to_string()))?;
            let rel = name.trim_end_matches('/');
            if !safe_rel_path(rel) || rel.split(['/', '\\']).any(|s| s.ends_with('.') || s.ends_with(' ')) {
                return Err(ArmoryError::ZipPath(name));
            }
            if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
                return Err(ArmoryError::ZipPath(format!("{name} (a link)")));
            }
            if entry.encrypted() {
                return Err(ArmoryError::Zip(format!("{name} is encrypted")));
            }
            if !seen.insert(rel.to_lowercase()) {
                return Err(ArmoryError::ZipPath(format!("{name} (twice)")));
            }
            let target = dest.join(rel);
            if entry.is_dir() {
                std::fs::create_dir_all(&target)?;
                continue;
            }
            let declared = entry.size();
            if declared > st.max_file_bytes {
                return Err(ArmoryError::ZipLimit(format!("{name} is {declared} bytes, limit {}", st.max_file_bytes)));
            }
            declared_total = declared_total.saturating_add(declared);
            if declared_total > st.max_unpacked_bytes {
                return Err(ArmoryError::ZipLimit(format!("unpacked size over {}", st.max_unpacked_bytes)));
            }
            if let Some(p) = target.parent() {
                std::fs::create_dir_all(p)?;
            }
            let mut open = std::fs::OpenOptions::new();
            open.write(true).create_new(true);
            // BOS-LINUX-EXEC-1: of the entry's mode only "is a program" is taken, so no setuid and no group or world write.
            // The umask still applies.
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut open, if entry.unix_mode().is_some_and(|m| m & 0o111 != 0) { 0o755 } else { 0o644 });
            let mut out = open.open(&target)?;
            let wrote = std::io::copy(&mut (&mut entry).take(declared + 1), &mut out).map_err(|e| ArmoryError::Zip(format!("{name}: {e}")))?;
            if wrote > declared {
                return Err(ArmoryError::ZipLimit(format!("{name} is larger than its header says")));
            }
            written_total += wrote;
            if written_total > st.max_unpacked_bytes {
                return Err(ArmoryError::ZipLimit(format!("unpacked size over {}", st.max_unpacked_bytes)));
            }
            out.sync_all()?;
        }
        Ok(())
    }

    /// Read `app.json` of an unpacked package and hold it to what was asked for.
    pub(crate) fn check_manifest(&self, dir: &Path, id: &str, version: &str) -> Result<Manifest> {
        // Only the root is looked at. A package whose root manifest is another kind's is no app;
        // whatever else a package holds in its own folders is the app's business, not read here.
        if !dir.join("app.json").is_file() && dir.join("module.json").is_file() {
            return Err(ArmoryError::NotAnApp("its root manifest is module.json, but an app's is app.json; BattalionOS installs apps only".into()));
        }
        let text = std::fs::read_to_string(dir.join("app.json")).map_err(|e| ArmoryError::Manifest(format!("app.json: {e}")))?;
        let m = Manifest::parse(&text, &platform_key(), CONTRACT).map_err(|e| match e {
            ManifestError::ContractNotSupported { os, min, max } => ArmoryError::ContractNotSupported { id: id.into(), os, min, max },
            other => ArmoryError::Manifest(other.to_string()),
        })?;
        if m.id != id {
            return Err(ArmoryError::IdMismatch { expected: id.into(), got: m.id });
        }
        if m.version != version {
            return Err(ArmoryError::VersionMismatch { expected: version.into(), got: m.version });
        }
        if let Some(need) = &m.min_os {
            if battalion_app_api::Version::parse(need).is_some_and(|n| n > self.os_version) {
                let p = self.os_version.parts;
                return Err(ArmoryError::OsTooOld { need: need.clone(), have: format!("{}.{}.{}", p[0], p[1], p[2]) });
            }
        }
        // APP-COMPAT-1: the manifest is the last word (a feed may not say, or say wrong).
        if let Some(needs) = m.compat(&self.os_version, battalion_app_api::OS_APIS).text() {
            return Err(ArmoryError::Incompatible { id: id.into(), needs });
        }
        if let Some(spec) = m.process_for(&platform_key()) {
            if !dir.join(&spec.library).is_file() {
                return Err(ArmoryError::Manifest(format!("process library '{}' is not in the package", spec.library)));
            }
        }
        Ok(m)
    }

    /// The whole check for one package: download, verify, unpack, manifest. Returns the unpacked
    /// folder inside staging and its manifest. Cleans its staging files on failure.
    /// `carry`: privileged permissions the app keeps across this change ([`Armory::check_privileged`]).
    /// SIG-ROT-ED-1: `ed_from`, the Ed25519 key the device pins when `key` is another one: `key` must then be the end of the
    /// entry's `publicKeyRotations` chain from it ([`sig::verify_rotated`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fetch_and_check(&self, app: &CatalogApp, feed: &Feed, plat: &FeedPlatform, key: &str, ed_from: Option<&str>, op: &str, carry: &[String], steps: &mut dyn FnMut(&str) -> Result<()>) -> Result<(PathBuf, Manifest)> {
        let tag = format!("{}-{}", app.id, feed.version);
        let part = self.paths.staging().join(format!("{tag}.zip.part"));
        let dir = self.paths.staging().join(format!("{tag}.dir"));
        let _ = remove_tree(&dir);
        let run = (|| {
            steps("download")?;
            self.download(plat, &part, (&app.id, op))?;
            steps("verify")?;
            let sigs = sig::PackageSigs { sig_alg: plat.sig_alg.as_deref(), signature: &plat.signature, signature_pq: plat.signature_pq.as_deref(), intro: app.public_key_pq.as_ref(), rotations: &app.public_key_pq_rotations };
            let ed = ed_from.map(|from| sig::EdRotation { from, rotations: &app.public_key_rotations });
            sig::verify_rotated(&self.paths, &part, &sigs, key, ed)?;
            steps("unpack")?;
            self.unpack(&part, &dir)?;
            let m = self.check_manifest(&dir, &app.id, &feed.version)?;
            self.check_privileged(&m, Some(key), carry)?;
            if self.settings.pages_only {
                pages_only_check(&dir, &m)?;
            }
            Ok(m)
        })();
        let _ = std::fs::remove_file(&part);
        match run {
            Ok(m) => Ok((dir, m)),
            Err(e) => {
                let _ = remove_tree(&dir);
                Err(e)
            }
        }
    }
}

/// AND-1: what a pages-only OS (Android) refuses in an unpacked package: an `init` program, and any file
/// whose first bytes say it is native code (judged by content, never by name).
pub fn pages_only_check(dir: &Path, m: &Manifest) -> Result<()> {
    if m.init.is_some() {
        return Err(ArmoryError::PagesOnly("the app runs a program at install (init)".into()));
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            let p = e.path();
            if e.file_type()?.is_dir() {
                stack.push(p);
                continue;
            }
            let mut head = [0u8; 8];
            let n = std::fs::File::open(&p)?.read(&mut head)?;
            if let Some(kind) = native_kind(&head[..n]) {
                let rel = p.strip_prefix(dir).unwrap_or(&p).display().to_string().replace('\\', "/");
                return Err(ArmoryError::PagesOnly(format!("the package holds native code ({kind}: {rel})")));
            }
        }
    }
    Ok(())
}

/// The kind of native content these first bytes start, if any.
pub fn native_kind(head: &[u8]) -> Option<&'static str> {
    const KINDS: &[(&[u8], &str)] = &[
        (b"\x7fELF", "ELF library or program"),
        (b"dex\n", "Android dex code"),
        (b"PK\x03\x04", "JAR or APK archive"),
        (b"MZ", "Windows DLL or EXE"),
        (b"\xcf\xfa\xed\xfe", "Mach-O program"),
        (b"\xce\xfa\xed\xfe", "Mach-O program"),
        (b"\xca\xfe\xba\xbe", "Java class or Mach-O program"),
    ];
    KINDS.iter().find(|(m, _)| head.starts_with(m)).map(|(_, k)| *k)
}
