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
//! - The bookkeeping (heads, the PC's journal, revisions, links, consent) stays on disk in the host's format. The module has no
//!   state of its own: [`Module::export_state`] is empty, so a swap or a rollback never hands the journal to a module.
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
}

impl Sync {
    pub fn new(version: &str, paths: &Paths) -> Sync {
        Sync { version: version.into(), paths: paths.clone() }
    }
}

impl Module for Sync {
    fn version(&self) -> String {
        self.version.clone()
    }

    fn call(&self, _caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        serve_cmd(&self.paths, cmd, args)
    }
    // No export_state / import_state: the bookkeeping is the host's, on disk (module note).
}

/// The OS itself, the one caller that holds [`PERMISSION`].
pub fn os_caller() -> Caller {
    Caller { id: "os".into(), permissions: vec![PERMISSION.into()] }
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
    g.insert(key, s.clone());
    s
}

/// One `sync.*` call as the OS, through this home's slot (the callers that hold no dispatch: the phone's JNI entry points, the
/// PC's routes, the migration on app open).
pub fn call(paths: &Paths, cmd: &str, args: Value) -> Result<Value, CapError> {
    slot(paths).call(&os_caller(), cmd, &args)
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
    crate::fs::Fs::open(paths).map(|f| f.root().to_path_buf()).map_err(|e| CapError::new("io", e.to_string()))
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
    let verb = cmd.strip_prefix(PREFIX).unwrap_or(cmd);
    match verb {
        "round" => json_of(pcsync::round(paths, s(args, "pc"), s(args, "slug"), args["force"].as_bool().unwrap_or(false), now_of(args))),
        "now" => json_of(pcsync::sync_now(paths, args.get("slug").and_then(Value::as_str), now_of(args))),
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
        "on_app_open" => json_of(pcsync::on_app_open(paths, &registry_of(&args["registry"]), s(args, "appId"), s(args, "appName"), now_of(args))),
        "local_change" => {
            pcsync::local_change(paths, s(args, "slug"), now_of(args));
            Ok(json!({}))
        }
        "run_due" => json_of(pcsync::run_due(paths, now_of(args))),
        "on_notices" => {
            let notices: Vec<PcNotice> = args["notices"].as_array().into_iter().flatten().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect();
            json_of(pcsync::on_notices(paths, &notices, now_of(args)))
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
