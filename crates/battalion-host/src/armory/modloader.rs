// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1 step 2: the signed loader of a module folder `<home>/modules/<id>/<version>/`:
//! `module.json`, the entry file (`module.wasm`) and its detached signature `<entry>.minisig` (+ optional `<entry>.pq`,
//! base64, the post-quantum signature). The one check is [`sig::verify_dual`], the same as an app package and the OS update,
//! under the key the caller pins (the OS key). Nothing of an unsigned or tampered module is returned, so it can never replace
//! a running one. The `requires` of the manifest must be APIs this OS publishes.

use super::sig::{self, PackageSigs};
use crate::modules::manifest::ModuleManifest;
use crate::Paths;
use std::path::{Path, PathBuf};

/// A verified module: its manifest and the bytes of its entry file.
#[derive(Debug)]
pub struct Verified {
    pub manifest: ModuleManifest,
    pub entry: PathBuf,
    pub bytes: Vec<u8>,
}

/// Verify the module folder `dir` against the pinned Ed25519 `key`.
pub fn load_signed(paths: &Paths, dir: &Path, key: &str) -> Result<Verified, String> {
    let text = std::fs::read_to_string(dir.join("module.json")).map_err(|e| format!("module.json: {e}"))?;
    let manifest = ModuleManifest::parse(&text)?;
    let entry = dir.join(&manifest.entry);
    let signature = std::fs::read_to_string(dir.join(format!("{}.minisig", manifest.entry))).map_err(|_| "the module is not signed (no .minisig)".to_string())?;
    let pq = std::fs::read_to_string(dir.join(format!("{}.pq", manifest.entry))).ok().map(|t| t.trim().to_string());
    let sigs = PackageSigs { sig_alg: pq.as_ref().map(|_| battalion_app_api::catalog::SIG_ALG_HYBRID), signature: &signature, signature_pq: pq.as_deref(), intro: None, rotations: &[] };
    sig::verify_dual(paths, &entry, &sigs, key).map_err(|e| format!("the module signature is refused: {e:?}"))?;
    for r in &manifest.requires {
        if battalion_app_api::compat::os_api(&r.api).is_none() {
            return Err(format!("the module requires '{}', which this OS does not publish", r.api));
        }
    }
    let bytes = std::fs::read(&entry).map_err(|e| format!("{}: {e}", manifest.entry))?;
    Ok(Verified { manifest, entry, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::armory::devicekey::DeviceKey;

    fn fixture(name: &str, tamper: bool, signed: bool, requires: &str) -> (crate::test_dir::TestDir, Paths, PathBuf, String) {
        let root = crate::test_dir::TestDir::new(&format!("bos-modload-{name}"));
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        let dir = root.join("mod");
        std::fs::create_dir_all(&dir).unwrap();
        let wasm = b"\0asm\x01\0\0\0".to_vec();
        let key = DeviceKey::generate().unwrap();
        std::fs::write(dir.join("module.json"), format!(r#"{{"id":"notices","version":"1.1.0","category":"notifications","prefix":"notices.","provides":[{{"api":"bos.notices","version":"1.0.0"}}],"requires":[{requires}],"runtime":"wasm","entry":"module.wasm"}}"#)).unwrap();
        std::fs::write(dir.join("module.wasm"), if tamper { b"\0asm\x01\0\0\0evil".to_vec() } else { wasm.clone() }).unwrap();
        if signed {
            std::fs::write(dir.join("module.wasm.minisig"), key.sign(&wasm, "t")).unwrap();
        }
        (root, paths, dir, key.public_line())
    }

    #[test]
    fn a_signed_module_loads() {
        let (_r, paths, dir, key) = fixture("ok", false, true, r#"{"api":"bos.keystore","version":"1.0.0"}"#);
        let v = load_signed(&paths, &dir, &key).unwrap();
        assert_eq!((v.manifest.id.as_str(), v.manifest.version.as_str()), ("notices", "1.1.0"));
        assert_eq!(v.bytes.len(), 8);
    }

    #[test]
    fn unsigned_tampered_or_wrong_key_never_loads() {
        let (_r, paths, dir, key) = fixture("unsigned", false, false, "");
        assert!(load_signed(&paths, &dir, &key).unwrap_err().contains("not signed"));
        let (_r, paths, dir, key) = fixture("tamper", true, true, "");
        assert!(load_signed(&paths, &dir, &key).unwrap_err().contains("refused"));
        let (_r, paths, dir, _k) = fixture("wrongkey", false, true, "");
        assert!(load_signed(&paths, &dir, &DeviceKey::generate().unwrap().public_line()).unwrap_err().contains("refused"));
    }

    #[test]
    fn a_requirement_this_os_does_not_publish_is_refused() {
        let (_r, paths, dir, key) = fixture("req", false, true, r#"{"api":"bos.nothing","version":"1.0.0"}"#);
        assert!(load_signed(&paths, &dir, &key).unwrap_err().contains("bos.nothing"));
    }

    #[test]
    fn manifest_rules() {
        let ok = r#"{"id":"notices","version":"1.0.0","category":"notifications","prefix":"notices.","runtime":"wasm","entry":"m.wasm"}"#;
        assert!(ModuleManifest::parse(ok).is_ok());
        for (from, to) in [("notifications", "tools"), ("notices.", "notices"), ("m.wasm", "../m.wasm"), ("1.0.0", "1.0"), ("wasm", "native")] {
            assert!(ModuleManifest::parse(&ok.replace(from, to)).is_err(), "{to}");
        }
    }
}
