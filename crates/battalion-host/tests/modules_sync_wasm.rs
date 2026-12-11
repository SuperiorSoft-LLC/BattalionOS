// SPDX-License-Identifier: MPL-2.0
//! MOD-SYNC-2: the sync engine as a signed wasm module (built from `modules/sync`, the host's own engine source) in the `sync.`
//! slot, behind the compiled-in 1.0.0. The phone's files are reached only through `syncfs.*` (the real cap, two temp roots) and the
//! PC only through `pclink.call` (here a fake PC on the dispatch that serves with the host's real `sync.serve.*` code on its own
//! temp home), so the wasm, the bus, the grants, the slot and both replicas are the real ones. Covers: a full round through the
//! wasm engine; a swap in the middle of a round resumes from the journal with nothing sent twice or lost; a failing canary keeps
//! the old version (and writes nothing); an old-format journal is read by the new version (and a rollback reads the new one); a
//! bad version cannot write outside the syncfs roots. Temp homes only, no port.
#![cfg(feature = "wasm")]

#[path = "../src/test_dir.rs"]
mod test_dir;

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::caps::{Caller, CapError, Capability, Dispatch, Events};
use battalion_host::collsync::module::{self as sync, os_caller, Sync};
use battalion_host::collsync::{FileReplica, Replica};
use battalion_host::hostcall::{HostBus, SyncfsCap};
use battalion_host::modhost::{install_module, swap_installed, ModuleFiles};
use battalion_host::modules::{ModuleSettings, Slot};
use battalion_host::Paths;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const PC: &str = "pc1";
const SLUG: &str = "notes";

/// The wasm of `modules/sync`: plain (1.1.0, journal format 1), `v2` (1.2.0, format 2), `bad` (1.3.0) and `badcanary` (1.4.0).
fn wasm(feature: &str) -> Vec<u8> {
    static BUILT: OnceLock<Mutex<std::collections::BTreeMap<String, Vec<u8>>>> = OnceLock::new();
    let cache = BUILT.get_or_init(Default::default);
    let mut g = cache.lock().unwrap();
    if let Some(b) = g.get(feature) {
        return b.clone();
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/sync");
    let root = crate::test_dir::TestDir::new("bos-sync-wasm-build");
    let dir = root.join(if feature.is_empty() { "v1" } else { feature });
    let mut cmd = std::process::Command::new("cargo");
    cmd.current_dir(&src).env("CARGO_TARGET_DIR", &dir).args(["build", "--release", "--target", "wasm32-unknown-unknown", "--quiet"]);
    if !feature.is_empty() {
        cmd.args(["--features", feature]);
    }
    assert!(cmd.status().expect("cargo runs").success(), "build {feature}");
    let b = std::fs::read(dir.join("wasm32-unknown-unknown/release/bos_module_sync.wasm")).unwrap();
    g.insert(feature.to_string(), b.clone());
    b
}

// ---- the PC: the host's real serving code, behind a fake pclink ----------------------------------------------------------------

struct FakePc {
    paths: Paths,
    /// Every pushed item's id, in order (a resumed round must never send one twice).
    pushed: Mutex<Vec<String>>,
    /// Every route asked for.
    seen: Mutex<Vec<String>>,
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| decode(v)))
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
        assert_eq!(caller.id, "module:sync", "the module's own caller id");
        assert_eq!(args["pc"], PC);
        let method = args["method"].as_str().unwrap_or("GET");
        let full = args["path"].as_str().unwrap();
        let (path, query) = full.split_once('?').unwrap_or((full, ""));
        let rest = path.strip_prefix("v1/collections/").expect("a collections route");
        let (slug, route) = rest.split_once('/').unwrap();
        self.0.seen.lock().unwrap().push(format!("{method} {route}"));
        let p = &self.0.paths;
        let ok = |v: Value| Ok(json!({ "status": 200, "body": v }));
        match (method, route) {
            ("GET", "changes") => {
                let limit = param(query, "limit").and_then(|l| l.parse::<u64>().ok()).unwrap_or(u32::MAX as u64);
                let v = sync::serve_cmd(p, "sync.serve.changes", &json!({ "slug": slug, "cursor": param(query, "cursor"), "limit": limit }))?;
                ok(v["page"].clone())
            }
            ("POST", "push") => {
                for i in args["body"]["items"].as_array().unwrap() {
                    self.0.pushed.lock().unwrap().push(i["id"].as_str().unwrap().to_string());
                }
                let v = sync::serve_cmd(p, "sync.serve.push", &json!({ "slug": slug, "items": args["body"]["items"] }))?;
                ok(json!({ "results": v["results"] }))
            }
            ("POST", "keep") => ok(sync::serve_cmd(p, "sync.serve.keep", &json!({ "slug": slug, "device": "phone", "docs": args["body"]["docs"] }))?),
            ("POST", "resolve") => ok(sync::serve_cmd(p, "sync.serve.resolve", &json!({ "slug": slug, "device": "phone", "id": args["body"]["id"], "rev": args["body"]["rev"] }))?),
            _ => Ok(json!({ "status": 404, "error": "no such route" })),
        }
    }
}

