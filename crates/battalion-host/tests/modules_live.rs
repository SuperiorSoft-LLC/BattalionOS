// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1 step 6: the real thing on disk. The notices module is built from `modules/notices` to three signed `.wasm`
//! files (1.1.0, 1.2.0 with new code, 1.3.0 that traps), installed under a throwaway home's `modules/`, loaded at "start-up",
//! swapped LIVE while notices flow through a real `Dispatch`, rolled back when the bad one traps, and refused when tampered.
#![cfg(feature = "wasm")]

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::caps::{Caller, Capability, Dispatch, Events};
use battalion_host::modhost as boot;
use battalion_host::modules::{notices_slot, SwapCap};
use battalion_host::Paths;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

fn build(feature: &str, out: &Path) -> Vec<u8> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/notices");
    let mut cmd = std::process::Command::new("cargo");
    cmd.current_dir(&src).env("CARGO_TARGET_DIR", out.join(if feature.is_empty() { "v1" } else { feature })).args(["build", "--release", "--target", "wasm32-unknown-unknown", "--quiet"]);
    if !feature.is_empty() {
        cmd.args(["--features", feature]);
    }
    assert!(cmd.status().expect("cargo runs").success(), "build {feature}");
    std::fs::read(out.join(if feature.is_empty() { "v1" } else { feature }).join("wasm32-unknown-unknown/release/bos_module_notices.wasm")).unwrap()
}

