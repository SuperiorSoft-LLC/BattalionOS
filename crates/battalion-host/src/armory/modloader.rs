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

/// Env var naming one extra trusted module key (public line), for QA-signed test modules in a sandbox home.
pub const TEST_KEY_ENV: &str = "BATTALION_MODULE_TEST_KEY";

/// The extra test key, honoured ONLY when the home is not the default home (the same rule as the home guard).
pub fn test_key(paths: &Paths) -> Option<String> {
    let k = std::env::var(TEST_KEY_ENV).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())?;
    is_test_home(paths).then_some(k)
}

/// True when `paths` is a home that is NOT the default home (a sandbox / test home). Test-only hooks check this first.
pub fn is_test_home(paths: &Paths) -> bool {
    // A phone has no "default home" folder to compare with (the home is the app's private storage). A test home there is one that
    // carries the marker file `test-home`, which only `adb shell run-as` on a debuggable build can write into the app's storage.
    #[cfg(target_os = "android")]
    {
        return paths.root().join("test-home").is_file();
    }
    #[cfg(not(target_os = "android"))]
    let Some(default) = Paths::default_home() else { return false };
    #[cfg(not(target_os = "android"))]
    let same = |a: &Path, b: &Path| a.to_string_lossy().trim_end_matches(['\\', '/']).eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches(['\\', '/']));
    #[cfg(not(target_os = "android"))]
    return !same(paths.root(), default.root());
}

/// The refusal text for a failed signature check. A signature made by another key and a file changed after signing are
/// different faults (a wrong publisher vs a damaged or altered download), so the message says which.
fn refusal(kind: &str, errors: &[String]) -> String {
    let detail = errors.join("; ");
    if kind == "different key" && errors.iter().all(|e| e.contains("different key")) {
        format!("the module signature is refused: wrong key (signed by a key this OS does not trust)")
    } else if kind == "verification failed" {
        format!("the module signature is refused: tampered (the file does not match its signature)")
    } else {
        format!("the module signature is refused: {detail}")
    }
}

/// Verify the module folder `dir` against the pinned Ed25519 `key`.
pub fn load_signed(paths: &Paths, dir: &Path, key: &str) -> Result<Verified, String> {
    let text = std::fs::read_to_string(dir.join("module.json")).map_err(|e| format!("module.json: {e}"))?;
    let manifest = ModuleManifest::parse(&text)?;
    let entry = dir.join(&manifest.entry);
    let signature = std::fs::read_to_string(dir.join(format!("{}.minisig", manifest.entry))).map_err(|_| "the module is not signed (no .minisig)".to_string())?;
    let pq = std::fs::read_to_string(dir.join(format!("{}.pq", manifest.entry))).ok().map(|t| t.trim().to_string());
    let sigs = PackageSigs { sig_alg: pq.as_ref().map(|_| battalion_app_api::catalog::SIG_ALG_HYBRID), signature: &signature, signature_pq: pq.as_deref(), intro: None, rotations: &[] };
    // Every trusted key is tried (the OS key, then in a sandbox home the QA test key). "tampered" = a trusted key matched the
    // signature's key id but the file does not verify; "wrong key" = no trusted key id matched.
    let mut keys = vec![key.to_string()];
    keys.extend(test_key(paths));
    let mut errors = Vec::new();
    let mut ok = false;
    for k in &keys {
        match sig::verify_dual(paths, &entry, &sigs, k) {
            Ok(_) => {
                ok = true;
                break;
            }
            Err(e) => errors.push(format!("{e:?}")),
        }
    }
    if !ok {
        let tampered = errors.iter().any(|e| e.contains("verification failed"));
        return Err(refusal(if tampered { "verification failed" } else { "different key" }, &errors));
    }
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
        let e = load_signed(&paths, &dir, &key).unwrap_err();
        assert!(e.contains("refused") && e.contains("tampered"), "{e}");
        let (_r, paths, dir, _k) = fixture("wrongkey", false, true, "");
        let e = load_signed(&paths, &dir, &DeviceKey::generate().unwrap().public_line()).unwrap_err();
        assert!(e.contains("refused") && e.contains("wrong key"), "{e}");
    }

    #[test]
    fn a_qa_test_key_is_trusted_only_in_a_sandbox_home() {
        let (_r, paths, dir, qa) = fixture("qakey", false, true, "");
        let release = DeviceKey::generate().unwrap().public_line();
        std::env::remove_var(TEST_KEY_ENV);
        assert!(load_signed(&paths, &dir, &release).is_err(), "no test key set: the release key alone decides");
        std::env::set_var(TEST_KEY_ENV, &qa);
        assert!(load_signed(&paths, &dir, &release).is_ok(), "a sandbox home trusts the extra test key");
        let default = Paths::default_home().unwrap();
        assert!(test_key(&default).is_none(), "the default home never honours it");
        // the env var is process-wide, so the tamper / wrong-key split is checked here, not in a parallel test
        // signed by the QA key, file altered: the QA key is trusted here, so it is "tampered", not "wrong key"
        let (_r, paths, dir, qa) = fixture("qatamper", true, true, "");
        let release = DeviceKey::generate().unwrap().public_line();
        std::env::set_var(TEST_KEY_ENV, &qa);
        let e = load_signed(&paths, &dir, &release).unwrap_err();
        assert!(e.contains("tampered"), "{e}");
        // an untrusted publisher's key: neither trusted key matches
        let (_r, paths, dir, _k) = fixture("qawrong", false, true, "");
        std::env::set_var(TEST_KEY_ENV, DeviceKey::generate().unwrap().public_line());
        let e = load_signed(&paths, &dir, &release).unwrap_err();
        assert!(e.contains("wrong key"), "{e}");
        std::env::remove_var(TEST_KEY_ENV);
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
