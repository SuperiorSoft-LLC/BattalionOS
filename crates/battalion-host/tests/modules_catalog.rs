// SPDX-License-Identifier: MPL-2.0
//! MOD-CATALOG-1: the `catalog.` slot gives `install_from_index` its fetch. A local test feed (a temp folder in the local repo's
//! `modules-index.json` format, read through `file:` urls; no network, no port) offers signed modules: a newer one is fetched,
//! verified and swapped in; a tampered one, one signed by another key and an unsigned one are refused; an unreachable feed leaves
//! the serving module alone; a swap of the catalog itself keeps the sources and the last sync. Feeds are data (`armory.*` in os.json).
#![cfg(feature = "wasm")]

#[path = "../src/test_dir.rs"]
mod test_dir;

use battalion_host::armory::catalogmod::{os_caller, CatalogModule, ModuleSync, PERMISSION, PREFIX};
use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::DefaultFetcher;
use battalion_host::caps::{Dispatch, Events};
use battalion_host::hostcall::HostBus;
use battalion_host::modhost::swap_installed;
use battalion_host::modules::{Module, ModuleSettings, Slot};
use battalion_host::armory::pcnotices::PcNoticesModule;
use battalion_host::Paths;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// The wasm of `modules/pcnotices` (a module that is fed to the OS here; the catalog's own is the compiled-in one), built once.
fn wasm() -> &'static Vec<u8> {
    static BUILT: OnceLock<Vec<u8>> = OnceLock::new();
    BUILT.get_or_init(|| {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/pcnotices");
        let dir = crate::test_dir::TestDir::new("bos-catalog1-wasm-build");
        let mut cmd = std::process::Command::new("cargo");
        cmd.current_dir(&src).env("CARGO_TARGET_DIR", &dir).args(["build", "--release", "--target", "wasm32-unknown-unknown", "--quiet"]);
        assert!(cmd.status().expect("cargo runs").success());
        std::fs::read(dir.join("wasm32-unknown-unknown/release/bos_module_pcnotices.wasm")).unwrap()
    })
}

struct World {
    _dir: tempfile::TempDir,
    paths: Paths,
    repo: PathBuf,
    key: DeviceKey,
    /// The module being fed (`pcnotices.`), at 1.0.0 built in.
    fed: Arc<Slot>,
    catalog: Arc<Slot>,
}

fn manifest(version: &str) -> String {
    format!(r#"{{"id":"pcnotices","version":"{version}","category":"notifications","prefix":"pcnotices.","provides":[{{"api":"bos.pcnotices","version":"1.0.0"}}],"permissions":["pclink"],"runtime":"wasm","entry":"module.wasm"}}"#)
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("mods")).unwrap();
    // the feed is DATA: the local repo's folder in os.json, no url in the code
    std::fs::write(paths.os_json(), json!({ "armory": { "localRepos": [{ "name": "test", "path": repo.to_string_lossy() }], "sources": ["file:///c/cat.json"] } }).to_string()).unwrap();
    let settings = ModuleSettings { state_write_ms: 0, ..ModuleSettings::default() };
    let bus = HostBus::with_settings(&paths, settings.clone());
    let dispatch = Arc::new(Dispatch::new(vec![], Events::new(4)));
    bus.bind(&dispatch);
    std::mem::forget(dispatch);
    bus.grant("pcnotices", &["pclink".into()]).unwrap();
    let fed = Slot::new("pcnotices.", Some("os.pcnotices"), Arc::new(PcNoticesModule::new(paths.clone())), settings.clone()).unwrap();
    fed.set_host(bus);
    let key = DeviceKey::generate().unwrap();
    let (k, slots, p) = (key.public_line(), vec![fed.clone()], paths.clone());
    let swapper: battalion_host::armory::catalogmod::Swapper = Arc::new(move |id, v| swap_installed(&p, &slots, &k, id, v));
    let sync = ModuleSync { key: key.public_line(), fetcher: Arc::new(DefaultFetcher { timeout_ms: 2000, allow_loopback_http: false }), swapper };
    let catalog = Slot::new(PREFIX, Some(PERMISSION), Arc::new(CatalogModule::new("1.0.0", &paths, Some(sync))), settings).unwrap();
    World { _dir: dir, paths, repo, key, fed, catalog }
}

/// Put `version` in the feed folder, signed by `signer`, and (re)write the index to list exactly the given entries.
fn publish(w: &World, entries: &[(&str, &[u8], &DeviceKey, bool)]) {
    let mut list = Vec::new();
    for (version, bytes, signer, signed) in entries {
        std::fs::write(w.repo.join(format!("mods/{version}.wasm")), bytes).unwrap();
        let mut e = json!({ "manifest": manifest(version), "wasm": format!("mods/{version}.wasm"), "sig": format!("mods/{version}.wasm.minisig") });
        if *signed {
            std::fs::write(w.repo.join(format!("mods/{version}.wasm.minisig")), signer.sign(bytes, "t")).unwrap();
        } else {
            e["sig"] = json!("mods/none.minisig");
        }
        list.push(e);
    }
    std::fs::write(w.repo.join("modules-index.json"), json!({ "modules": list }).to_string()).unwrap();
}

fn sync(w: &World) -> Value {
    w.catalog.call(&os_caller(), "catalog.sync_modules", &json!({})).unwrap()
}

fn result(v: &Value) -> (&str, &Value) {
    (v["feeds"][0]["modules"][0]["result"].as_str().unwrap_or(""), &v["feeds"][0]["modules"][0]["error"])
}

