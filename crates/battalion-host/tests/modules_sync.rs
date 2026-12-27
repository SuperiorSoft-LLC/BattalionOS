// SPDX-License-Identifier: MPL-2.0
//! MOD-SYNC-1: collection sync behind the built-in `sync.` slot. Covers: every sync entry point reaches the engine only through
//! `sync.*` (the PC's routes, recorded in a running share server; the desktop shell, the phone's JNI and the migration, by a
//! source guard); a swap asked for mid-round waits for the round, new calls queue behind it, then the new version serves; a round
//! longer than `sync.swapWaitMs` makes the swap fail cleanly and the old version finishes it; the PC's journal is byte-for-byte
//! intact after a swap and after a rollback (the module holds no state, so nothing of it is handed over). Temp homes, port 0.

use battalion_app_api::manifest::CollectionAccess;
use battalion_host::armory::pcrepo::{tls, PcRepo, Settings};
use battalion_host::caps::{Caller, CapError};
use battalion_host::collections::Collection;
use battalion_host::collsync::module::{self as sync, os_caller, Sync};
use battalion_host::modules::{sync_slot, Module, SwapError};
use battalion_host::Paths;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// A version that records every call it serves and runs the real 1.0.0 engine for it.
struct Rec {
    inner: Sync,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Rec {
    fn new(version: &str, paths: &Paths) -> (Arc<Rec>, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (Arc::new(Rec { inner: Sync::new(version, paths), seen: seen.clone() }), seen)
    }
}

impl Module for Rec {
    fn version(&self) -> String {
        self.inner.version()
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        self.seen.lock().unwrap().push(cmd.to_string());
        self.inner.call(caller, cmd, args)
    }
}

/// A version whose `sync.round` holds until the test opens the gate (a long round in flight); everything else is the engine.
struct Held {
    inner: Sync,
    open: Arc<(Mutex<bool>, Condvar)>,
    entered: mpsc::Sender<()>,
}

impl Module for Held {
    fn version(&self) -> String {
        self.inner.version()
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        if cmd == "sync.round" {
            let _ = self.entered.send(());
            let (m, cv) = &*self.open;
            let mut g = m.lock().unwrap();
            while !*g {
                g = cv.wait(g).unwrap();
            }
            return Ok(json!({"roundBy": self.inner.version()}));
        }
        self.inner.call(caller, cmd, args)
    }
}

fn release(open: &Arc<(Mutex<bool>, Condvar)>) {
    *open.0.lock().unwrap() = true;
    open.1.notify_all();
}

/// A temp home with a Files root and `os_json` extra settings merged in.
fn home(dir: &Path, extra: Value) -> (Paths, PathBuf) {
    let paths = Paths::new(dir.join("home"));
    paths.ensure().unwrap();
    let files = dir.join("files");
    let mut os = json!({"fs": {"root": files}});
    for (k, v) in extra.as_object().unwrap() {
        os[k] = v.clone();
    }
    std::fs::write(paths.os_json(), os.to_string()).unwrap();
    (paths, files)
}

fn write_record(files: &Path, slug: &str, id: &str, title: &str) {
    let records = files.join("Collections").join(slug).join("records");
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(records.join(format!("{id}.json")), json!({"id": id, "title": title}).to_string()).unwrap();
}

fn wait_until(what: &str, ms: u64, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_millis(ms);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---- 1. every entry point goes through `sync.*` ----------------------------------------------------------------------------

fn send(addr: std::net::SocketAddr, pin: &str, method: &str, path: &str, bearer: Option<&str>, body: &str) -> (u16, Value) {
    let cfg = tls::pinned_client_config(pin).unwrap();
    let conn = rustls::ClientConnection::new(cfg, "battalionos-pc".try_into().unwrap()).unwrap();
    let sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut s = rustls::StreamOwned::new(conn, sock);
    let auth = bearer.map(|b| format!("Authorization: Bearer {b}\r\n")).unwrap_or_default();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: pc\r\n{auth}Connection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    s.flush().unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").expect("a response head");
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_slice(&buf[end + 4..]).unwrap_or(Value::Null))
}

fn registry() -> BTreeMap<String, Collection> {
    let apps = BTreeMap::from([("cal-me".to_string(), CollectionAccess::ReadWrite)]);
    BTreeMap::from([("events".to_string(), Collection { title: "Calendar events".into(), apps, sync_wanted: true })])
}

#[test]
fn the_pcs_collection_routes_reach_the_engine_only_through_sync_serve() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, files) = home(dir.path(), json!({}));
    write_record(&files, "events", "e1", "dentist");
    let repo = PcRepo::with_settings(paths.clone(), Settings { port: 0, io_timeout_ms: 10_000, notice_scan_ms: 3_600_000, collection_scan_ms: 3_600_000, requests_per_minute: 1_000, ..Settings::default() });
    repo.set_collections_source(Arc::new(registry));
    let st = repo.set_sharing(true, false).unwrap();
    let (addr, pin) = (repo.listening().unwrap(), st.cert_pin.unwrap());
    let offer = repo.pair().unwrap();
    let (_, v) = send(addr, &pin, "POST", "/v1/pair", None, &json!({"code": offer.code, "deviceName": "Pixel"}).to_string());
    let dev = v["deviceId"].as_str().unwrap().to_string();
    let bearer = format!("{dev}.{}", v["secret"].as_str().unwrap());

    // Every serving call from here on is recorded by the version in the slot.
    let (rec, seen) = Rec::new("1.0.1-rec", &paths);
    sync_slot(&paths).swap(rec).unwrap();

    let post = |p: &str, b: Value| send(addr, &pin, "POST", p, Some(&bearer), &b.to_string());
    let get = |p: &str| send(addr, &pin, "GET", p, Some(&bearer), "");
    assert_eq!(post("/v1/collections/request", json!({"slug": "events", "appId": "cal-me"})).1["state"], "pending");
    assert_eq!(repo.answer_collection(&dev, "events", true).unwrap(), "granted");
    assert_eq!(get("/v1/collections").1["collections"][0]["count"], 1);
    let (status, page) = get("/v1/collections/events/changes");
    assert_eq!((status, page["items"][0]["id"].as_str()), (200, Some("e1")), "{page}");
    assert_eq!(get("/v1/collections/events/heads").1["heads"][0]["id"], "e1");
    assert_eq!(post("/v1/collections/events/push", json!({"items": []})).1, json!({"results": []}));
    assert_eq!(post("/v1/collections/events/keep", json!({"docs": []})).1, json!({"kept": 0}));
    assert_eq!(post("/v1/collections/events/resolve", json!({"id": "e1", "rev": "1-0000000000000000"})).0, 200);
    write_record(&files, "events", "e2", "standup");
    let _ = repo.scan_collections();

    let seen = seen.lock().unwrap().clone();
    for verb in ["sync.serve.info", "sync.serve.changes", "sync.serve.heads", "sync.serve.push", "sync.serve.keep", "sync.serve.resolve"] {
        assert!(seen.iter().any(|c| c == verb), "{verb} not seen: {seen:?}");
    }
    assert!(seen.iter().all(|c| c.starts_with("sync.serve.")), "{seen:?}");
}

