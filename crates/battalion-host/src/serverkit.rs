// SPDX-License-Identifier: MPL-2.0
//! SERVER-KIT-1 (docs/server-install.md, "From your desktop"): the server kit, one signed file that sets up a new server.
//!
//! A kit is the server package a paired server is updated with (`packaging/server/make-bundle.sh`, feed key
//! [`SERVER_PLATFORM_KEY`]) that also holds the installer and the apps of `packaging/server/kit-apps.json`. So it comes from the same
//! source, under the same signature, and is updated like it.
//!
//! [`check`] is the one answer to "may this file set up a server": the desktop asks it before anything is sent, and the kit's own
//! `bos-server kit-check` asks it again on the server before the installer runs as root. The signature comes first: nothing is read
//! out of a file that is not signed.

use crate::armory::osupdate::{verify_os_package, OsFeed};
use crate::armory::sent::SentSigs;
use crate::osupdate::SERVER_PLATFORM_KEY;
use crate::{peerupdate, Paths};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;

/// Beside a kit: what it is and its signatures ([`About`]).
pub const ABOUT_FILE: &str = "kit.json";
pub const INSTALLER: &str = "install.sh";
const APP_PLATFORM: &str = "linux-x86_64";
/// VERSION and PLATFORM hold one short line.
const MAX_LINE: u64 = 4096;

/// What travels with a kit. Nothing in it is believed: the signatures are checked, and the version is read from inside as well.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct About {
    pub version: String,
    pub sigs: SentSigs,
}

/// A kit that passed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Kit {
    pub version: String,
    pub sha256: String,
    pub size: u64,
}

/// `packaging/server/kit-apps.json`.
pub fn apps() -> Vec<String> {
    #[derive(Deserialize)]
    struct List {
        apps: Vec<String>,
    }
    serde_json::from_str::<List>(include_str!("../../../packaging/server/kit-apps.json")).expect("kit-apps.json").apps
}

/// Is `file` a whole server kit, signed by the key this BattalionOS trusts (`feed`, and the pins of the home at `trust`)?
/// The errors are for the person.
pub fn check(trust: &Paths, feed: &OsFeed, about: &About, file: &Path) -> Result<Kit, String> {
    if feed.platform != SERVER_PLATFORM_KEY {
        return Err(format!("the server kit is checked as {SERVER_PLATFORM_KEY}, not {}", feed.platform));
    }
    if !peerupdate::valid_version(&about.version) {
        return Err("the server kit names no version".into());
    }
    let unreadable = |e: std::io::Error| format!("the server kit cannot be read: {e}");
    std::fs::create_dir_all(trust.root()).map_err(unreadable)?;
    let size = std::fs::metadata(file).map_err(unreadable)?.len();
    verify_os_package(trust, feed, &about.sigs.to_os(&about.version), file).map_err(|e| format!("the server kit is not signed by a key this BattalionOS trusts ({e})"))?;
    let inside = Inside::read(file).map_err(|e| format!("the server kit cannot be unpacked: {e}"))?;
    if inside.platform != SERVER_PLATFORM_KEY {
        return Err(format!("this file is for '{}', not for a server", inside.platform));
    }
    if inside.version != about.version {
        return Err(format!("the server kit holds BattalionOS {}, not {} as it says", inside.version, about.version));
    }
    for f in ["bin/bos-server", "ui/index.html"] {
        if !inside.files.contains(f) {
            return Err(format!("the server kit has no {f}"));
        }
    }
    if !inside.files.contains(INSTALLER) {
        return Err(format!("this server package (BattalionOS {}) can update a server but not set up a new one: it has no installer. Use a newer one", inside.version));
    }
    let missing: Vec<String> = apps().into_iter().filter(|id| !inside.has_app(id)).collect();
    if !missing.is_empty() {
        return Err(format!("the server kit lacks the Linux package of: {}", missing.join(", ")));
    }
    Ok(Kit { version: inside.version, sha256: peerupdate::sha256_file(file).map_err(unreadable)?, size })
}

struct Inside {
    version: String,
    platform: String,
    /// The regular files, without a leading `./`.
    files: BTreeSet<String>,
}

