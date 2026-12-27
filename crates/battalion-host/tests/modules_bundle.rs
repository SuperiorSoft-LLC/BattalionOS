// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1 step 5 (CI side): a bundle written by `packaging/build-modules.ps1` is what the OS lays down at first start.
//! Run against a real bundle: `BOS_MODULE_BUNDLE=<OutDir>` (the folder holding `modules\`) and `BOS_MODULE_PUBKEY=<the key it was
//! signed with: tauri.conf.json's form or a .pub>`. Without them the test only proves an empty bundle lays down nothing.
#![cfg(feature = "wasm")]
use battalion_host::modhost as boot;
use battalion_host::modules::notices_slot;
use battalion_host::Paths;

mod common;

#[test]
fn a_build_modules_bundle_lays_down_verifies_and_serves() {
    let root = common::TestDir::new("bos-modbundle");
    let paths = Paths::new(root.join("home"));
    paths.ensure().unwrap();
    let (Ok(bundle), Ok(key)) = (std::env::var("BOS_MODULE_BUNDLE"), std::env::var("BOS_MODULE_PUBKEY")) else {
        assert!(boot::lay_down_bundled(&paths, "x", &root.join("none")).is_empty());
        return;
    };
    // The key as tauri.conf.json carries it (base64 of a .pub text) or the .pub text: the OS key line.
    let key = {
        use base64::Engine;
        let text = base64::engine::general_purpose::STANDARD.decode(key.trim()).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or(key);
        text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("untrusted comment")).unwrap().to_string()
    };
    let modules = std::path::Path::new(&bundle).join("modules");
    let laid = boot::lay_down_bundled(&paths, &key, &modules);
    assert!(!laid.is_empty(), "the bundle holds no module");
    for (label, r) in &laid {
        assert!(r.is_ok(), "{label}: {r:?}");
    }
    let slots = vec![notices_slot(&paths)];
    let booted = boot::boot(&paths, &slots, &key);
    assert!(booted.iter().any(|(id, _, r)| id == "notices" && r.is_ok()), "{booted:?}");
    // A second lay-down leaves the installed version alone; a wrong key refuses the bundle.
    assert!(boot::lay_down_bundled(&paths, &key, &modules).iter().all(|(_, r)| r.is_ok()));
    let other = Paths::new(root.join("other"));
    other.ensure().unwrap();
    assert!(boot::lay_down_bundled(&other, "RWQwrongkeywrongkeywrongkeywrongkeywrongkeywrongkey12", &modules).iter().all(|(_, r)| r.is_err()));
}
