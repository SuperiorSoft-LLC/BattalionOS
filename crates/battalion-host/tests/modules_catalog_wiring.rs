// SPDX-License-Identifier: MPL-2.0
//! MOD-CATALOG-2: what a host does at start (`catalogmod::wire` + `sync_in_background`, the two calls `Host::new` makes), over a temp
//! home. (1) A `file:` feed: the newer signed module is swapped in by the start-up sync, which runs on its own thread. (2) An HTTP
//! feed on a loopback port the OS picks (MOD-HEADLESS-1: port 0, never a fixed one; `armory.devAllowLoopbackHttp`, feeds are data in `armory.moduleFeeds`): a newer signed module is
//! fetched over HTTP and swapped in, a tampered one is refused, and a server that is down leaves the serving module alone.
#![cfg(feature = "wasm")]

#[path = "../src/test_dir.rs"]
mod test_dir;

use battalion_host::armory::catalogmod::{os_caller, sync_in_background};
use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcnotices::PcNoticesModule;
use battalion_host::hostcall::HostBus;
use battalion_host::caps::{Dispatch, Events};
use battalion_host::modules::{ModuleSettings, Slot};
use battalion_host::Paths;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

fn wasm() -> &'static Vec<u8> {
    static BUILT: OnceLock<Vec<u8>> = OnceLock::new();
    BUILT.get_or_init(|| {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/pcnotices");
        let dir = crate::test_dir::TestDir::new("bos-catalog2-wasm-build");
        let mut cmd = std::process::Command::new("cargo");
        cmd.current_dir(&src).env("CARGO_TARGET_DIR", &dir).args(["build", "--release", "--target", "wasm32-unknown-unknown", "--quiet"]);
        assert!(cmd.status().expect("cargo runs").success());
        std::fs::read(dir.join("wasm32-unknown-unknown/release/bos_module_pcnotices.wasm")).unwrap()
    })
}

fn manifest(version: &str) -> String {
    format!(r#"{{"id":"pcnotices","version":"{version}","category":"notifications","prefix":"pcnotices.","provides":[{{"api":"bos.pcnotices","version":"1.0.0"}}],"permissions":["pclink"],"runtime":"wasm","entry":"module.wasm"}}"#)
}

struct Home {
    _dir: tempfile::TempDir,
    paths: Paths,
    key: DeviceKey,
    fed: Arc<Slot>,
    catalog: Arc<Slot>,
}

/// A temp home the way a host builds it: the module being fed in a slot, the catalog wired by `wire`.
fn home(armory: Value) -> Home {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    std::fs::write(paths.os_json(), json!({ "armory": armory }).to_string()).unwrap();
    let settings = ModuleSettings { state_write_ms: 0, ..ModuleSettings::default() };
    let bus = HostBus::with_settings(&paths, settings.clone());
    let dispatch = Arc::new(Dispatch::new(vec![], Events::new(4)));
    bus.bind(&dispatch);
    std::mem::forget(dispatch);
    bus.grant("pcnotices", &["pclink".into()]).unwrap();
    let fed = Slot::new("pcnotices.", Some("os.pcnotices"), Arc::new(PcNoticesModule::new(paths.clone())), settings).unwrap();
    fed.set_host(bus);
    let key = DeviceKey::generate().unwrap();
    let (catalog, _all) = battalion_host::armory::catalogmod::wire(&paths, &[fed.clone()], &key.public_line());
    Home { _dir: dir, paths, key, fed, catalog }
}

fn sync(h: &Home) -> Value {
    h.catalog.call(&os_caller(), "catalog.sync_modules", &json!({})).unwrap()
}

fn first(v: &Value) -> (&str, &Value) {
    (v["feeds"][0]["modules"][0]["result"].as_str().unwrap_or(""), &v["feeds"][0]["modules"][0]["error"])
}

fn entry(version: &str) -> Value {
    json!({ "manifest": manifest(version), "wasm": format!("mods/{version}.wasm"), "sig": format!("mods/{version}.wasm.minisig") })
}

#[test]
fn start_up_syncs_a_file_feed_on_its_own_thread_and_swaps_the_newer_module_in() {
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join("mods")).unwrap();
    let h = home(json!({ "localRepos": [{ "name": "t", "path": repo.path().to_string_lossy() }] }));
    std::fs::write(repo.path().join("mods/1.1.0.wasm"), wasm()).unwrap();
    std::fs::write(repo.path().join("mods/1.1.0.wasm.minisig"), h.key.sign(wasm(), "t")).unwrap();
    std::fs::write(repo.path().join("modules-index.json"), json!({ "modules": [entry("1.1.0")] }).to_string()).unwrap();
    assert_eq!(h.fed.version(), "1.0.0");
    // `Host::new` does exactly this and goes on: the call returns a handle, the work is on its own thread.
    let handle = sync_in_background(h.catalog.clone(), "test");
    assert_eq!(handle.thread().name(), Some("bos-module-sync"));
    let answer = handle.join().unwrap().expect("the sync answered");
    assert_eq!(first(&answer).0, "swapped", "{answer}");
    assert_eq!(h.fed.version(), "1.1.0");
}