impl Inside {
    fn read(file: &Path) -> std::io::Result<Inside> {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(std::io::BufReader::new(std::fs::File::open(file)?)));
        let mut v = Inside { version: String::new(), platform: String::new(), files: BTreeSet::new() };
        for e in tar.entries()? {
            let mut e = e?;
            if !e.header().entry_type().is_file() {
                continue;
            }
            let name = e.path()?.to_string_lossy().trim_start_matches("./").to_string();
            if name == "VERSION" || name == "PLATFORM" {
                let mut s = String::new();
                e.by_ref().take(MAX_LINE).read_to_string(&mut s)?;
                let line = s.lines().next().unwrap_or("").trim().to_string();
                *(if name == "VERSION" { &mut v.version } else { &mut v.platform }) = line;
            }
            v.files.insert(name);
        }
        Ok(v)
    }

    /// The app's package with its signature beside it.
    fn has_app(&self, id: &str) -> bool {
        self.files.iter().any(|f| {
            let Some(name) = f.strip_prefix("bundled/") else { return false };
            crate::armory::bundled::parse_name(name, APP_PLATFORM).is_some_and(|(i, _)| i == id) && self.files.contains(&format!("{f}.minisig"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use std::path::PathBuf;

    fn b64(b: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(b)
    }

    /// A throwaway minisign key.
    struct Key(ed25519_dalek::SigningKey);
    impl Key {
        fn new(seed: u8) -> Key {
            Key(ed25519_dalek::SigningKey::from_bytes(&[seed; 32]))
        }
        fn public(&self) -> String {
            let mut b = b"Ed".to_vec();
            b.extend([9u8; 8]);
            b.extend(self.0.verifying_key().to_bytes());
            b64(format!("untrusted comment: test\n{}\n", b64(&b)).as_bytes())
        }
        fn sign(&self, data: &[u8]) -> String {
            use blake2::Digest;
            use ed25519_dalek::Signer;
            let sig = self.0.sign(&blake2::Blake2b512::digest(data)).to_bytes();
            let mut bin = b"ED".to_vec();
            bin.extend([9u8; 8]);
            bin.extend(sig);
            let global = self.0.sign(&[&sig[..], b"t"].concat()).to_bytes();
            b64(format!("untrusted comment: test\n{}\ntrusted comment: t\n{}\n", b64(&bin), b64(&global)).as_bytes())
        }
    }

    struct World {
        tmp: tempfile::TempDir,
        key: Key,
    }

    impl World {
        fn new() -> World {
            World { tmp: tempfile::tempdir().unwrap(), key: Key::new(7) }
        }
        /// A whole kit of `version`, changed by `change` before it is packed and signed by `signer`.
        fn kit(&self, version: &str, signer: &Key, change: impl Fn(&mut Vec<(String, String)>)) -> (PathBuf, About) {
            let mut files: Vec<(String, String)> = [("VERSION", version), ("PLATFORM", "linux-x86_64-server\n"), ("bin/bos-server", "x"), ("ui/index.html", "x"), ("install.sh", "x")].map(|(n, t)| (n.to_string(), t.to_string())).into();
            for a in apps() {
                files.push((format!("bundled/{a}-1.2.0-dev.1-linux-x86_64.bosapp"), "x".into()));
                files.push((format!("bundled/{a}-1.2.0-dev.1-linux-x86_64.bosapp.minisig"), "x".into()));
            }
            change(&mut files);
            let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
            for (n, t) in &files {
                let mut h = tar::Header::new_gnu();
                h.set_size(t.len() as u64);
                h.set_mode(0o644);
                tar.append_data(&mut h, format!("./{n}"), t.as_bytes()).unwrap();
            }
            let bytes = tar.into_inner().unwrap().finish().unwrap();
            let f = self.tmp.path().join("kit.tar.gz");
            std::fs::write(&f, &bytes).unwrap();
            (f, About { version: version.trim().into(), sigs: SentSigs { signature: signer.sign(&bytes), ..Default::default() } })
        }
        fn check(&self, (file, about): &(PathBuf, About)) -> Result<Kit, String> {
            let feed = OsFeed { url: String::new(), pubkey: self.key.public(), platform: SERVER_PLATFORM_KEY.into() };
            check(&Paths::new(self.tmp.path().join("trust")), &feed, about, file)
        }
    }

    #[test]
    fn a_whole_signed_kit_passes_and_says_what_it_is() {
        let w = World::new();
        let k = w.kit("0.3.0\n", &w.key, |_| ());
        let got = w.check(&k).unwrap();
        assert_eq!((got.version.as_str(), got.size), ("0.3.0", std::fs::metadata(&k.0).unwrap().len()));
        assert_eq!(got.sha256, peerupdate::sha256_file(&k.0).unwrap());
    }

    #[test]
    fn another_key_or_one_changed_byte_is_refused_before_anything_is_read() {
        let w = World::new();
        assert!(w.check(&w.kit("0.3.0", &Key::new(8), |_| ())).unwrap_err().contains("not signed by a key"));
        let k = w.kit("0.3.0", &w.key, |_| ());
        let mut b = std::fs::read(&k.0).unwrap();
        *b.last_mut().unwrap() ^= 1;
        std::fs::write(&k.0, b).unwrap();
        assert!(w.check(&k).unwrap_err().contains("not signed by a key"));
        // Signed by nobody and no archive either: the signature is what it fails on.
        std::fs::write(&k.0, "not a kit").unwrap();
        assert!(w.check(&k).unwrap_err().contains("not signed by a key"));
    }

    #[test]
    fn a_signed_package_that_cannot_set_up_a_server_says_why() {
        let w = World::new();
        let without = |name: &'static str| move |f: &mut Vec<(String, String)>| f.retain(|(n, _)| !n.starts_with(name));
        let set = |name: &'static str, text: &'static str| move |f: &mut Vec<(String, String)>| f.iter_mut().filter(|(n, _)| n == name).for_each(|(_, t)| *t = text.into());
        let why = |k: (PathBuf, About)| w.check(&k).unwrap_err();
        assert!(why(w.kit("0.3.0", &w.key, without("install.sh"))).contains("can update a server but not set up a new one"));
        assert!(why(w.kit("0.3.0", &w.key, without("bundled/services"))).ends_with("the Linux package of: services"));
        assert!(why(w.kit("0.3.0", &w.key, |f| f.retain(|(n, _)| !(n.contains("/files-") && n.ends_with(".minisig"))))).ends_with("the Linux package of: files"));
        assert!(why(w.kit("0.3.0", &w.key, set("PLATFORM", "linux-x86_64"))).contains("not for a server"));
        assert!(why(w.kit("0.3.0", &w.key, set("VERSION", "0.2.0"))).contains("holds BattalionOS 0.2.0, not 0.3.0"));
        assert!(why(w.kit("0.3.0", &w.key, without("bin/"))).contains("no bin/bos-server"));
    }
}