// ---- the world -------------------------------------------------------------------------------------------------------------------

/// A temp home with a Files root and `extra` merged into os.json.
fn home(dir: &Path, name: &str, extra: Value) -> (Paths, PathBuf) {
    let paths = Paths::new(dir.join(name).join("home"));
    paths.ensure().unwrap();
    let files = dir.join(name).join("files");
    std::fs::create_dir_all(&files).unwrap();
    let mut os = json!({ "fs": { "root": files } });
    for (k, v) in extra.as_object().unwrap() {
        os[k] = v.clone();
    }
    std::fs::write(paths.os_json(), os.to_string()).unwrap();
    (paths, files)
}

fn write_record(files: &Path, id: &str, title: &str) {
    let records = files.join("Collections").join(SLUG).join("records");
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(records.join(format!("{id}.json")), json!({ "id": id, "title": title }).to_string()).unwrap();
}

fn record_ids(files: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(files.join("Collections").join(SLUG).join("records"))
        .map(|rd| rd.flatten().filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".json").map(str::to_string)).collect())
        .unwrap_or_default();
    out.sort();
    out
}

struct World {
    dir: tempfile::TempDir,
    phone: Paths,
    phone_files: PathBuf,
    pc_files: PathBuf,
    pc: Arc<FakePc>,
    bus: Arc<HostBus>,
    _dispatch: Arc<Dispatch>,
    key: DeviceKey,
    slot: Arc<Slot>,
}

fn world(phone_extra: Value) -> World {
    let dir = tempfile::tempdir().unwrap();
    let (phone, phone_files) = home(dir.path(), "phone", phone_extra);
    let (pc_paths, pc_files) = home(dir.path(), "pc", json!({}));
    let settings = ModuleSettings { state_write_ms: 0, ..ModuleSettings::default() };
    let bus = HostBus::with_settings(&phone, settings.clone());
    let pc = Arc::new(FakePc { paths: pc_paths, pushed: Mutex::default(), seen: Mutex::default() });
    let syncfs = SyncfsCap::with_roots(phone.clone(), Some(phone_files.join("Collections")), phone.root().join("sync"), settings.syncfs_max_bytes);
    let dispatch = Arc::new(Dispatch::new(vec![Arc::new(PcCap(pc.clone())), Arc::new(syncfs)], Events::new(4)));
    bus.bind(&dispatch);
    // the `sync.` slot exactly as `collsync::module::slot` makes it, with this test's bus
    let slot = Slot::new(sync::PREFIX, Some(sync::PERMISSION), Arc::new(Sync::new("1.0.0", &phone)), settings).unwrap();
    slot.persist(phone.module_state("sync"));
    slot.set_adapter(sync::adapter(&phone));
    slot.set_host(bus.clone());
    bus.grant("sync", &["syncfs".into(), "pclink".into()]).unwrap();
    World { dir, phone, phone_files, pc_files, pc, bus, _dispatch: dispatch, key: DeviceKey::generate().unwrap(), slot }
}