/// A tiny HTTP/1.1 server on loopback: `files` by path, 404 otherwise; stopped by the flag.
fn serve(files: Arc<Mutex<HashMap<String, Vec<u8>>>>, stop: Arc<AtomicBool>) -> (std::thread::JoinHandle<()>, u16) {
    let l = TcpListener::bind(("127.0.0.1", 0)).expect("a loopback port");
    let port = l.local_addr().unwrap().port();
    l.set_nonblocking(true).unwrap();
    let handle = std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            let Ok((mut s, _)) = l.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
            };
            s.set_nonblocking(false).unwrap();
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
            let body = files.lock().unwrap().get(&path).cloned();
            let (status, body) = match body {
                Some(b) => ("200 OK", b),
                None => ("404 Not Found", b"no".to_vec()),
            };
            let _ = s.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
            let _ = s.write_all(&body);
        }
    });
    (handle, port)
}

#[test]
fn an_http_feed_swaps_a_newer_signed_module_refuses_a_tampered_one_and_survives_a_dead_server() {
    let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Default::default();
    let stop = Arc::new(AtomicBool::new(false));
    let (server, port) = serve(files.clone(), stop.clone());
    let h = home(json!({ "moduleFeeds": [format!("http://127.0.0.1:{port}/modules-index.json")], "devAllowLoopbackHttp": true }));
    let put = |p: &str, b: &[u8]| {
        files.lock().unwrap().insert(p.to_string(), b.to_vec());
    };
    let index = |versions: &[&str]| json!({ "modules": versions.iter().map(|v| entry(v)).collect::<Vec<_>>() }).to_string();

    // 1. tampered: the signature is of other bytes
    let mut bad = wasm().clone();
    bad.push(0);
    put("/mods/1.1.0.wasm", &bad);
    put("/mods/1.1.0.wasm.minisig", &h.key.sign(wasm(), "t").as_bytes());
    put("/modules-index.json", index(&["1.1.0"]).as_bytes());
    let got = sync(&h);
    assert_eq!(first(&got).0, "refused", "{got}");
    assert_eq!(h.fed.version(), "1.0.0", "a tampered module never serves");

    // 2. the genuine newer module, over HTTP
    put("/mods/1.2.0.wasm", wasm());
    put("/mods/1.2.0.wasm.minisig", &h.key.sign(wasm(), "t").as_bytes());
    put("/modules-index.json", index(&["1.2.0"]).as_bytes());
    let got = sync(&h);
    assert_eq!(first(&got).0, "swapped", "{got}");
    assert_eq!(h.fed.version(), "1.2.0");
    assert!(h.paths.root().join("modules/pcnotices/1.2.0/module.wasm.minisig").is_file());

    // 3. the server goes down: the answer names the failure, the module keeps serving
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    let got = sync(&h);
    assert!(got["feeds"][0]["error"].is_string(), "{got}");
    assert_eq!(h.fed.version(), "1.2.0", "the current module keeps serving");
}

#[test]
fn http_to_loopback_stays_refused_unless_the_dev_setting_allows_it() {
    // Policy refuses before any connection, so the port only has to be a free one the OS picked.
    let port = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let h = home(json!({ "moduleFeeds": [format!("http://127.0.0.1:{port}/modules-index.json")] }));
    let got = sync(&h);
    assert!(got["feeds"][0]["error"].is_string(), "{got}");
    assert_eq!(h.fed.version(), "1.0.0");
}
