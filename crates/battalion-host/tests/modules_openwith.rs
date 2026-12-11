// SPDX-License-Identifier: MPL-2.0
//! MOD-OPENWITH-1: the open-with module as a real wasm file (built from `modules/openwith`), behind the same slot as the
//! compiled-in one: served by wasm, swapped built-in <-> wasm with the defaults kept, a restart that keeps them, and a bad
//! version that rolls back. The wasm has no host calls (it imports nothing).
#![cfg(feature = "wasm")]

use battalion_host::caps::Caller;
use battalion_host::modules::wasm::WasmModuleImpl;
use battalion_host::modules::{openwith_slot, ModuleSettings, Slot};
use battalion_host::Paths;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

fn build(feature: &str, out: &Path) -> Vec<u8> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/openwith");
    let dir = out.join(if feature.is_empty() { "v1" } else { feature });
    let mut cmd = std::process::Command::new("cargo");
    cmd.current_dir(&src).env("CARGO_TARGET_DIR", &dir).args(["build", "--release", "--target", "wasm32-unknown-unknown", "--quiet"]);
    if !feature.is_empty() {
        cmd.args(["--features", feature]);
    }
    assert!(cmd.status().expect("cargo runs").success(), "build {feature}");
    std::fs::read(dir.join("wasm32-unknown-unknown/release/bos_module_openwith.wasm")).unwrap()
}

fn os() -> Caller {
    Caller { id: "os".into(), permissions: vec!["os.openwith".into()], user: battalion_host::UserId::owner() }
}
fn apps() -> Value {
    json!([{"id": "notes", "name": "Notes", "ui": true, "fileTypes": [{"label": "Markdown", "extensions": ["md"]}]},
           {"id": "viewer", "name": "Viewer", "ui": true, "fileTypes": [{"label": "Text", "mime": ["text/*"]}]}])
}
fn wasm(version: &str, bytes: &[u8], s: &ModuleSettings) -> Arc<WasmModuleImpl> {
    Arc::new(WasmModuleImpl::new(version, bytes, s).expect("the wasm loads"))
}

#[test]
fn wasm_serves_swaps_with_the_defaults_restarts_and_rolls_back() {
    let out = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().join("home"));
    paths.ensure().unwrap();
    let settings = ModuleSettings { state_write_ms: 0, max_errors: 2, ..ModuleSettings::default() };
    let (v1, v2, bad) = (build("", out.path()), build("v2", out.path()), build("bad", out.path()));

    let slot = openwith_slot(&paths);
    let c = os();
    slot.call(&c, "openwith.set", &json!({"ext": "md", "app": "notes"})).unwrap();

    // built-in 1.0.0 -> wasm 1.1.0: served by wasm, the defaults came along
    slot.swap(wasm("1.1.0", &v1, &settings)).unwrap();
    assert_eq!(slot.version(), "1.1.0");
    assert_eq!(slot.call(&c, "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes"}));
    assert_eq!(slot.call(&c, "openwith.decide", &json!({"ext": "md", "apps": apps()})).unwrap(), json!({"open": "notes"}));
    assert_eq!(slot.call(&c, "openwith.decide", &json!({"ext": "txt", "apps": apps()})).unwrap()["choose"][0]["id"], "viewer", "text/* by mime");
    assert_eq!(slot.call(&c, "openwith.decide", &json!({"ext": "png", "apps": apps()})).unwrap_err().code, "no_app");
    slot.call(&c, "openwith.set", &json!({"ext": "txt", "app": "viewer"})).unwrap();

    // wasm 1.1.0 -> wasm 1.2.0 (new code): still the same defaults
    slot.swap(wasm("1.2.0", &v2, &settings)).unwrap();
    assert_eq!(slot.call(&c, "openwith.decide", &json!({"ext": "md", "apps": apps()})).unwrap()["by"], "1.2.0", "the new code runs");
    assert_eq!(slot.call(&c, "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes", "txt": "viewer"}));

    // a restart while the wasm serves: a fresh slot (the built-in) reads the persisted defaults
    slot.flush();
    let again = openwith_slot(&paths);
    assert_eq!(again.call(&c, "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes", "txt": "viewer"}));
    drop(again);

    // a bad wasm: healthy at the swap, traps on its calls -> back to 1.2.0 with the defaults, never tried again
    let s = Slot::new("openwith.", None, wasm("1.2.0", &v2, &settings), settings.clone()).unwrap();
    s.persist(paths.module_state("openwith"));
    s.swap(wasm("1.3.0", &bad, &settings)).unwrap();
    assert_eq!(s.version(), "1.3.0");
    for _ in 0..2 {
        assert!(s.call(&c, "openwith.defaults", &json!({})).is_err(), "the bad version traps");
    }
    assert_eq!(s.version(), "1.2.0", "rolled back");
    assert_eq!(s.call(&c, "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes", "txt": "viewer"}));
    assert!(s.swap(wasm("1.3.0", &bad, &settings)).is_err(), "a rolled-back version is not retried");
}