/// The call sites that must not reach the engine directly (MOD-SYNC-1). Each must call `sync.*` instead.
const CALLERS: &[&str] = &["src/shell/cmds.rs", "src/shell/manifest.rs", "../battalion-android/src/collsync_jni.rs", "src/armory/pcrepo/collections.rs"];

/// Sources that make no `sync.*` call of their own any more but must still never reach the engine (WEB-1B: the desktop's
/// commands; their one call, `os_frame_fs`'s `sync.local_change`, moved with that body into `src/shell/cmds.rs`; and the desktop host, whose `sync.migrate` call moved into `src/shell/manifest.rs` in WEB-5, 0272cbb).
const NO_ENGINE: &[&str] = &["../battalion-desktop/src/commands.rs", "../battalion-desktop/src/host.rs"];

/// The engine's entry points (rounds, picks, restores, the migration, the PC's served copy, the replica itself).
const ENGINE: &[&str] = &[
    "pcsync::round",
    "pcsync::sync_now",
    "pcsync::status",
    "pcsync::request",
    "pcsync::not_now",
    "pcsync::turn_off",
    "pcsync::on_app_open",
    "pcsync::local_change",
    "pcsync::run_due",
    "pcsync::on_notices",
    "pcsync::check_pc",
    "collsync::sync(",
    "collsync::resolve",
    "collsync::restore",
    "collsync::deleted",
    "collsync::migrate_app",
    "serve::with",
    "Served",
    "FileReplica",
];

