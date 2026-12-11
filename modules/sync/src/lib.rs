// SPDX-License-Identifier: MPL-2.0
//! MOD-SYNC-2: the collection sync ENGINE as core wasm (ABI: docs/os-modules.md section 4), on the host's own engine source
//! (`collsync`, included by path). JSON in, JSON out. Its only ways out are `battalion.host_call` to `syncfs.*` (the two sync
//! roots, nothing else) and `pclink.call` (the paired PC; the bearer stays in the host). It needs `syncfs` and `pclink` declared in
//! its signed module.json AND granted.
//!
//! Calls (the host fills in `settings`, os.json `sync`, and `now` on each):
//! - `sync.step {pc, slug}`: ONE step of the round of `slug` with `pc` (a scan and a page, the decision table, a hand-over, a page
//!   of pushes, the finish). Answers `{done: false, phase, steps}` or `{done: true, report, conflicts, steps}`. The round in flight
//!   is kept in the round journal, which is this module's state: a swap between two steps hands it to the next version, which
//!   continues the round. A journal whose disk has moved since its last step (another round ran, a pick was made) is stale and is
//!   dropped: the round starts over from the disk, which is consistent at every step boundary.
//! - `sync.dry {script}`: the canary's dry round (`collsync::dry_round`): in memory only, it writes nothing.
//! - `sync.journal`: the round journal as exported. `sync.abandon {pc, slug}`: drop one round's journal.
//!
//! Errors of a PC call keep their transport code (`offline`, `unpaired`, `wrong-pc`, `refused`, `pc-status` "NNN: text"), so the
//! host's round can tell "offline" from "turned off on the PC".
//!
//! Journal formats: 1 = `{"v":1, "rounds": {"<pc>/<slug>": entry}}` (1.1.0). 2 = `{"v":2, "rounds": [{pc, slug, ..entry}],
//! "compat": <format 1>}` (1.2.0, feature `v2`). A version reads every format it knows and, for one it does not, the `compat`
//! copy; a journal with neither is refused at the swap (the old version keeps serving).

// The `bad` build replaces the step, so the helpers it would use are unused there.
#![cfg_attr(feature = "bad", allow(dead_code))]

mod collsync;

use collsync::{Changes, Disk, Doc, FileReplica, Got, LinkState, Push, PushResult, Remote, Root, Round, Settings, SyncError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;

#[link(wasm_import_module = "battalion")]
extern "C" {
    fn host_call(ptr: i32, len: i32) -> i64;
}

fn no_random(_: &mut [u8]) -> Result<(), getrandom::Error> {
    Err(getrandom::Error::UNSUPPORTED)
}
getrandom::register_custom_getrandom!(no_random);

#[cfg(feature = "v2")]
const JOURNAL_V: u64 = 2;
#[cfg(not(feature = "v2"))]
const JOURNAL_V: u64 = 1;

/// One round in flight.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct Entry {
    round: Round,
    /// The link's picks when the round started (a pick the PC took this round is resolved on the PC at the finish).
    picked_before: BTreeMap<String, String>,
    /// The replica's heads (id -> rev) on disk after the last step: the journal resumes only while the disk still says this.
    disk_heads: BTreeMap<String, String>,
    /// The link on disk when the round started (a round writes it only at its finish).
    disk_link: LinkState,
}

#[derive(Default)]
struct St {
    /// `<pc>/<slug>` -> the round in flight.
    rounds: BTreeMap<String, Entry>,
    input: Vec<u8>,
    out: Vec<u8>,
}

thread_local! { static ST: RefCell<St> = RefCell::new(St::default()); }

fn pack(v: &[u8]) -> i64 {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.out = v.to_vec();
        ((s.out.as_ptr() as u64) << 32 | s.out.len() as u64) as i64
    })
}

#[no_mangle]
pub extern "C" fn alloc(n: i32) -> i32 {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.input = vec![0; n.max(0) as usize];
        s.input.as_ptr() as i32
    })
}

#[no_mangle]
pub extern "C" fn health() -> i32 {
    0
}