#[test]
fn a_newer_signed_module_in_the_feed_is_fetched_verified_and_swapped_in() {
    let w = world();
    assert_eq!(w.fed.version(), "1.0.0");
    publish(&w, &[("1.1.0", wasm(), &w.key, true)]);
    let got = sync(&w);
    assert_eq!(result(&got).0, "swapped", "{got}");
    assert_eq!(w.fed.version(), "1.1.0", "the feed's module serves now");
    assert!(w.paths.root().join("modules/pcnotices/1.1.0/module.wasm.minisig").is_file(), "installed whole");
    // the same feed again: nothing new
    assert_eq!(result(&sync(&w)).0, "present");
    assert_eq!(w.fed.version(), "1.1.0");
    // and the answer is kept
    assert_eq!(w.catalog.call(&os_caller(), "catalog.last_sync", &json!({})).unwrap()["feeds"][0]["modules"][0]["version"], "1.1.0");
}

#[test]
fn a_tampered_wrong_key_or_unsigned_module_is_refused_and_nothing_changes() {
    let w = world();
    let mut bad = wasm().clone();
    let n = bad.len() - 1;
    bad[n] ^= 0xff;
    // signed over the real bytes, served tampered
    publish(&w, &[("1.1.0", wasm(), &w.key, true)]);
    std::fs::write(w.repo.join("mods/1.1.0.wasm"), &bad).unwrap();
    let got = sync(&w);
    assert_eq!(result(&got).0, "refused", "{got}");
    assert!(result(&got).1.as_str().unwrap().contains("tampered"), "{got}");
    // signed by another key
    publish(&w, &[("1.2.0", wasm(), &DeviceKey::generate().unwrap(), true)]);
    let got = sync(&w);
    assert_eq!(result(&got).0, "refused", "{got}");
    // unsigned (the signature cannot be fetched)
    publish(&w, &[("1.3.0", wasm(), &w.key, false)]);
    let got = sync(&w);
    assert_eq!(result(&got).0, "refused", "{got}");
    assert_eq!(w.fed.version(), "1.0.0");
    assert!(!w.paths.root().join("modules/pcnotices").exists() || std::fs::read_dir(w.paths.root().join("modules/pcnotices")).unwrap().count() == 0, "nothing was installed");
}

#[test]
fn an_unreachable_feed_leaves_the_serving_module_alone() {
    let w = world();
    publish(&w, &[("1.1.0", wasm(), &w.key, true)]);
    assert_eq!(result(&sync(&w)).0, "swapped");
    std::fs::remove_file(w.repo.join("modules-index.json")).unwrap();
    let got = sync(&w);
    assert!(got["feeds"][0]["error"].is_string(), "{got}");
    assert_eq!(got["feeds"][0]["modules"], json!([]));
    assert_eq!(w.fed.version(), "1.1.0");
    // a feed that is not JSON, and one that refuses a path out of its folder, are refused the same way
    std::fs::write(w.repo.join("modules-index.json"), "nope").unwrap();
    assert!(sync(&w)["feeds"][0]["error"].is_string());
    std::fs::write(w.repo.join("modules-index.json"), json!({"modules":[{"manifest": manifest("9.9.9"), "wasm": "../x.wasm", "sig": "s"}]}).to_string()).unwrap();
    assert_eq!(result(&sync(&w)).0, "refused");
    assert_eq!(w.fed.version(), "1.1.0");
}

#[test]
fn a_catalog_swap_keeps_the_sources_and_the_last_sync() {
    let w = world();
    publish(&w, &[("1.1.0", wasm(), &w.key, true)]);
    sync(&w);
    let before = w.catalog.call(&os_caller(), "catalog.sources", &json!({})).unwrap();
    assert_eq!(before["sources"], json!(["file:///c/cat.json"]));
    assert_eq!(before["feeds"].as_array().unwrap().len(), 1, "the local repo's modules-index.json, from data");
    let next = Arc::new(CatalogModule::new("1.1.0", &w.paths, None));
    w.catalog.swap(next).unwrap();
    assert_eq!(w.catalog.version(), "1.1.0");
    assert_eq!(w.catalog.call(&os_caller(), "catalog.sources", &json!({})).unwrap(), before, "the sources are the same");
    assert_eq!(w.catalog.call(&os_caller(), "catalog.last_sync", &json!({})).unwrap()["feeds"][0]["modules"][0]["result"], "swapped", "the last sync came along");
    // the new version has no fetch of its own: it says so, and the old can be rolled back to
    assert!(w.catalog.call(&os_caller(), "catalog.sync_modules", &json!({})).is_err());
    w.catalog.rollback().unwrap();
    assert_eq!(w.catalog.version(), "1.0.0");
}

#[test]
fn feeds_are_settings() {
    let w = world();
    std::fs::write(w.paths.os_json(), json!({ "armory": { "moduleFeeds": ["https://feed.example/modules-index.json"] } }).to_string()).unwrap();
    let s = w.catalog.call(&os_caller(), "catalog.sources", &json!({})).unwrap();
    assert_eq!(s["feeds"], json!(["https://feed.example/modules-index.json"]));
    let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/armory/catalogmod.rs")).unwrap();
    let code = src.split("#[cfg(test)]").next().unwrap();
    assert!(!code.lines().filter(|l| !l.trim_start().starts_with("//")).any(|l| l.contains("127.0.0.1") || l.contains("localhost") || l.contains("https://feed")), "no host in the code");
}
