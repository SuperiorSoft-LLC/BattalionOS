// SPDX-License-Identifier: MPL-2.0
//! MOD-PCNOTICES-2: `pcnotices.` as a signed wasm module (built from `modules/pcnotices`) behind the same slot as the compiled-in
//! 1.0.0. Its only way to the PC is the granted host call `pclink.call` (here a fake PC on the dispatch, so the wasm, the bus, the
//! grants and the slot are the real ones). Covers: PC notices flow through the module via `pclink.call`; a module whose grant is
//! missing is refused at the swap and the built-in keeps serving; a swap keeps what was fetched and not acked; a bad version falls
//! back; and the grant policy (bundled + OS-signed is granted, a feed module is not, a privileged permission never is).
#![cfg(feature = "wasm")]

#[path = "../src/test_dir.rs"]
mod test_dir;

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcnotices::{os_caller, PcNoticesModule, PERMISSION, PREFIX};
use battalion_host::caps::{Caller, CapError, Capability, Dispatch, Events};
use battalion_host::hostcall::HostBus;
use battalion_host::modhost::{install_module, lay_down_bundled_with, swap_installed, ModuleFiles};
use battalion_host::modules::{Module, ModuleSettings, Slot};
use battalion_host::Paths;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

/// The wasm of `modules/pcnotices`: plain, `v2` (new code) and `bad` (traps), built once per run.
fn wasm() -> &'static (Vec<u8>, Vec<u8>, Vec<u8>) {
    static BUILT: OnceLock<(Vec<u8>, Vec<u8>, Vec<u8>)> = OnceLock::new();
    BUILT.get_or_init(|| {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/pcnotices");
        let out = crate::test_dir::TestDir::new("bos-pcnotices-wasm-build");
        let build = |feature: &str| {
            let dir = out.join(if feature.is_empty() { "v1" } else { feature });
            let mut cmd = std::process::Command::new("cargo");
            cmd.current_dir(&src).env("CARGO_TARGET_DIR", &dir).args(["build", "--release", "--target", "wasm32-unknown-unknown", "--quiet"]);
            if !feature.is_empty() {
                cmd.args(["--features", feature]);
            }
            assert!(cmd.status().expect("cargo runs").success(), "build {feature}");
            std::fs::read(dir.join("wasm32-unknown-unknown/release/bos_module_pcnotices.wasm")).unwrap()
        };
        (build(""), build("v2"), build("bad"))
    })
}

/// A paired PC that is not there: what `pclink.call` answers, recorded.
#[derive(Default)]
struct FakePc {
    /// pc id -> its queue (notices as the PC serves them).
    queue: Mutex<BTreeMap<String, Vec<Value>>>,
    /// (pc, method, path) of every call.
    seen: Mutex<Vec<(String, String, String)>>,
}

struct PcCap(Arc<FakePc>);

impl Capability for PcCap {
    fn prefix(&self) -> &'static str {
        "pclink."
    }
    fn permission(&self) -> Option<&'static str> {
        Some("pclink")
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        assert_eq!(cmd, "pclink.call");
        assert_eq!(caller.id, "module:pcnotices", "the module's own caller id");
        let (pc, method, path) = (args["pc"].as_str().unwrap().to_string(), args["method"].as_str().unwrap_or("GET").to_string(), args["path"].as_str().unwrap().to_string());
        self.0.seen.lock().unwrap().push((pc.clone(), method.clone(), path.clone()));
        let mut q = self.0.queue.lock().unwrap();
        let Some(list) = q.get_mut(&pc) else { return Err(CapError::new("refused", format!("no paired PC '{pc}'"))) };
        match (method.as_str(), path.as_str()) {
            ("GET", "v1/notices") => Ok(json!({ "status": 200, "body": { "notices": list.clone() } })),
            ("POST", "v1/notices/ack") => {
                let ids: Vec<String> = args["body"]["ids"].as_array().unwrap().iter().map(|i| i.as_str().unwrap().to_string()).collect();
                let before = list.len();
                list.retain(|n| !ids.contains(&n["id"].as_str().unwrap().to_string()));
                Ok(json!({ "status": 200, "body": { "acked": before - list.len() } }))
            }
            _ => Ok(json!({ "status": 404, "error": "no such route" })),
        }
    }
}