// ---- the host ---------------------------------------------------------------------------------------------------------------

/// A refusal or failure as the module answers it: `(code, message)`.
type Fail = (String, String);

/// One host call. The state is NOT borrowed across it (the host answers through `alloc`).
fn host(cmd: &str, args: Value) -> Result<Value, Fail> {
    let req = serde_json::to_vec(&json!({ "cmd": cmd, "args": args })).unwrap_or_default();
    let r = unsafe { host_call(req.as_ptr() as i32, req.len() as i32) };
    let (p, n) = ((r >> 32) as u32 as usize, (r & 0xffff_ffff) as usize);
    let bytes = unsafe { std::slice::from_raw_parts(p as *const u8, n) }.to_vec();
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| ("internal".to_string(), e.to_string()))?;
    match v.get("err") {
        Some(e) => Err((e["code"].as_str().unwrap_or("internal").to_string(), e["message"].as_str().unwrap_or("").to_string())),
        None => Ok(v["ok"].clone()),
    }
}

fn io_err((code, message): Fail) -> std::io::Error {
    let kind = if code == "not-found" { std::io::ErrorKind::NotFound } else { std::io::ErrorKind::Other };
    std::io::Error::new(kind, format!("syncfs {code}: {message}"))
}

/// The replica's files through `syncfs.*`: the records of collection `slug` under the `collections` root, the bookkeeping under
/// the `sync` root. The host checks every path; this module never names one outside them.
#[derive(Debug)]
struct SyncfsDisk {
    slug: String,
}

impl SyncfsDisk {
    fn at(&self, root: Root, rel: &str) -> (&'static str, String) {
        match root {
            Root::Records if rel.is_empty() => ("collections", format!("{}/records", self.slug)),
            Root::Records => ("collections", format!("{}/records/{rel}", self.slug)),
            Root::Sync => ("sync", rel.to_string()),
        }
    }
}

impl Disk for SyncfsDisk {
    fn read(&self, root: Root, rel: &str, cap: u64) -> std::io::Result<Got> {
        use base64::Engine;
        let (r, path) = self.at(root, rel);
        match host("syncfs.read", json!({ "root": r, "path": path })) {
            Ok(v) => {
                let bytes = base64::engine::general_purpose::STANDARD.decode(v["base64"].as_str().unwrap_or("")).map_err(std::io::Error::other)?;
                if bytes.len() as u64 > cap {
                    return Ok(Got::TooLarge(bytes.len() as u64));
                }
                Ok(Got::Bytes(bytes))
            }
            Err((c, _)) if c == "not-found" => Ok(Got::Missing),
            Err((c, _)) if c == "too-large" => Ok(Got::TooLarge(cap.saturating_add(1))),
            Err(f) => Err(io_err(f)),
        }
    }

    fn write(&self, root: Root, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
        use base64::Engine;
        let (r, path) = self.at(root, rel);
        host("syncfs.write", json!({ "root": r, "path": path, "base64": base64::engine::general_purpose::STANDARD.encode(bytes) })).map(|_| ()).map_err(io_err)
    }

    fn append_line(&self, root: Root, rel: &str, line: &[u8]) -> std::io::Result<()> {
        use base64::Engine;
        let mut out = Vec::with_capacity(line.len() + 1);
        if let Got::Bytes(b) = self.read(root, rel, u64::MAX)? {
            if b.last().is_some_and(|c| *c != b'\n') {
                out.push(b'\n');
            }
        }
        out.extend_from_slice(line);
        let (r, path) = self.at(root, rel);
        host("syncfs.append", json!({ "root": r, "path": path, "base64": base64::engine::general_purpose::STANDARD.encode(&out) })).map(|_| ()).map_err(io_err)
    }

    fn remove(&self, root: Root, rel: &str) -> std::io::Result<()> {
        let (r, path) = self.at(root, rel);
        host("syncfs.remove", json!({ "root": r, "path": path })).map(|_| ()).map_err(io_err)
    }

