// SPDX-License-Identifier: MPL-2.0
//! MOD-SYNC-1: collection sync as a swappable module (`sync.*`, docs/os-modules.md 14.5). The compiled-in 1.0.0 runs today's
//! Rust engine (`collsync` + `armory::pcsync`); every caller (the shell's Settings > Sync, the phone's notice job and scheduler,
//! the PC's `/v1/collections` routes, the one-time migration) reaches it through the `sync.` slot, never the functions.
//! It lives beside the engine it wraps (like `pcqueue.`'s `QueueModule`); a file under `modules/` may use only the bus.
//!
//! - One slot per OS home in this process ([`slot`]), so the desktop shell, the phone's JNI entry points and the PC's share server
//!   all reach the SAME version: a swap changes them together.
//! - A swap happens only at a round boundary: a round is ONE call (`sync.round`, `sync.now`, `sync.run_due`, ...), the slot's
//!   drain waits for it, and calls that arrive meanwhile queue behind the gate (`sync.swapWaitMs`, see [`slot`]).
//! - The bookkeeping (heads, the PC's journal, revisions, links, consent) stays on disk in the host's format. The compiled-in
//!   module has no state of its own; it only carries a wasm version's round journal through unchanged (see [`Sync`]).
//!
//! MOD-SYNC-2: a signed wasm version (`modules/sync`) is the ENGINE: it runs rounds as resumable steps (`sync.step`) on `syncfs.*`
//! and `pclink.call`, and its slot state is the round journal. Every version loaded from a file is wrapped in [`Stepped`] (the
//! slot's adapter): the policy around a round (back-off, PC check, consent, Settings > Sync, the PC's routes, the migration, conflict
//! picks) stays this compiled-in code, which drives the module's steps for the data part and is the fallback for every call the
//! module does not serve; the settings are read here and passed in; and its `health` runs the canary dry round, so a version
//! that computes anything else than the compiled-in engine never goes live (the old version keeps serving).
//!
//! Verbs (args are JSON objects; `now` (ms) is optional everywhere and defaults to the clock):
//! - phone side: `round {pc, slug, force}`, `now {slug?}`, `status {registry}`, `request|request_again {pc, slug, appId}`,
//!   `not_now|turn_off {pc, slug}`, `on_app_open {registry, appId, appName}`, `local_change {slug}`, `run_due`,
//!   `on_notices {notices}`, `check_pc {pc}`, `conflicts|conflict_count {peer, slug}`, `resolve {peer, slug, id, pick, fields?}`,
//!   `deleted {slug}`, `restore {slug, id}`, `migrate {app, declared: [[slug, title]..]}`;
//! - PC side (`serve.*`, the share server's routes forward here): `serve.info {slug}`, `serve.changes {slug, cursor?, limit?}`,
//!   `serve.heads {slug, after?, limit?}`, `serve.push {slug, items}`, `serve.keep {slug, device, docs}`,
//!   `serve.resolve {slug, device, id, rev}`.

use crate::modules::{Module, ModuleSettings, Slot};
use crate::armory::pcsource::PcNotice;
use crate::armory::pcsync;
use crate::caps::{Caller, CapError};
use crate::collections::Collection;
use crate::collsync::{self, serve, Doc, FileReplica, Pick, Push, Replica, Side, SyncError};
use crate::Paths;
use battalion_app_api::manifest::CollectionAccess;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub const PREFIX: &str = "sync.";
/// Only the OS holds it (an app's manifest cannot claim an `os.` permission, and a module's host call refuses `os.*`).
pub const PERMISSION: &str = "os.sync";

/// The compiled-in version: today's engine.
pub struct Sync {
    version: String,
    paths: Paths,
    /// MOD-SYNC-2: a wasm version's round journal, carried through unchanged (a rollback to this version, or a restart before the
    /// wasm version is loaded again), so the next wasm version can resume it. This version never reads it: its rounds are one
    /// call. A journal that is stale by then (a round ran in between) is dropped by the wasm version, which checks it against
    /// the disk before it resumes.
    held: Mutex<Vec<u8>>,
}