fn direct_calls(code: &str) -> Vec<String> {
    let code = code.split("#[cfg(test)]").next().unwrap_or("");
    let mut out = Vec::new();
    for (n, line) in code.lines().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        for tok in ENGINE {
            if line.contains(tok) {
                out.push(format!("line {}: `{tok}`", n + 1));
            }
        }
    }
    out
}

#[test]
fn the_shell_the_phone_job_and_the_routes_call_sync_never_the_engine() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in CALLERS {
        let text = std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{file}: {e} (a moved caller: update modules_sync.rs)"));
        let v = direct_calls(&text);
        assert!(v.is_empty(), "{file} calls the sync engine directly (go through `sync.*`): {v:?}");
        assert!(text.contains("\"sync."), "{file} names no `sync.*` call");
    }
    for file in NO_ENGINE {
        let text = std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{file}: {e} (a moved caller: update modules_sync.rs)"));
        let v = direct_calls(&text);
        assert!(v.is_empty(), "{file} calls the sync engine directly (go through `sync.*`): {v:?}");
    }
    // The guard sees a direct call, and ignores comments and tests.
    assert_eq!(direct_calls("let o = pcsync::round(&p, pc, s, true, 1);\n").len(), 1);
    assert!(direct_calls("// pcsync::round\n#[cfg(test)]\nmod t { fn f() { pcsync::run_due(p, 1); } }\n").is_empty());
}

// ---- 2. a swap waits for the round in flight -------------------------------------------------------------------------------

#[test]
fn a_swap_asked_mid_round_waits_for_the_round_then_swaps_and_new_calls_queue() {
    let dir = tempfile::tempdir().unwrap();
    // The generic drain and queue wait are short; `sync.swapWaitMs` makes the sync slot wait for a round anyway.
    let (paths, _) = home(dir.path(), json!({"modules": {"drainMs": 50, "swapWaitMs": 50}, "sync": {"swapWaitMs": 20_000}}));
    let slot = sync_slot(&paths);
    assert_eq!(slot.version(), "1.0.0");
    assert!(Arc::ptr_eq(&slot, &sync_slot(&paths)), "one slot per home: every caller reaches the same version");
    let open = Arc::new((Mutex::new(false), Condvar::new()));
    let (tx, entered) = mpsc::channel();
    slot.swap(Arc::new(Held { inner: Sync::new("1.0.1", &paths), open: open.clone(), entered: tx })).unwrap();

    let s = slot.clone();
    let round = std::thread::spawn(move || s.call(&os_caller(), "sync.round", &json!({"pc": "p1", "slug": "events"})));
    entered.recv_timeout(Duration::from_secs(10)).expect("the round started");

    let (next, next_seen) = Rec::new("1.1.0", &paths);
    let s = slot.clone();
    let swap = std::thread::spawn(move || s.swap(next));
    std::thread::sleep(Duration::from_millis(200)); // past modules.drainMs: the swap is still waiting, not failed
    let p = paths.clone();
    let queued = std::thread::spawn(move || sync::call(&p, "sync.status", json!({"registry": {}})));
    std::thread::sleep(Duration::from_millis(200)); // past modules.swapWaitMs: the new call is queued, not refused
    assert!(!swap.is_finished(), "the swap waits for the round in flight");
    assert!(!queued.is_finished(), "a call that arrives during the swap queues");
    assert_eq!(slot.version(), "1.0.1", "the old version serves until the round ends");

    release(&open);
    assert_eq!(round.join().unwrap().unwrap(), json!({"roundBy": "1.0.1"}), "the round finished on the version it started on");
    assert_eq!(swap.join().unwrap(), Ok(()));
    assert_eq!(queued.join().unwrap().unwrap(), json!([]), "the queued call is served after the swap");
    assert_eq!(slot.version(), "1.1.0");
    assert_eq!(next_seen.lock().unwrap().as_slice(), ["sync.status"], "the queued call went to the new version");
}