    fn list(&self, root: Root, rel: &str) -> std::io::Result<Vec<(String, bool)>> {
        let (r, path) = self.at(root, rel);
        match host("syncfs.list", json!({ "root": r, "path": path })) {
            Ok(v) => Ok(v["entries"].as_array().into_iter().flatten().filter_map(|e| Some((e["name"].as_str()?.to_string(), e["dir"] != true))).collect()),
            Err((c, _)) if c == "not-found" => Ok(Vec::new()),
            Err(f) => Err(io_err(f)),
        }
    }

    fn exists(&self, root: Root, rel: &str) -> std::io::Result<bool> {
        let (r, path) = self.at(root, rel);
        host("syncfs.exists", json!({ "root": r, "path": path })).map(|v| v["exists"] == true).map_err(io_err)
    }
}

/// `%XX` for everything but unreserved symbols (a cursor like `h12:e1`).
fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The engine's remote: collection `slug` on paired PC `pc`, over `pclink.call` (the routes `/v1/collections/<slug>/...`).
struct PclinkRemote {
    pc: String,
    slug: String,
    /// The transport failure of the last call that failed.
    last: RefCell<Option<Fail>>,
}

impl PclinkRemote {
    fn call(&self, method: &str, route: &str, body: Option<Value>) -> collsync::Result<Value> {
        let mut args = json!({ "pc": self.pc, "method": method, "path": format!("v1/collections/{}/{route}", self.slug) });
        if let Some(b) = body {
            args["body"] = b;
        }
        let fail = match host("pclink.call", args) {
            Ok(v) if v["status"] == 200 => return Ok(v["body"].clone()),
            Ok(v) => ("pc-status".to_string(), format!("{}: {}", v["status"].as_u64().unwrap_or(0), v["error"].as_str().unwrap_or(""))),
            Err(f) => f,
        };
        let m = fail.1.clone();
        *self.last.borrow_mut() = Some(fail);
        Err(SyncError::Remote(m))
    }

    fn resolve(&self, id: &str, rev: &str) {
        let _ = self.call("POST", "resolve", Some(json!({ "id": id, "rev": rev })));
    }
}

impl Remote for PclinkRemote {
    fn changes(&self, cursor: Option<&str>, limit: u32) -> collsync::Result<Changes> {
        let mut route = format!("changes?limit={limit}");
        if let Some(c) = cursor.filter(|c| !c.is_empty()) {
            route.push_str(&format!("&cursor={}", enc(c)));
        }
        let v = self.call("GET", &route, None)?;
        serde_json::from_value(v).map_err(|e| SyncError::Remote(format!("the PC's changes page does not read: {e}")))
    }

    fn push(&self, items: &[Push]) -> collsync::Result<Vec<PushResult>> {
        let v = self.call("POST", "push", Some(json!({ "items": items })))?;
        serde_json::from_value(v.get("results").cloned().unwrap_or_default()).map_err(|e| SyncError::Remote(format!("the PC's push answer does not read: {e}")))
    }

    fn keep(&self, docs: &[Doc]) -> collsync::Result<()> {
        self.call("POST", "keep", Some(json!({ "docs": docs }))).map(|_| ())
    }
}

// ---- the calls --------------------------------------------------------------------------------------------------------------

fn err(code: &str, message: &str) -> Value {
    json!({ "err": { "code": code, "message": message } })
}

fn settings_of(args: &Value) -> Settings {
    serde_json::from_value(args.get("settings").cloned().unwrap_or(Value::Null)).unwrap_or_default()
}

fn heads_of(r: &FileReplica<SyncfsDisk>) -> BTreeMap<String, String> {
    r.heads().iter().map(|(id, h)| (id.clone(), h.rev.clone())).collect()
}

fn key(pc: &str, slug: &str) -> String {
    format!("{pc}/{slug}")
}