impl Sync {
    pub fn new(version: &str, paths: &Paths) -> Sync {
        Sync { version: version.into(), paths: paths.clone(), held: Mutex::new(Vec::new()) }
    }
}

impl Module for Sync {
    fn version(&self) -> String {
        self.version.clone()
    }

    fn call(&self, _caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        serve_cmd(&self.paths, cmd, args)
    }

    fn export_state(&self) -> Result<Vec<u8>, String> {
        Ok(self.held.lock().unwrap_or_else(|p| p.into_inner()).clone())
    }

    fn import_state(&self, state: &[u8]) -> Result<(), String> {
        *self.held.lock().unwrap_or_else(|p| p.into_inner()) = state.to_vec();
        Ok(())
    }
}

/// The OS itself, the one caller that holds [`PERMISSION`].
pub fn os_caller() -> Caller {
    os_caller_for(&crate::paths::UserId::owner())
}

/// UR-FIX-3: the OS acting for `user` (the signed-in person). The `sync.` slot is per person (UR-6), so a call with this caller
/// is answered by `user`'s own instance: their sync state and roots (`users/<uid>/sync`, their Files `Collections`). The owner's
/// is [`os_caller`], served by the slot itself, exactly as before.
pub fn os_caller_for(user: &crate::paths::UserId) -> Caller {
    Caller { id: "os".into(), permissions: vec![PERMISSION.into()], user: user.clone() }
}

fn slots() -> &'static Mutex<HashMap<PathBuf, Arc<Slot>>> {
    static S: OnceLock<Mutex<HashMap<PathBuf, Arc<Slot>>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

fn home_key(paths: &Paths) -> PathBuf {
    let root = paths.root().to_path_buf();
    std::fs::canonicalize(&root).unwrap_or(root)
}

/// The `sync.` slot of this OS home: made once per process (the compiled-in 1.0.0) and shared by every caller after that.
/// Its drain and its queue wait are at least `sync.swapWaitMs`, so a swap waits for the round in flight instead of failing.
pub fn slot(paths: &Paths) -> Arc<Slot> {
    let key = home_key(paths);
    let mut g = slots().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(s) = g.get(&key) {
        return s.clone();
    }
    let wait = collsync::Settings::load(paths).swap_wait_ms;
    let base = ModuleSettings::load(paths);
    let settings = ModuleSettings { drain_ms: base.drain_ms.max(wait), swap_wait_ms: base.swap_wait_ms.max(wait), ..base };
    let s = Slot::new(PREFIX, Some(PERMISSION), Arc::new(Sync::new("1.0.0", paths)), settings).expect("the sync module starts");
    // MOD-SYNC-2: the round journal of a wasm version is this slot's state (kept across a restart), and every version loaded from
    // a file is served through `Stepped`.
    s.persist(paths.module_state(PREFIX.trim_end_matches('.')));
    s.set_adapter(adapter(paths));
    // UR-6: the collections are a person's own: one engine instance per person (the owner's is this slot).
    let base = paths.clone();
    s.per_user(paths, Arc::new(move |uid| Ok(Arc::new(Sync::new("1.0.0", &base.as_user(uid))) as Arc<dyn Module>)));
    g.insert(key, s.clone());
    s
}

/// One `sync.*` call as the OS, through this home's slot (the callers that hold no dispatch: the phone's JNI entry points, the
/// PC's routes, the migration on app open).
pub fn call(paths: &Paths, cmd: &str, args: Value) -> Result<Value, CapError> {
    // UR-6: as the person `paths` is scoped to (the owner when unscoped). UR-FIX-3: the slot is the home's (system paths), so the
    // owner's instance is never built on another person's paths when they happen to be the first caller.
    slot(&paths.system()).call(&os_caller_for(&paths.user()), cmd, &args)
}