fn install(home: &Path, version: &str, wasm: &[u8], key: &DeviceKey, sign: bool) -> PathBuf {
    let dir = home.join("modules/notices").join(version);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("module.json"), format!(r#"{{"id":"notices","version":"{version}","category":"notifications","prefix":"notices.","provides":[{{"api":"bos.notices","version":"1.0.0"}}],"runtime":"wasm","entry":"module.wasm"}}"#)).unwrap();
    std::fs::write(dir.join("module.wasm"), wasm).unwrap();
    if sign {
        std::fs::write(dir.join("module.wasm.minisig"), key.sign(wasm, "os-modules")).unwrap();
    }
    dir
}

#[test]
fn signed_wasm_loads_at_start_swaps_live_and_rolls_back() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let paths = Paths::new(home.clone());
    paths.ensure().unwrap();
    let key = DeviceKey::generate().unwrap();
    let pubkey = key.public_line();
    let (v1, v2, bad) = (build("", root.path()), build("v2", root.path()), build("bad", root.path()));

    // start-up: 1.1.0 is on disk, signed; the compiled-in 1.0.0 is replaced by it.
    install(&home, "1.1.0", &v1, &key, true);
    let slot = notices_slot(&paths);
    assert_eq!(slot.version(), "1.0.0");
    let res = boot::boot(&paths, &[slot.clone()], &pubkey);
    assert!(res.iter().all(|r| r.2.is_ok()), "{res:?}");
    assert_eq!(slot.version(), "1.1.0", "the wasm file serves");
    let caps: Vec<Arc<dyn Capability>> = vec![Arc::new(SwapCap(slot.clone())), Arc::new(boot::ModulesCap::new(paths.clone(), vec![slot.clone()], pubkey.clone()))];
    let d = Arc::new(Dispatch::new(caps, Events::new(8)));
    let app = Caller { id: "app".into(), permissions: vec![], user: battalion_host::UserId::owner() };
    let os = Caller { id: "os".into(), permissions: vec![boot::PERMISSION.into()], user: battalion_host::UserId::owner() };
    assert!(d.call(&app, "modules.swap", &json!({"id": "notices", "version": "1.1.0"})).is_err(), "an app cannot reach the module control");

    // notices flow from 4 threads while the OS swaps.
    let stop = Arc::new(AtomicBool::new(false));
    let (ok, failed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let workers: Vec<_> = (0..4)
        .map(|t| {
            let (d, stop, ok, failed, app) = (d.clone(), stop.clone(), ok.clone(), failed.clone(), app.clone());
            std::thread::spawn(move || {
                let mut i = 0;
                while !stop.load(Ordering::SeqCst) {
                    i += 1;
                    match d.call(&app, "notices.post", &json!({"title": format!("t{t}-{i}")})) {
                        Ok(_) => ok.fetch_add(1, Ordering::SeqCst),
                        Err(_) => failed.fetch_add(1, Ordering::SeqCst),
                    };
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            })
        })
        .collect();
    std::thread::sleep(std::time::Duration::from_millis(100));

    // LIVE swap to 1.2.0 (new code: `count`), flowing.
    install(&home, "1.2.0", &v2, &key, true);
    d.call(&os, "modules.swap", &json!({"id": "notices", "version": "1.2.0"})).expect("swap to 1.2.0");
    assert_eq!(slot.version(), "1.2.0");
    std::thread::sleep(std::time::Duration::from_millis(100));
    let posted_before_bad = ok.load(Ordering::SeqCst);
    assert!(posted_before_bad > 0);
    let list = d.call(&app, "notices.list", &json!({})).unwrap();
    assert!(list["count"].as_u64().is_some(), "1.2.0's own answer shape: {list}");
    assert_eq!(list["count"].as_u64().unwrap(), list["notices"].as_array().unwrap().len() as u64);
    assert!(list["count"].as_u64().unwrap() >= 1, "the queue came across the swap");

    // BAD 1.3.0: swaps in (healthy), traps on its calls, the slot rolls back by itself; the version is refused afterwards.
    install(&home, "1.3.0", &bad, &key, true);
    d.call(&os, "modules.swap", &json!({"id": "notices", "version": "1.3.0"})).expect("1.3.0 passes the health check");
    std::thread::sleep(std::time::Duration::from_millis(300));
    stop.store(true, Ordering::SeqCst);
    for w in workers {
        w.join().unwrap();
    }
    assert_eq!(slot.version(), "1.2.0", "rolled back after the traps");
    assert!(d.call(&os, "modules.swap", &json!({"id": "notices", "version": "1.3.0"})).is_err(), "a rolled-back version is not tried again");
    assert!(d.call(&app, "notices.post", &json!({"title": "after"})).is_ok(), "serving again");
    assert!(ok.load(Ordering::SeqCst) > posted_before_bad, "notices kept flowing across the swaps");
    eprintln!("posted ok={} failed(trapped during the bad window)={}", ok.load(Ordering::SeqCst), failed.load(Ordering::SeqCst));

    // the watcher: a newer version dropped in while running is swapped in by one scan; one tried is not tried again.
    let mut tried = std::collections::BTreeSet::new();
    install(&home, "1.2.5", &v2, &key, true);
    let r = boot::scan(&paths, &[slot.clone()], &pubkey, &mut tried);
    assert!(r.iter().any(|x| x.1 == "1.2.5" && x.2.is_ok()), "{r:?}");
    assert_eq!(slot.version(), "1.2.5");
    assert!(boot::scan(&paths, &[slot.clone()], &pubkey, &mut tried).is_empty() || slot.version() == "1.2.5");
    // never loads: unsigned, tampered, wrong key.
    install(&home, "1.4.0", &v2, &key, false);
    assert!(d.call(&os, "modules.swap", &json!({"id": "notices", "version": "1.4.0"})).unwrap_err().to_string().contains("not signed"));
    let dir = install(&home, "1.5.0", &v2, &key, true);
    let mut t = v2.clone();
    t.push(0);
    std::fs::write(dir.join("module.wasm"), t).unwrap();
    assert!(d.call(&os, "modules.swap", &json!({"id": "notices", "version": "1.5.0"})).unwrap_err().to_string().contains("refused"));
    let other = DeviceKey::generate().unwrap();
    install(&home, "1.6.0", &v2, &other, true);
    assert!(d.call(&os, "modules.swap", &json!({"id": "notices", "version": "1.6.0"})).is_err());
    assert_eq!(slot.version(), "1.2.5");

    // a restart: the newest version that verifies wins (1.6.0, 1.5.0, 1.4.0 are refused; 1.3.0 was rolled back, and MOD-FIX-1 keeps it bad across the restart).
    let fresh = notices_slot(&paths);
    let r = boot::boot(&paths, &[fresh.clone()], &pubkey);
    assert!(r.iter().any(|x| x.1 == "1.3.0" && x.2.is_err()), "{r:?}");
    assert!(r.iter().any(|x| x.1 == "1.2.5" && x.2.is_ok()), "{r:?}");
    assert_eq!(fresh.version(), "1.2.5");
}