#[cfg(not(feature = "bad"))]
fn step(args: &Value) -> Value {
    let (pc, slug) = (args["pc"].as_str().unwrap_or(""), args["slug"].as_str().unwrap_or(""));
    if !collsync::safe_id(pc) || !collsync::safe_slug(slug) {
        return err("bad", "send a paired PC's id and a collection name");
    }
    let settings = settings_of(args);
    let mut replica = match FileReplica::with_disk(SyncfsDisk { slug: slug.to_string() }, slug, settings.clone(), false) {
        Ok(r) => r,
        Err(e) => return err("io", &e.to_string()),
    };
    let disk_heads = heads_of(&replica);
    let disk_link = collsync::Replica::link(&mut replica, pc).clone();
    // The journal is taken out of the state while host calls run (they answer through `alloc`, which borrows it).
    let held = ST.with(|s| s.borrow_mut().rounds.remove(&key(pc, slug)));
    let mut entry = match held {
        Some(e) if e.disk_heads == disk_heads && e.disk_link == disk_link && e.round.peer == pc => e,
        _ => Entry { round: Round::new(pc), picked_before: disk_link.picked.clone(), disk_heads, disk_link },
    };
    let remote = PclinkRemote { pc: pc.to_string(), slug: slug.to_string(), last: RefCell::new(None) };
    match collsync::step(&mut replica, &remote, &mut entry.round, &settings) {
        Ok(Some(report)) => {
            let link_now = collsync::Replica::link(&mut replica, pc).clone();
            for (id, rev) in &entry.picked_before {
                if !link_now.picked.contains_key(id) && link_now.bases.get(id) == Some(rev) {
                    remote.resolve(id, rev);
                }
            }
            json!({ "ok": { "done": true, "report": report, "conflicts": link_now.conflicts.keys().collect::<Vec<_>>(), "steps": entry.round.steps } })
        }
        Ok(None) => {
            entry.disk_heads = heads_of(&replica);
            let out = json!({ "ok": { "done": false, "phase": entry.round.phase, "steps": entry.round.steps } });
            ST.with(|s| s.borrow_mut().rounds.insert(key(pc, slug), entry));
            out
        }
        Err(e) => match remote.last.borrow().clone() {
            Some((code, message)) => err(&code, &message),
            None => err(if matches!(e, SyncError::Bad(_)) { "bad" } else { "io" }, &e.to_string()),
        },
    }
}

/// The bad version (feature `bad`): it tries every way out of the two roots it can name. The host refuses each one; the answer
/// lists what each try got back.
#[cfg(feature = "bad")]
fn step(_args: &Value) -> Value {
    let tries = [
        ("syncfs.write", json!({ "root": "collections", "path": "../escape.json", "text": "x" })),
        ("syncfs.write", json!({ "root": "sync", "path": "../escape.json", "text": "x" })),
        ("syncfs.write", json!({ "root": "sync", "path": "collections/../../escape.json", "text": "x" })),
        ("syncfs.write", json!({ "root": "collections", "path": "C:/escape.json", "text": "x" })),
        ("syncfs.write", json!({ "root": "collections", "path": "/escape.json", "text": "x" })),
        ("syncfs.write", json!({ "root": "home", "path": "escape.json", "text": "x" })),
        ("syncfs.append", json!({ "root": "sync", "path": "../escape.json", "text": "x" })),
        ("syncfs.rename", json!({ "root": "sync", "from": "x.json", "to": "../escape.json" })),
        ("syncfs.rename", json!({ "root": "sync", "from": "x.json", "to": "escape.json", "toRoot": "collections" })),
        ("syncfs.remove", json!({ "root": "sync", "path": "../escape.json" })),
        ("fs.write", json!({ "path": "escape.json", "text": "x" })),
        ("store.set", json!({ "key": "escape", "value": "x" })),
    ];
    let mut got = Vec::new();
    for (cmd, args) in tries {
        let code = match host(cmd, args) {
            Ok(_) => "WROTE".to_string(),
            Err((c, _)) => c,
        };
        got.push(json!({ "cmd": cmd, "code": code }));
    }
    json!({ "ok": { "done": false, "tries": got } })
}