// ---- the registry on the wire ----------------------------------------------------------------------------------------------

/// The collection registry as a `sync.*` argument: `{slug: {title, syncWanted, apps: {appId: "read"|"readWrite"}}}`.
pub fn registry_arg(registry: &BTreeMap<String, Collection>) -> Value {
    let m: serde_json::Map<String, Value> = registry
        .iter()
        .map(|(slug, c)| {
            let apps: serde_json::Map<String, Value> = c.apps.iter().map(|(id, a)| (id.clone(), json!(if *a == CollectionAccess::Read { "read" } else { "readWrite" }))).collect();
            (slug.clone(), json!({"title": c.title, "syncWanted": c.sync_wanted, "apps": apps}))
        })
        .collect();
    Value::Object(m)
}

fn registry_of(v: &Value) -> BTreeMap<String, Collection> {
    let mut out = BTreeMap::new();
    for (slug, c) in v.as_object().into_iter().flatten() {
        let apps = c["apps"].as_object().into_iter().flatten().map(|(id, a)| (id.clone(), if a == "read" { CollectionAccess::Read } else { CollectionAccess::ReadWrite })).collect();
        out.insert(slug.clone(), Collection { title: c["title"].as_str().unwrap_or(slug).to_string(), apps, sync_wanted: c["syncWanted"].as_bool().unwrap_or(false) });
    }
    out
}

// ---- the 1.0.0 verbs -------------------------------------------------------------------------------------------------------

fn s<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or("")
}

fn now_of(args: &Value) -> u64 {
    args.get("now").and_then(Value::as_u64).unwrap_or_else(collsync::now_ms)
}

fn bad(msg: impl Into<String>) -> CapError {
    CapError::new("bad", msg)
}

/// A sync error as a bus error: `bad` for a broken rule (the PC answers 400), `io` for the rest (500). Neither is `internal`, so
/// a disk error does not count against a new version's rollback window.
pub fn sync_err(e: SyncError) -> CapError {
    match e {
        SyncError::Bad(m) => CapError::new("bad", m),
        other => CapError::new("io", other.to_string()),
    }
}

fn files_root(paths: &Paths) -> Result<PathBuf, CapError> {
    crate::fs::open_for(paths).map(|f| f.root().to_path_buf()).map_err(|e| CapError::new("io", e.to_string()))
}

fn slug_of(args: &Value) -> Result<&str, CapError> {
    let slug = s(args, "slug");
    if !collsync::safe_slug(slug) {
        return Err(bad(format!("'{slug}' is not a collection name")));
    }
    Ok(slug)
}

/// This device's copy of collection `slug` (no journal: the phone side).
fn replica(paths: &Paths, args: &Value) -> Result<FileReplica, CapError> {
    let slug = slug_of(args)?;
    FileReplica::for_collection(paths, &files_root(paths)?, slug, collsync::Settings::load(paths), false).map_err(sync_err)
}

fn json_of<T: serde::Serialize>(v: T) -> Result<Value, CapError> {
    serde_json::to_value(v).map_err(|e| CapError::new("internal", e.to_string()))
}

fn served<T>(paths: &Paths, args: &Value, f: impl FnOnce(&mut serve::Served) -> collsync::Result<T>) -> Result<T, CapError> {
    let slug = slug_of(args)?;
    serve::with(paths, &files_root(paths)?, slug, &collsync::Settings::load(paths), f).map_err(sync_err)
}

fn limit_of(args: &Value) -> u32 {
    args.get("limit").and_then(Value::as_u64).map_or(u32::MAX, |l| l.min(u32::MAX as u64) as u32)
}

/// The 1.0.0 behaviour of every `sync.*` verb (module note).
pub fn serve_cmd(paths: &Paths, cmd: &str, args: &Value) -> Result<Value, CapError> {
    serve_cmd_with(paths, cmd, args, &pcsync::Builtin)
}