fn manifest(version: &str) -> String {
    format!(r#"{{"id":"sync","version":"{version}","category":"sync","prefix":"sync.","provides":[{{"api":"bos.sync","version":"1.0.0"}}],"permissions":["syncfs","pclink"],"runtime":"wasm","entry":"module.wasm"}}"#)
}

/// Install `version` (built with `feature`) signed by the world's key and swap it in (the path the OS takes for a module file).
fn load(w: &World, version: &str, feature: &str) -> Result<String, String> {
    let bytes = wasm(feature);
    let files = ModuleFiles { manifest_json: manifest(version), minisig: w.key.sign(&bytes, "t"), wasm: bytes, pq: None };
    install_module(&w.phone, &w.key.public_line(), &files)?;
    swap_installed(&w.phone, &[w.slot.clone()], &w.key.public_line(), "sync", version)
}

fn step(w: &World) -> Result<Value, CapError> {
    w.slot.call(&os_caller(), "sync.step", &json!({ "pc": PC, "slug": SLUG }))
}

/// Steps until the round is done: (the final answer, the steps taken by this call).
fn finish(w: &World) -> (Value, usize) {
    for n in 1..=500 {
        let v = step(w).unwrap();
        if v["done"] == true {
            return (v, n);
        }
    }
    panic!("the round never finished");
}

fn journal(w: &World) -> Value {
    w.slot.call(&os_caller(), "sync.journal", &json!({})).unwrap()
}

fn phone_replica(w: &World) -> FileReplica {
    FileReplica::for_collection(&w.phone, &w.phone_files, SLUG, Default::default(), false).unwrap()
}

// ---- 1. a full round ---------------------------------------------------------------------------------------------------------

#[test]
fn a_full_round_runs_through_the_wasm_engine() {
    let w = world(json!({}));
    write_record(&w.phone_files, "a", "from the phone");
    write_record(&w.phone_files, "b", "also from the phone");
    write_record(&w.pc_files, "c", "from the PC");
    assert_eq!(load(&w, "1.1.0", "").unwrap(), "1.1.0", "the wasm engine passed its canary and serves");

    let (done, steps) = finish(&w);
    assert!(steps >= 3, "a round is several steps: {steps}");
    let r = &done["report"];
    assert_eq!((r["pushed"].as_u64(), r["pulled"].as_u64()), (Some(2), Some(1)), "{done}");
    assert_eq!(done["conflicts"], json!([]));
    assert_eq!(record_ids(&w.pc_files), ["a", "b", "c"], "the PC got the phone's records");
    assert_eq!(record_ids(&w.phone_files), ["a", "b", "c"], "the phone got the PC's record");
    assert_eq!(journal(&w), json!({ "v": 1, "rounds": {} }), "nothing in flight once a round is done");

    // the module wrote the host's own bookkeeping format: the compiled-in replica reads its heads, bases and cursor
    let mut rep = phone_replica(&w);
    assert_eq!(rep.heads().len(), 3);
    let link = rep.link(PC).clone();
    assert_eq!(link.bases.len(), 3);
    assert!(link.cursor.is_some() && link.last_sync.is_some());
    // a call the module does not serve falls back to the compiled-in code, on the same bookkeeping
    assert_eq!(w.slot.call(&os_caller(), "sync.conflict_count", &json!({ "peer": PC, "slug": SLUG })).unwrap(), json!({ "count": 0 }));

    // a second round moves nothing
    write_record(&w.pc_files, "d", "later on the PC");
    let (again, _) = finish(&w);
    assert_eq!((again["report"]["pushed"].as_u64(), again["report"]["pulled"].as_u64()), (Some(0), Some(1)));
    assert_eq!(w.pc.pushed.lock().unwrap().len(), 2, "each record pushed once");
}

// ---- 2. a swap in the middle of a round ------------------------------------------------------------------------------------------

#[test]
fn a_swap_in_the_middle_of_a_round_resumes_from_the_journal() {
    // a page of one: the round takes a step per page and per push
    let w = world(json!({ "sync": { "pageSize": 1 } }));
    for id in ["a", "b", "c"] {
        write_record(&w.phone_files, id, "phone");
    }
    for id in ["x", "y"] {
        write_record(&w.pc_files, id, "pc");
    }
    load(&w, "1.1.0", "").unwrap();

    // 1.1.0 runs until one page of pushes went out
    let mut n = 0;
    while w.pc.pushed.lock().unwrap().is_empty() {
        let v = step(&w).unwrap();
        assert_eq!(v["done"], false, "not done before every push went out");
        n += 1;
        assert!(n < 50);
    }
    let j = journal(&w);
    assert_eq!(j["v"], 1);
    let entry = &j["rounds"][format!("{PC}/{SLUG}")];
    assert_eq!(entry["round"]["phase"], "push");
    assert_eq!(entry["round"]["pushes"].as_array().unwrap().len(), 2, "two pushes still to go");

    // swap to 1.2.0 (journal format 2) between two steps: it reads the format-1 journal and continues the round
    assert_eq!(load(&w, "1.2.0", "v2").unwrap(), "1.2.0");
    let j2 = journal(&w);
    assert_eq!(j2["v"], 2);
    assert_eq!(j2["rounds"][0]["round"]["pushes"].as_array().unwrap().len(), 2, "the new version holds the same round");
    let (done, _) = finish(&w);

    let pushed = w.pc.pushed.lock().unwrap().clone();
    let mut sorted = pushed.clone();
    sorted.sort();
    assert_eq!(sorted, ["a", "b", "c"], "every change sent exactly once across the swap: {pushed:?}");
    assert_eq!((done["report"]["pushed"].as_u64(), done["report"]["pulled"].as_u64()), (Some(3), Some(2)), "the report spans both versions: {done}");
    assert_eq!(record_ids(&w.pc_files), ["a", "b", "c", "x", "y"]);
    assert_eq!(record_ids(&w.phone_files), ["a", "b", "c", "x", "y"]);
    let (quiet, _) = finish(&w);
    assert_eq!((quiet["report"]["pushed"].as_u64(), quiet["report"]["pulled"].as_u64()), (Some(0), Some(0)), "nothing left over");
    assert_eq!(w.pc.pushed.lock().unwrap().len(), 3);
}

#[test]
fn a_stale_journal_is_dropped_and_the_round_starts_over() {
    let w = world(json!({ "sync": { "pageSize": 1 } }));
    for id in ["a", "b"] {
        write_record(&w.phone_files, id, "phone");
    }
    load(&w, "1.1.0", "").unwrap();
    step(&w).unwrap();
    assert!(journal(&w)["rounds"].as_object().unwrap().len() == 1);
    // the host's own replica moves the disk under the journal (a new record, scanned into the heads)
    write_record(&w.phone_files, "c", "edited meanwhile");
    phone_replica(&w).scan().unwrap();
    let (done, _) = finish(&w);
    assert_eq!(done["report"]["pushed"].as_u64(), Some(3), "the stale journal was dropped; the new round saw every record");
    let mut pushed = w.pc.pushed.lock().unwrap().clone();
    pushed.sort();
    assert_eq!(pushed, ["a", "b", "c"]);
}

// ---- 3. the canary -----------------------------------------------------------------------------------------------------------

#[test]
fn a_failing_canary_keeps_the_old_version() {
    let w = world(json!({ "sync": { "pageSize": 1 } }));
    for id in ["a", "b"] {
        write_record(&w.phone_files, id, "phone");
    }
    load(&w, "1.1.0", "").unwrap();
    step(&w).unwrap();
    let before = journal(&w);

    // 1.4.0 writes during its dry round: held read-only, the write is refused, the canary fails, the swap does not happen
    let e = load(&w, "1.4.0", "badcanary").unwrap_err();
    assert!(e.contains("canary") && e.contains("read-only"), "{e}");
    assert_eq!(w.slot.version(), "1.1.0", "the old version keeps serving");
    assert!(!w.phone.root().join("sync").join("canary.json").exists(), "the dry round wrote nothing");
    assert_eq!(journal(&w), before, "the round in flight is untouched");
    // the read-only hold ended with the canary: the old version writes again and finishes its round
    let (done, _) = finish(&w);
    assert_eq!(done["report"]["pushed"].as_u64(), Some(2));
    // and the compiled-in 1.0.0 is the fallback the same way: a failing canary over it changes nothing
    let fresh = world(json!({}));
    assert!(load(&fresh, "1.4.0", "badcanary").unwrap_err().contains("canary"));
    assert_eq!(fresh.slot.version(), "1.0.0");
}

// ---- 4. the journal format -----------------------------------------------------------------------------------------------------

#[test]
fn an_old_format_journal_is_read_by_the_new_version_and_a_rollback_reads_the_new_one() {
    let w = world(json!({ "sync": { "pageSize": 1 } }));
    for id in ["a", "b", "c"] {
        write_record(&w.phone_files, id, "phone");
    }
    load(&w, "1.1.0", "").unwrap();
    step(&w).unwrap();
    step(&w).unwrap();
    let v1 = journal(&w);
    assert_eq!(v1["v"], 1);

    // up: 1.2.0 reads format 1
    load(&w, "1.2.0", "v2").unwrap();
    let v2 = journal(&w);
    assert_eq!(v2["v"], 2);
    assert_eq!(v2["compat"], v1, "format 2 carries a format-1 copy");
    step(&w).unwrap();

    // down: a rollback to 1.1.0 reads what 1.2.0 wrote (through the format-1 copy) and finishes the round
    w.slot.rollback().unwrap();
    assert_eq!(w.slot.version(), "1.1.0");
    assert_eq!(journal(&w)["v"], 1);
    let (done, _) = finish(&w);
    assert_eq!(done["report"]["pushed"].as_u64(), Some(3));
    let mut pushed = w.pc.pushed.lock().unwrap().clone();
    pushed.sort();
    assert_eq!(pushed, ["a", "b", "c"], "nothing sent twice across the swap and the rollback");

    // a journal in a format the new version does not know (and with no copy it knows) is refused at the swap: the old one serves
    let w2 = world(json!({}));
    let state = w2.phone.module_state("sync");
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, br#"{"v":9,"rounds":[]}"#).unwrap();
    let slot = Slot::new(sync::PREFIX, Some(sync::PERMISSION), Arc::new(Sync::new("1.0.0", &w2.phone)), ModuleSettings::default()).unwrap();
    slot.persist(state.clone()); // the compiled-in version carries the journal it cannot read, unchanged
    slot.set_adapter(sync::adapter(&w2.phone));
    slot.set_host(w2.bus.clone());
    let bytes = wasm("");
    let files = ModuleFiles { manifest_json: manifest("1.1.0"), minisig: w2.key.sign(&bytes, "t"), wasm: bytes, pq: None };
    install_module(&w2.phone, &w2.key.public_line(), &files).unwrap();
    let e = swap_installed(&w2.phone, &[slot.clone()], &w2.key.public_line(), "sync", "1.1.0").unwrap_err();
    assert!(e.contains("state"), "{e}");
    assert_eq!(slot.version(), "1.0.0");
    assert_eq!(std::fs::read(&state).unwrap(), br#"{"v":9,"rounds":[]}"#, "the journal is kept as it was");
}

// ---- 5. a bad version ----------------------------------------------------------------------------------------------------------

fn files_named(dir: &Path, name: &str, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            files_named(&p, name, out);
        } else if e.file_name() == name {
            out.push(p);
        }
    }
}