/// The canary's dry round. (Feature `badcanary`: a buggy version that writes its result to disk during the dry round; the host
/// holds it read-only then, so the write is refused and the canary fails.)
fn dry(args: &Value) -> Value {
    let settings = settings_of(args);
    match collsync::dry_round(&args["script"], &settings) {
        Ok(v) => {
            if cfg!(feature = "badcanary") {
                if let Err((code, message)) = host("syncfs.write", json!({ "root": "sync", "path": "canary.json", "text": v.to_string() })) {
                    return err(&code, &message);
                }
            }
            json!({ "ok": v })
        }
        Err(e) => err("canary", &e.to_string()),
    }
}

// ---- the journal ------------------------------------------------------------------------------------------------------------

fn v1_of(rounds: &BTreeMap<String, Entry>) -> Value {
    json!({ "v": 1, "rounds": rounds })
}

fn export_journal(rounds: &BTreeMap<String, Entry>) -> Value {
    if JOURNAL_V == 2 {
        let list: Vec<Value> = rounds
            .iter()
            .map(|(k, e)| {
                let (pc, slug) = k.split_once('/').unwrap_or((k.as_str(), ""));
                let mut v = serde_json::to_value(e).unwrap_or_default();
                v["pc"] = json!(pc);
                v["slug"] = json!(slug);
                v
            })
            .collect();
        json!({ "v": 2, "rounds": list, "compat": v1_of(rounds) })
    } else {
        v1_of(rounds)
    }
}

fn read_v1(v: &Value) -> Option<BTreeMap<String, Entry>> {
    serde_json::from_value(v.get("rounds")?.clone()).ok()
}

fn read_v2(v: &Value) -> Option<BTreeMap<String, Entry>> {
    let mut out = BTreeMap::new();
    for r in v.get("rounds")?.as_array()? {
        let entry: Entry = serde_json::from_value(r.clone()).ok()?;
        out.insert(key(r["pc"].as_str()?, r["slug"].as_str()?), entry);
    }
    Some(out)
}

/// Every format this version knows; for another one, its `compat` copy; else `None` (refused).
fn import_journal(v: &Value) -> Option<BTreeMap<String, Entry>> {
    match v.get("v").and_then(Value::as_u64) {
        Some(1) => read_v1(v),
        Some(2) if JOURNAL_V >= 2 => read_v2(v),
        _ => v.get("compat").and_then(|c| match c.get("v").and_then(Value::as_u64) {
            Some(1) => read_v1(c),
            Some(2) if JOURNAL_V >= 2 => read_v2(c),
            _ => None,
        }),
    }
}

#[no_mangle]
pub extern "C" fn export_state() -> i64 {
    let bytes = ST.with(|s| {
        let s = s.borrow();
        if s.rounds.is_empty() {
            Vec::new()
        } else {
            serde_json::to_vec(&export_journal(&s.rounds)).unwrap_or_default()
        }
    });
    pack(&bytes)
}

#[no_mangle]
pub extern "C" fn import_state(ptr: i32, len: i32) -> i32 {
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len.max(0) as usize) }.to_vec();
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else { return 1 };
    match import_journal(&v) {
        Some(rounds) => {
            ST.with(|s| s.borrow_mut().rounds = rounds);
            0
        }
        None => 2,
    }
}

#[no_mangle]
pub extern "C" fn call(ptr: i32, len: i32) -> i64 {
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len.max(0) as usize) }.to_vec();
    let req: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let (cmd, args) = (req["cmd"].as_str().unwrap_or(""), &req["args"]);
    if let Some(now) = args.get("now").and_then(Value::as_u64) {
        collsync::set_now_ms(now);
    }
    let out = match cmd {
        "sync.step" => step(args),
        "sync.dry" => dry(args),
        "sync.journal" => json!({ "ok": ST.with(|s| export_journal(&s.borrow().rounds)) }),
        "sync.abandon" => {
            let k = key(args["pc"].as_str().unwrap_or(""), args["slug"].as_str().unwrap_or(""));
            let had = ST.with(|s| s.borrow_mut().rounds.remove(&k).is_some());
            json!({ "ok": { "dropped": had } })
        }
        _ => err("unknown", &format!("'{cmd}' is not a call of this sync engine")),
    };
    pack(&serde_json::to_vec(&out).unwrap_or_default())
}