/// [`serve_cmd`] with the data part of every round run by `engine` (MOD-SYNC-2: a wasm version's stepped engine).
pub fn serve_cmd_with(paths: &Paths, cmd: &str, args: &Value, engine: &dyn pcsync::RoundEngine) -> Result<Value, CapError> {
    let verb = cmd.strip_prefix(PREFIX).unwrap_or(cmd);
    match verb {
        "round" => json_of(pcsync::round_with(paths, s(args, "pc"), s(args, "slug"), args["force"].as_bool().unwrap_or(false), now_of(args), engine)),
        "now" => json_of(pcsync::sync_now_with(paths, args.get("slug").and_then(Value::as_str), now_of(args), engine)),
        "status" => json_of(pcsync::status(paths, &registry_of(&args["registry"]))),
        "request" | "request_again" => {
            let f = if verb == "request" { pcsync::request } else { pcsync::request_again };
            f(paths, s(args, "pc"), s(args, "slug"), s(args, "appId")).map(|st| json!({"state": st})).map_err(|e| CapError::new("pc", format!("{e:?}")))
        }
        "not_now" => {
            pcsync::not_now(paths, s(args, "pc"), s(args, "slug"));
            Ok(json!({"state": pcsync::NOT_NOW}))
        }
        "turn_off" => {
            pcsync::turn_off(paths, s(args, "pc"), s(args, "slug"));
            Ok(json!({"state": pcsync::OFF}))
        }
        "on_app_open" => json_of(pcsync::on_app_open_with(paths, &registry_of(&args["registry"]), s(args, "appId"), s(args, "appName"), now_of(args), engine)),
        "local_change" => {
            pcsync::local_change(paths, s(args, "slug"), now_of(args));
            Ok(json!({}))
        }
        "run_due" => json_of(pcsync::run_due_with(paths, now_of(args), engine)),
        "on_notices" => {
            let notices: Vec<PcNotice> = args["notices"].as_array().into_iter().flatten().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect();
            json_of(pcsync::on_notices_with(paths, &notices, now_of(args), engine))
        }
        "check_pc" => pcsync::check_pc(paths, s(args, "pc")).map(|b| json!({"speaks": b})).map_err(|e| CapError::new("pc", format!("{e:?}"))),
        "conflict_count" => Ok(json!({"count": replica(paths, args)?.link(s(args, "peer")).conflicts.len()})),
        "conflicts" => {
            let mut r = replica(paths, args)?;
            let open = r.link(s(args, "peer")).conflicts.clone();
            let mut out = Vec::new();
            for (id, c) in open {
                let mine = r.version(&id, &c.mine).map_err(sync_err)?.and_then(|d| d.values);
                let theirs = r.version(&id, &c.theirs).map_err(sync_err)?.and_then(|d| d.values);
                out.push(json!({"id": id, "mine": mine, "theirs": theirs}));
            }
            Ok(json!(out))
        }
        "resolve" => {
            let pick = match s(args, "pick") {
                "this" => Pick::This,
                "other" => Pick::Other,
                "both" => Pick::Both,
                "fields" => Pick::Fields(args["fields"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), if v == "other" { Side::Other } else { Side::This })).collect()),
                x => return Err(bad(format!("'{x}' is not a pick"))),
            };
            let mut r = replica(paths, args)?;
            let copy = collsync::resolve(&mut r, s(args, "peer"), s(args, "id"), pick).map_err(sync_err)?;
            Ok(json!({"copy": copy}))
        }
        "deleted" => {
            let docs = collsync::deleted(&mut replica(paths, args)?).map_err(sync_err)?;
            Ok(json!(docs.into_iter().map(|d| json!({"id": d.id, "values": d.values})).collect::<Vec<_>>()))
        }
        "restore" => collsync::restore(&mut replica(paths, args)?, s(args, "id")).map(|d| json!({"id": d.id, "rev": d.rev})).map_err(sync_err),
        "migrate" => {
            let declared: Vec<(String, String)> = serde_json::from_value(args["declared"].clone()).map_err(|_| bad("send declared: [[slug, title]..]"))?;
            let run = collsync::migrate_app(paths, &files_root(paths)?, s(args, "app"), &declared);
            let outcomes: Vec<Value> = run.outcomes.iter().map(|o| json!({"app": o.app, "slug": o.slug, "title": o.title, "done": o.done, "notice": collsync::migration_notice(o)})).collect();
            Ok(json!({"outcomes": outcomes, "errors": run.errors}))
        }
        "serve.info" => served(paths, args, |s| Ok(json!({"count": s.count(), "seq": s.seq()}))),
        "serve.changes" => {
            let cursor = args.get("cursor").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string);
            let (page, seq) = served(paths, args, |s| Ok((s.changes(cursor.as_deref(), limit_of(args))?, s.seq())))?;
            Ok(json!({"page": page, "seq": seq}))
        }
        "serve.heads" => {
            let after = args.get("after").and_then(Value::as_str).filter(|a| !a.is_empty()).map(str::to_string);
            let p = served(paths, args, |s| Ok(s.heads(after.as_deref(), limit_of(args))))?;
            Ok(json!({"heads": p.heads, "after": p.after}))
        }
        "serve.push" => {
            let items: Vec<Push> = serde_json::from_value(args["items"].clone()).map_err(|_| bad("send items: [{id, rev, parentRev, expect, deleted, values}]"))?;
            let (results, before, after) = served(paths, args, |s| {
                let before = s.seq();
                let r = s.push(&items)?;
                Ok((r, before, s.seq()))
            })?;
            Ok(json!({"results": results, "before": before, "after": after}))
        }
        "serve.keep" => {
            let docs: Vec<Doc> = serde_json::from_value(args["docs"].clone()).map_err(|_| bad("send docs: [..]"))?;
            served(paths, args, |s| s.keep(s_dev(args), &docs)).map(|n| json!({"kept": n}))
        }
        "serve.resolve" => served(paths, args, |s| s.resolve(s_dev(args), self::s(args, "id"), self::s(args, "rev"))).map(|r| json!({"state": r.word()})),
        _ => Err(CapError::new("unknown", format!("'{cmd}' is not a sync call"))),
    }
}