#[test]
fn a_round_longer_than_the_swap_wait_makes_the_swap_fail_and_the_old_version_finishes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, _) = home(dir.path(), json!({"modules": {"drainMs": 50, "swapWaitMs": 50}, "sync": {"swapWaitMs": 150}}));
    let slot = sync_slot(&paths);
    let open = Arc::new((Mutex::new(false), Condvar::new()));
    let (tx, entered) = mpsc::channel();
    slot.swap(Arc::new(Held { inner: Sync::new("1.0.1", &paths), open: open.clone(), entered: tx })).unwrap();
    let s = slot.clone();
    let round = std::thread::spawn(move || s.call(&os_caller(), "sync.round", &json!({"pc": "p1", "slug": "events"})));
    entered.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(slot.swap(Arc::new(Sync::new("1.1.0", &paths))), Err(SwapError::Drain));
    assert_eq!(slot.version(), "1.0.1", "the old version keeps serving");
    release(&open);
    assert_eq!(round.join().unwrap().unwrap(), json!({"roundBy": "1.0.1"}));
    // Between rounds the same swap goes through.
    assert_eq!(slot.swap(Arc::new(Sync::new("1.1.0", &paths))), Ok(()));
}

// ---- 3. the journal stays the host's ---------------------------------------------------------------------------------------

#[test]
fn the_journal_is_intact_after_a_swap_and_after_a_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, files) = home(dir.path(), json!({}));
    write_record(&files, "events", "e1", "dentist");
    write_record(&files, "events", "e2", "standup");
    let journal = paths.root().join("sync").join("collections").join("events").join("journal.jsonl");
    let info = |want: u64| {
        let v = sync::call(&paths, "sync.serve.info", json!({"slug": "events"})).unwrap();
        assert_eq!(v["seq"], want, "{v}");
    };
    info(2);
    let before = std::fs::read(&journal).unwrap();
    assert!(!before.is_empty());

    // The module has no state: a swap hands nothing over (the journal never leaves the disk).
    assert!(Sync::new("1.0.0", &paths).export_state().unwrap().is_empty());
    let slot = sync_slot(&paths);
    slot.swap(Arc::new(Sync::new("1.1.0", &paths))).unwrap();
    assert_eq!(std::fs::read(&journal).unwrap(), before, "a swap leaves the journal byte for byte");
    info(2);

    // The new version appends; what was there stays as it was.
    write_record(&files, "events", "e3", "gym");
    info(3);
    let grown = std::fs::read(&journal).unwrap();
    assert!(grown.len() > before.len() && grown.starts_with(&before), "appended, never rewritten");

    slot.rollback().unwrap();
    assert_eq!(slot.version(), "1.0.0");
    assert_eq!(std::fs::read(&journal).unwrap(), grown, "a rollback leaves the journal byte for byte");
    info(3);
    let v = sync::call(&paths, "sync.serve.changes", json!({"slug": "events", "cursor": "0"})).unwrap();
    let ids: Vec<&str> = v["page"]["items"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["e1", "e2", "e3"], "the old version reads what the new one journaled");
}

#[test]
fn unknown_verbs_and_bad_names_are_refused_without_touching_anything() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, _) = home(dir.path(), json!({}));
    assert_eq!(sync::call(&paths, "sync.nope", json!({})).unwrap_err().code, "unknown");
    for cmd in ["sync.serve.info", "sync.deleted", "sync.restore"] {
        assert_eq!(sync::call(&paths, cmd, json!({"slug": "../x"})).unwrap_err().code, "bad", "{cmd}");
    }
    assert_eq!(sync::call(&paths, "sync.resolve", json!({"slug": "events", "pick": "mine"})).unwrap_err().code, "bad");
    assert!(!paths.root().join("sync").join("collections").exists(), "nothing written");
}