fn notice(id: &str, title: &str) -> Value {
    json!({ "id": id, "kind": "info", "title": title, "text": "", "at": 1 })
}

struct World {
    _dir: tempfile::TempDir,
    paths: Paths,
    bus: Arc<HostBus>,
    _dispatch: Arc<Dispatch>,
    pc: Arc<FakePc>,
    key: DeviceKey,
    slot: Arc<Slot>,
}

fn world(max_errors: usize) -> World {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    let settings = ModuleSettings { state_write_ms: 0, max_errors, ..ModuleSettings::default() };
    let bus = HostBus::with_settings(&paths, settings.clone());
    let pc = Arc::new(FakePc::default());
    pc.queue.lock().unwrap().insert("pc1".into(), vec![notice("n1", "Build done"), notice("n2", "Disk full")]);
    let dispatch = Arc::new(Dispatch::new(vec![Arc::new(PcCap(pc.clone()))], Events::new(4)));
    bus.bind(&dispatch);
    let slot = Slot::new(PREFIX, Some(PERMISSION), Arc::new(PcNoticesModule::new(paths.clone())), settings).unwrap();
    slot.set_host(bus.clone());
    World { _dir: dir, paths, bus, _dispatch: dispatch, pc, key: DeviceKey::generate().unwrap(), slot }
}