fn s_dev(args: &Value) -> &str {
    s(args, "device")
}

// ---- MOD-SYNC-2: a wasm version of the engine ------------------------------------------------------------------------------

/// The `sync.` slot's adapter: every version loaded from a file is served through [`Stepped`].
pub fn adapter(paths: &Paths) -> crate::modules::Adapter {
    let paths = paths.clone();
    // UR-6: a version loaded for another person's instance works that person's collections and sync folder.
    Arc::new(move |inner, who| {
        let p = who.map(|w| paths.as_user(&w.user)).unwrap_or_else(|| paths.clone());
        Arc::new(Stepped { inner, paths: p, who: who.cloned(), fault: Mutex::new(None) }) as Arc<dyn Module>
    })
}

/// A wasm version of the engine as the `sync.` slot serves it (module note). The module itself answers `sync.step`
/// (one step of a round), `sync.dry` (the canary), `sync.journal` (its round journal) and `sync.abandon` (drop one round).
pub struct Stepped {
    inner: Arc<dyn Module>,
    paths: Paths,
    /// The access its host calls run as (held read-only during the canary).
    who: Option<crate::hostcall::HostAccess>,
    /// A trap of the module inside a round driven from here: the round's answer becomes this error, so the slot counts it toward
    /// the rollback of this version like any trap.
    fault: Mutex<Option<CapError>>,
}

/// The time of the canary's scratch collection (the dry round answers no time stamps; this only feeds the module's clock).
const CANARY_NOW: u64 = 1_765_000_000_000;