#[test]
fn a_bad_version_cannot_write_outside_the_syncfs_roots() {
    let w = world(json!({}));
    let abs_before = Path::new("C:/escape.json").exists() || Path::new("/escape.json").exists();
    write_record(&w.phone_files, "a", "phone");
    std::fs::create_dir_all(w.phone.root().join("sync")).unwrap();
    std::fs::write(w.phone.root().join("sync").join("x.json"), "{}").unwrap();
    // it is healthy and passes the canary (the same engine code), so it goes live ...
    assert_eq!(load(&w, "1.3.0", "bad").unwrap(), "1.3.0");
    // ... then tries every way out it can name
    let v = step(&w).unwrap();
    let tries = v["tries"].as_array().unwrap();
    assert_eq!(tries.len(), 12);
    for t in tries {
        let code = t["code"].as_str().unwrap();
        assert_ne!(code, "WROTE", "{t}");
        assert!(["outside", "bad-args", "permission", "unknown"].contains(&code), "{t}");
    }
    let mut found = Vec::new();
    files_named(w.dir.path(), "escape.json", &mut found);
    assert!(found.is_empty(), "nothing was written outside (or inside) the roots: {found:?}");
    assert!(abs_before || !(Path::new("C:/escape.json").exists() || Path::new("/escape.json").exists()));
    assert!(w.phone.root().join("sync").join("x.json").exists(), "the cross-root rename did not move the file");
}