fn manifest(version: &str, permissions: &str) -> String {
    format!(r#"{{"id":"pcnotices","version":"{version}","category":"notifications","prefix":"pcnotices.","provides":[{{"api":"bos.pcnotices","version":"1.0.0"}}],"permissions":{permissions},"runtime":"wasm","entry":"module.wasm"}}"#)
}

fn files(w: &World, version: &str, wasm: &[u8], permissions: &str) -> ModuleFiles {
    ModuleFiles { manifest_json: manifest(version, permissions), wasm: wasm.to_vec(), minisig: w.key.sign(wasm, "t"), pq: None }
}

/// Install `version` signed by the world's key and swap it in (the path the OS takes for a dropped-in module).
fn load(w: &World, version: &str, wasm: &[u8]) -> Result<String, String> {
    install_module(&w.paths, &w.key.public_line(), &files(w, version, wasm, r#"["pclink"]"#))?;
    swap_installed(&w.paths, &[w.slot.clone()], &w.key.public_line(), "pcnotices", version)
}

fn fetch(w: &World) -> Result<Value, CapError> {
    w.slot.call(&os_caller(), "pcnotices.fetch", &json!({ "pcs": [{ "id": "pc1", "name": "Desk" }, { "id": "gone", "name": "Old" }] }))
}

fn pending(w: &World) -> Value {
    w.slot.call(&os_caller(), "pcnotices.pending", &json!({})).unwrap()["pending"].clone()
}

#[test]
fn pc_notices_flow_through_the_wasm_module_via_pclink_call() {
    let w = world(3);
    w.bus.grant("pcnotices", &["pclink".into()]).unwrap();
    assert_eq!(load(&w, "1.1.0", &wasm().0).unwrap(), "1.1.0");
    assert_eq!(w.slot.version(), "1.1.0", "the wasm serves");

    // fetch: the PC's notices with the PC they came from; the PC that is unpaired is skipped, not an error
    let got = fetch(&w).unwrap();
    let list = got["notices"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!((list[0]["id"].as_str(), list[0]["pc"].as_str(), list[0]["pcName"].as_str(), list[0]["title"].as_str()), (Some("n1"), Some("pc1"), Some("Desk"), Some("Build done")));
    assert_eq!(list[1]["id"], "n2");
    assert_eq!(pending(&w), json!([{ "pc": "pc1", "id": "n1" }, { "pc": "pc1", "id": "n2" }]), "fetched, not acked yet");
    // the module reached the PC only through pclink.call: a GET of v1/notices for each PC it was given
    assert_eq!(w.pc.seen.lock().unwrap().iter().map(|(p, m, u)| format!("{p} {m} {u}")).collect::<Vec<_>>(), ["pc1 GET v1/notices", "gone GET v1/notices"]);

    // ack: the PC removes it, the module forgets it; nothing to ack is no call
    assert_eq!(w.slot.call(&os_caller(), "pcnotices.ack", &json!({ "pc": "pc1", "ids": ["n1"] })).unwrap(), json!({ "acked": 1 }));
    assert_eq!(w.pc.queue.lock().unwrap()["pc1"].len(), 1);
    assert_eq!(pending(&w), json!([{ "pc": "pc1", "id": "n2" }]));
    let calls = w.pc.seen.lock().unwrap().len();
    assert_eq!(w.slot.call(&os_caller(), "pcnotices.ack", &json!({ "pc": "pc1", "ids": [] })).unwrap(), json!({ "acked": 0 }));
    assert_eq!(w.slot.call(&os_caller(), "pcnotices.ack", &json!({ "pc": "gone", "ids": ["x"] })).unwrap(), json!({ "acked": 0 }), "an unpaired PC acks nothing");
    assert_eq!(w.pc.seen.lock().unwrap().len(), calls + 1);

    // the slot is the OS's: an app (any other caller) is refused, and a call with no PC list is a bad call
    assert_eq!(battalion_host::modules::SwapCap(w.slot.clone()).permission(), Some("os.pcnotices"), "the dispatch asks for a permission no app manifest can name");
    assert_eq!(w.slot.call(&os_caller(), "pcnotices.fetch", &json!({})).unwrap_err().code, "bad_args");

    // a grant taken back applies at once: the module's calls fail with `permission`, never "no notices"
    w.bus.revoke("pcnotices", &[]).unwrap();
    assert_eq!(fetch(&w).unwrap_err().code, "permission");
}

#[test]
fn a_module_without_its_grant_is_refused_and_the_built_in_keeps_serving() {
    let w = world(3);
    let e = load(&w, "1.1.0", &wasm().0).unwrap_err();
    assert!(e.contains("pclink") && e.contains("not granted"), "{e}");
    assert_eq!(w.slot.version(), "1.0.0", "the compiled-in version still serves");
    assert_eq!(w.slot.call(&os_caller(), "pcnotices.pending", &json!({})).unwrap(), json!({ "pending": [] }));

    // a module that does not declare it is refused the same way (a grant alone is not enough), after a grant it loads
    install_module(&w.paths, &w.key.public_line(), &files(&w, "1.2.0", &wasm().0, "[]")).unwrap();
    w.bus.grant("pcnotices", &["pclink".into()]).unwrap();
    assert!(swap_installed(&w.paths, &[w.slot.clone()], &w.key.public_line(), "pcnotices", "1.2.0").is_ok(), "no declaration, nothing to check");
    assert_eq!(fetch(&w).unwrap_err().code, "permission", "but its host call is refused: declared AND granted");
}

#[test]
fn a_swap_keeps_the_queued_pc_notices() {
    let w = world(3);
    w.bus.grant("pcnotices", &["pclink".into()]).unwrap();
    load(&w, "1.1.0", &wasm().0).unwrap();
    fetch(&w).unwrap();
    let both = json!([{ "pc": "pc1", "id": "n1" }, { "pc": "pc1", "id": "n2" }]);
    assert_eq!(pending(&w), both);

    // wasm 1.1.0 -> wasm 1.2.0 (new code): what was fetched is still there, and the new code answers
    assert_eq!(load(&w, "1.2.0", &wasm().1).unwrap(), "1.2.0");
    assert_eq!(w.slot.call(&os_caller(), "pcnotices.pending", &json!({})).unwrap()["count"], 2, "the new code runs");
    assert_eq!(pending(&w), both);
    assert_eq!(w.slot.call(&os_caller(), "pcnotices.ack", &json!({ "pc": "pc1", "ids": ["n1"] })).unwrap(), json!({ "acked": 1 }));

    // wasm -> the compiled-in module: the same JSON state, so the built-in holds it too
    w.slot.swap(Arc::new(PcNoticesModule::new(w.paths.clone()))).unwrap();
    assert_eq!(pending(&w), json!([{ "pc": "pc1", "id": "n2" }]));
    // and back by a rollback
    w.slot.rollback().unwrap();
    assert_eq!(w.slot.version(), "1.2.0");
    assert_eq!(pending(&w), json!([{ "pc": "pc1", "id": "n2" }]));
    // the queue itself stays on the PC through every swap
    assert_eq!(w.pc.queue.lock().unwrap()["pc1"].len(), 1);
}

#[test]
fn a_bad_version_falls_back() {
    let w = world(2);
    w.bus.grant("pcnotices", &["pclink".into()]).unwrap();
    load(&w, "1.1.0", &wasm().0).unwrap();
    fetch(&w).unwrap();

    // healthy at the swap, traps on its calls -> back to 1.1.0 with what was queued, and it is not tried again
    assert_eq!(load(&w, "1.3.0", &wasm().2).unwrap(), "1.3.0");
    for _ in 0..2 {
        assert!(fetch(&w).is_err(), "the bad version traps");
    }
    assert_eq!(w.slot.version(), "1.1.0", "rolled back");
    assert_eq!(fetch(&w).unwrap()["notices"].as_array().unwrap().len(), 2);
    assert_eq!(pending(&w).as_array().unwrap().len(), 2);
    assert!(swap_installed(&w.paths, &[w.slot.clone()], &w.key.public_line(), "pcnotices", "1.3.0").unwrap_err().contains("rolled back before"));

    // a version that is not a module at all (the bytes do not compile) is refused at the swap; the one serving stays
    install_module(&w.paths, &w.key.public_line(), &files(&w, "1.4.0", b"not wasm", r#"["pclink"]"#)).unwrap();
    assert!(swap_installed(&w.paths, &[w.slot.clone()], &w.key.public_line(), "pcnotices", "1.4.0").is_err());
    assert_eq!(w.slot.version(), "1.1.0");

    // from the compiled-in version: a bad one falls back to 1.0.0
    let w2 = world(2);
    w2.bus.grant("pcnotices", &["pclink".into()]).unwrap();
    load(&w2, "1.3.0", &wasm().2).unwrap();
    for _ in 0..2 {
        assert!(fetch(&w2).is_err());
    }
    assert_eq!(w2.slot.version(), "1.0.0");
}

// ---- the grant policy ---------------------------------------------------------------------------------------------------------

fn bundle(w: &World, permissions: &str) -> std::path::PathBuf {
    let d = w.paths.root().join("carried").join("pcnotices").join("1.1.0");
    std::fs::create_dir_all(&d).unwrap();
    let bytes = b"\0asm\x01\0\0\0";
    std::fs::write(d.join("module.json"), manifest("1.1.0", permissions)).unwrap();
    std::fs::write(d.join("module.wasm"), bytes).unwrap();
    std::fs::write(d.join("module.wasm.minisig"), w.key.sign(bytes, "t")).unwrap();
    w.paths.root().join("carried")
}

#[test]
fn a_bundled_module_signed_by_the_os_key_is_granted_what_it_declares() {
    let w = world(3);
    let dir = bundle(&w, r#"["pclink"]"#);
    let laid = lay_down_bundled_with(&w.paths, &w.key.public_line(), &dir, &w.bus);
    assert!(laid[0].1.is_ok(), "{laid:?}");
    assert_eq!(w.bus.granted("pcnotices"), ["pclink"]);
    assert_eq!(w.bus.grant_source("pcnotices").as_deref(), Some("bundled"));
    // recorded on disk with its source, and a fresh bus reads it
    let again = HostBus::new(&w.paths);
    assert_eq!((again.granted("pcnotices"), again.grant_source("pcnotices").as_deref().map(String::from)), (vec!["pclink".to_string()], Some("bundled".to_string())));
    // a revoke stays revoked: a second lay-down (the version is installed) grants nothing again
    w.bus.revoke("pcnotices", &[]).unwrap();
    assert!(w.bus.grant_source("pcnotices").is_none());
    lay_down_bundled_with(&w.paths, &w.key.public_line(), &dir, &w.bus);
    assert!(w.bus.granted("pcnotices").is_empty());
    // a bundle the OS key does not verify installs nothing and grants nothing
    let other = world(3);
    let dir = bundle(&other, r#"["pclink"]"#);
    let laid = lay_down_bundled_with(&other.paths, &DeviceKey::generate().unwrap().public_line(), &dir, &other.bus);
    assert!(laid[0].1.is_err());
    assert!(other.bus.granted("pcnotices").is_empty());
}

#[test]
fn a_feed_or_dropped_in_module_gets_no_grant() {
    let w = world(3);
    // `install_from_index` (the feed): installed and verified, never granted
    let f = files(&w, "1.1.0", &wasm().0, r#"["pclink"]"#);
    let index = json!({ "modules": [{ "manifest": f.manifest_json, "wasm": "w", "sig": "s" }] }).to_string();
    let (bytes, sig) = (f.wasm.clone(), f.minisig.clone());
    let got = battalion_host::modhost::install_from_index(&w.paths, &w.key.public_line(), &index, &move |u| Ok(if u == "w" { bytes.clone() } else { sig.clone().into_bytes() }));
    assert!(got[0].is_ok(), "{got:?}");
    assert!(w.bus.granted("pcnotices").is_empty());
    let e = swap_installed(&w.paths, &[w.slot.clone()], &w.key.public_line(), "pcnotices", "1.1.0").unwrap_err();
    assert!(e.contains("not granted"), "{e}");
    assert_eq!(w.slot.version(), "1.0.0");
    // only `modules.grant` gives it one (source: none, i.e. not "bundled")
    w.bus.grant("pcnotices", &["pclink".into()]).unwrap();
    assert!(w.bus.grant_source("pcnotices").is_none());
    assert_eq!(swap_installed(&w.paths, &[w.slot.clone()], &w.key.public_line(), "pcnotices", "1.1.0").unwrap(), "1.1.0");
}

#[test]
fn a_privileged_permission_is_refused_even_when_a_bundled_module_declares_it() {
    let w = world(3);
    let dir = bundle(&w, r#"["pclink","keystore","process.spawn","os.modules"]"#);
    let laid = lay_down_bundled_with(&w.paths, &w.key.public_line(), &dir, &w.bus);
    assert!(laid[0].1.is_ok());
    assert_eq!(w.bus.granted("pcnotices"), ["pclink"], "the harmless one only");
    // the module that declares what no module may hold never loads, whatever it is granted
    let e = swap_installed(&w.paths, &[w.slot.clone()], &w.key.public_line(), "pcnotices", "1.1.0").unwrap_err();
    assert!(e.contains("never granted"), "{e}");
    assert_eq!(w.slot.version(), "1.0.0");
    assert!(w.bus.grant("pcnotices", &["keystore".into()]).is_err(), "modules.grant refuses it too");
    // and the module as a Module value: the built-in has no host calls to refuse
    assert_eq!(PcNoticesModule::new(w.paths.clone()).version(), "1.0.0");
}