/// The canary's scratch collection: every row of the decision table over three rounds (create on both sides; then an edit on
/// each side, a conflict, the same content reached on both sides by different edits, a delete here, a create there; then a quiet round).
pub fn canary_script() -> Value {
    let r = |id: &str, t: &str| json!({"id": id, "title": t});
    json!([
        {"local": "a", "values": r("a", "A")}, {"local": "b", "values": r("b", "B")}, {"local": "c", "values": r("c", "C")},
        {"remote": "d", "values": r("d", "D")}, {"remote": "e", "values": r("e", "E")},
        {"round": true},
        {"local": "a", "values": r("a", "A2")}, {"remote": "d", "values": r("d", "D2")},
        {"local": "b", "values": r("b", "B phone")}, {"remote": "b", "values": r("b", "B pc")},
        {"local": "c", "values": r("c", "C2")}, {"remote": "c", "values": r("c", "C draft")}, {"remote": "c", "values": r("c", "C2")},
        {"local": "e", "values": null}, {"remote": "f", "values": r("f", "F")},
        {"round": true},
        {"round": true}
    ])
}

/// What the compiled-in engine computes for [`canary_script`] (a test runs the compiled-in engine on it and compares).
pub fn canary_expected() -> Value {
    serde_json::from_str(CANARY_EXPECTED).expect("the canary's expected answer is JSON")
}

const CANARY_EXPECTED: &str = r#"{"bases":{"a":"2-5f59933f3a72030e","b":"1-10c5385dc4107b4a","c":"3-c697a035d0e8fd89","d":"2-9ef15eff61733ea8","e":"2-7a921b34a7510eb7","f":"1-e22d472e9109d77a"},"conflicts":["b"],"local":{"a":"2-5f59933f3a72030e","b":"2-fed0f2d0d0eec56a","c":"3-c697a035d0e8fd89","d":"2-9ef15eff61733ea8","e":"2-7a921b34a7510eb7","f":"1-e22d472e9109d77a"},"remote":{"a":"2-5f59933f3a72030e","b":"2-016f220b77f77462","c":"3-c697a035d0e8fd89","d":"2-9ef15eff61733ea8","e":"2-7a921b34a7510eb7","f":"1-e22d472e9109d77a"},"rounds":[{"conflicts":[],"converged":0,"pulled":2,"pushConflicts":[],"pushed":3,"refused":0},{"conflicts":["b"],"converged":1,"pulled":2,"pushConflicts":[],"pushed":2,"refused":0},{"conflicts":[],"converged":0,"pulled":0,"pushConflicts":[],"pushed":0,"refused":0}]}"#;

/// A module error as the transport error a round classifies (`offline`, `unpaired`, `wrong-pc`, `refused`, `pc-status` = "NNN: text").
fn transport(e: &CapError) -> Option<crate::armory::pcsource::PcCallError> {
    use crate::armory::pcsource::PcCallError;
    let m = e.message.clone();
    match e.code.as_str() {
        "offline" => Some(PcCallError::Offline(m)),
        "unpaired" => Some(PcCallError::Unpaired(m)),
        "wrong-pc" => Some(PcCallError::WrongPc(m)),
        "refused" => Some(PcCallError::Refused(m)),
        "pc-status" => {
            let (n, rest) = m.split_once(':').unwrap_or((m.as_str(), ""));
            n.trim().parse::<u16>().ok().map(|n| PcCallError::Status(n, rest.trim().to_string()))
        }
        _ => None,
    }
}

impl Stepped {
    /// `args` with the settings (os.json `sync`, read here, so a swap never resets them) and `now` filled in.
    fn args(&self, args: &Value) -> Value {
        let mut a = match args {
            Value::Object(m) => Value::Object(m.clone()),
            _ => json!({}),
        };
        if a.get("settings").is_none() {
            a["settings"] = serde_json::to_value(collsync::Settings::load(&self.paths)).unwrap_or_default();
        }
        if a.get("now").and_then(Value::as_u64).is_none() {
            a["now"] = json!(collsync::now_ms());
        }
        a
    }

    fn note_fault(&self, e: &CapError) {
        if e.code == "internal" || e.code == "trap" {
            *self.fault.lock().unwrap_or_else(|p| p.into_inner()) = Some(e.clone());
        }
    }

    /// One `sync.step` asked for on the bus: under the replica's lock, like a whole round.
    fn step(&self, args: &Value) -> Result<Value, CapError> {
        let slug = slug_of(args)?.to_string();
        let lock = pcsync::replica_lock(&self.paths, &slug);
        let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
        self.inner.call(&os_caller(), "sync.step", &self.args(args))
    }
}

impl pcsync::RoundEngine for Stepped {
    fn run(&self, paths: &Paths, pc: &str, slug: &str, settings: &collsync::Settings) -> Result<(collsync::Report, Vec<String>), (String, Option<crate::armory::pcsource::PcCallError>)> {
        let lock = pcsync::replica_lock(paths, slug);
        let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
        let settings_json = serde_json::to_value(settings).unwrap_or_default();
        for _ in 0..settings.max_steps_per_round.max(1) {
            let args = json!({"pc": pc, "slug": slug, "settings": settings_json, "now": collsync::now_ms()});
            match self.inner.call(&os_caller(), "sync.step", &args) {
                Ok(v) if v["done"] == true => {
                    let report: collsync::Report = serde_json::from_value(v["report"].clone()).map_err(|e| (format!("the sync module's report does not read: {e}"), None))?;
                    let conflicts = v["conflicts"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                    return Ok((report, conflicts));
                }
                Ok(_) => {}
                Err(e) => {
                    self.note_fault(&e);
                    return Err((format!("{}: {}", e.code, e.message), transport(&e)));
                }
            }
        }
        // A version that never finishes: drop its journal of this round (the disk is consistent at every step boundary).
        let _ = self.inner.call(&os_caller(), "sync.abandon", &json!({"pc": pc, "slug": slug}));
        Err((format!("the sync module did not finish the round in sync.maxStepsPerRound ({}) steps", settings.max_steps_per_round), None))
    }
}

impl Module for Stepped {
    fn version(&self) -> String {
        self.inner.version()
    }

    fn init(&self) -> Result<(), String> {
        self.inner.init()
    }

    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        let verb = cmd.strip_prefix(PREFIX).unwrap_or(cmd);
        match verb {
            "step" => self.step(args),
            "dry" | "journal" | "abandon" => self.inner.call(caller, cmd, &self.args(args)),
            _ => {
                *self.fault.lock().unwrap_or_else(|p| p.into_inner()) = None;
                let out = serve_cmd_with(&self.paths, cmd, args, self);
                match self.fault.lock().unwrap_or_else(|p| p.into_inner()).take() {
                    Some(e) => Err(e),
                    None => out,
                }
            }
        }
    }

    /// The module's own health, then the canary: a dry round on the scratch collection while its host calls may only read; it
    /// must compute exactly what the compiled-in engine computes. Any `Err` stops the swap and the old version keeps serving.
    fn health(&self) -> Result<(), String> {
        self.inner.health()?;
        let _read_only = self.who.as_ref().map(|w| w.bus.hold_read_only(&w.id));
        let args = json!({"script": canary_script(), "settings": collsync::Settings::default(), "now": CANARY_NOW});
        let got = self.inner.call(&os_caller(), "sync.dry", &args).map_err(|e| format!("the canary dry round failed ({}): {}", e.code, e.message))?;
        if got != canary_expected() {
            return Err(format!("the canary dry round computed something else than the compiled-in engine: {got}"));
        }
        Ok(())
    }

    fn export_state(&self) -> Result<Vec<u8>, String> {
        self.inner.export_state()
    }

    fn import_state(&self, state: &[u8]) -> Result<(), String> {
        self.inner.import_state(state)
    }
}
