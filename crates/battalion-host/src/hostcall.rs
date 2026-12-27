// SPDX-License-Identifier: MPL-2.0
//! MOD-HOSTCALL-1 (docs/os-modules.md 14.3): a module calls the host through the bus.
//!
//! A wasm module has ONE host import, `battalion.host_call(ptr, len) -> i64` (JSON `{cmd, args}` in, `{ok}` / `{err}` out, packed
//! like `call`). Every host call goes through [`HostBus::call`], which hands it to the same [`Dispatch`] an app's call goes
//! through, with the caller `module:<id>`. So the existing permission check applies, and the module's permissions are:
//!
//! - what its signed `module.json` declares in `permissions`, AND
//! - what the OS / the person granted that module id ([`HostBus::grant`], `modules.grant`; kept in `<home>/state/module-grants.json`),
//! - minus [`FORBIDDEN`]: keys, raw sockets, terminals, processes, every `os.*` and every privileged permission are never a
//!   module's, whatever it declares or is granted.
//!
//! Also refused before the dispatch: the module's own prefix (it would wait for itself), `modules.` and `keystore.`, and
//! `net.request_origin` (there is no person to ask for a module). A refusal is a `permission` error with a sentence that says
//! which of the two (declared, granted) is missing.
//!
//! Failure is bounded: each host call runs on its own thread and is answered `timeout` after `modules.hostCallMs`; while a
//! timed-out call of a module is still running, that module's next host calls are answered `busy` at once (a hung PC cannot
//! pile up threads or freeze the module for longer than one timeout). Fuel and the per-call fan-out cap are charged by the wasm
//! runtime (`modules::wasm`). Errors and refusals are logged per module id (`oslog`); successes only with `modules.logCalls`.
//!
//! The host capabilities only a module may hold (an app's manifest cannot name these permissions, so no app reaches them):
//! - [`PclinkCap`] `pclink.call {pc, method, path, body?}` (permission `pclink`): one JSON call on a paired PC; the device bearer
//!   never leaves the host, the module sees `{status, body}` (or `{status, error}` for a non-2xx answer).
//! - [`SyncfsCap`] `syncfs.read|write|append|list|rename|exists|remove` (permission `syncfs`): files under TWO roots only, `collections`
//!   (`Collections/` under the Files root) and `sync` (`<home>/sync/`). Relative paths of plain segments; `..`, absolute paths,
//!   drive prefixes and any symlink / junction on the way are refused. Writes are atomic (`store::write_atomic`).

use crate::caps::{Caller, CapError, Capability, Dispatch};
use crate::modules::ModuleSettings;
use crate::Paths;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// The wasm import module and name of the one host function.
pub const IMPORT_MODULE: &str = "battalion";
pub const IMPORT_NAME: &str = "host_call";

/// `pclink.*`: a module's calls on a paired PC.
pub const PERM_PCLINK: &str = "pclink";
/// `syncfs.*`: a module's files under the two sync roots.
pub const PERM_SYNCFS: &str = "syncfs";

/// Permissions a module never holds, whatever it declares or is granted (plus every `os.*` and every privileged one).
pub const FORBIDDEN: &[&str] = &[battalion_app_api::manifest::PERM_KEYSTORE, battalion_app_api::manifest::PERM_SSH, battalion_app_api::manifest::PERM_TERMINAL, battalion_app_api::manifest::PERM_PROCESS_SPAWN, battalion_app_api::manifest::PERM_PEERS];

/// Prefixes a module may never call (besides its own).
const FORBIDDEN_PREFIXES: &[&str] = &["modules.", "keystore."];
/// Single commands a module may never call.
const FORBIDDEN_CMDS: &[&str] = &["net.request_origin"];
/// MOD-SYNC-2: the only host calls a module held read-only ([`HostBus::hold_read_only`]) may make: they change nothing.
const READ_ONLY_CMDS: &[&str] = &["syncfs.read", "syncfs.list", "syncfs.exists"];

/// May a module ever hold `permission`?
pub fn grantable(permission: &str) -> bool {
    !permission.is_empty() && !permission.starts_with("os.") && !FORBIDDEN.contains(&permission) && !battalion_app_api::manifest::PRIVILEGED_PERMISSIONS.contains(&permission)
}

/// The caller id of module `id` on the bus.
pub fn caller_id(id: &str) -> String {
    format!("module:{id}")
}

/// Who is calling: one loaded module version (from its signed manifest).
#[derive(Clone)]
pub struct HostAccess {
    pub bus: Arc<HostBus>,
    pub id: String,
    /// Its own prefix (`sync.`), never callable by itself.
    pub prefix: String,
    /// `permissions` of its signed `module.json`.
    pub declared: Vec<String>,
    /// UR-6: the person this instance serves (`owner` for a system module and for the owner's instance). Every host call it makes
    /// runs as this user, so `syncfs`, `pclink` and the rest resolve that person's folders.
    pub user: crate::paths::UserId,
}

impl HostAccess {
    /// The key of this instance's in-flight and timed-out host calls: the module id, and the person for anyone but the owner, so one
    /// person's stuck call never makes another person's instance `busy`.
    fn run_key(&self) -> String {
        if self.user.is_owner() { self.id.clone() } else { format!("{}@{}", self.id, self.user) }
    }
}

#[derive(Default)]
struct Running {
    running: usize,
    /// Timed-out calls whose thread has not returned yet.
    abandoned: usize,
}

/// The bus seen from the modules: the dispatch (bound once it exists), the grants, the numbers.
pub struct HostBus {
    paths: Paths,
    settings: ModuleSettings,
    dispatch: Mutex<Weak<Dispatch>>,
    grants: Mutex<BTreeMap<String, Vec<String>>>,
    /// MOD-PCNOTICES-2: how a module id got its grants (`bundled` = laid down from the OS bundle, signed by the OS key).
    sources: Mutex<BTreeMap<String, String>>,
    running: Arc<Mutex<BTreeMap<String, Running>>>,
    /// MOD-SYNC-2: module ids whose host calls may only read for now (a canary that must write nothing).
    read_only: Mutex<BTreeMap<String, usize>>,
}

/// While it lives, the module id it names may only read (`syncfs.read|list|exists`); every other host call is refused `read-only`.
pub struct ReadOnly {
    bus: Arc<HostBus>,
    id: String,
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        let mut g = self.bus.read_only.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = g.get_mut(&self.id) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                g.remove(&self.id);
            }
        }
    }
}

fn grants_file(paths: &Paths) -> PathBuf {
    paths.module_grants_file()
}

impl HostBus {
    pub fn new(paths: &Paths) -> Arc<HostBus> {
        Self::with_settings(paths, ModuleSettings::load(paths))
    }

    pub fn with_settings(paths: &Paths, settings: ModuleSettings) -> Arc<HostBus> {
        // A grants file that does not read grants nothing (the safe side) and says so.
        let (grants, sources) = match std::fs::read(grants_file(paths)) {
            Ok(b) => {
                let v = serde_json::from_slice::<Value>(&b).ok();
                let grants = v.as_ref().and_then(|v| serde_json::from_value(v.get("modules")?.clone()).ok());
                match grants {
                    Some(g) => (g, v.and_then(|v| serde_json::from_value(v.get("sources")?.clone()).ok()).unwrap_or_default()),
                    None => {
                        crate::oslog::line("modules: module-grants.json does not read; no module holds a grant until it is fixed".to_string());
                        (BTreeMap::new(), BTreeMap::new())
                    }
                }
            }
            Err(_) => (BTreeMap::new(), BTreeMap::new()),
        };
        Arc::new(HostBus { paths: paths.clone(), settings, dispatch: Mutex::new(Weak::new()), grants: Mutex::new(grants), sources: Mutex::new(sources), running: Arc::default(), read_only: Mutex::default() })
    }

    /// MOD-SYNC-2: hold module `id` read-only until the guard drops (the `sync.` canary's dry round: it may read, never write
    /// a file or call a PC). Nested holds count.
    pub fn hold_read_only(self: &Arc<Self>, id: &str) -> ReadOnly {
        *self.read_only.lock().unwrap_or_else(|p| p.into_inner()).entry(id.to_string()).or_default() += 1;
        ReadOnly { bus: self.clone(), id: id.to_string() }
    }

    /// The dispatch host calls go to. Until this runs every host call is answered `unavailable`.
    pub fn bind(&self, dispatch: &Arc<Dispatch>) {
        *self.dispatch.lock().unwrap_or_else(|p| p.into_inner()) = Arc::downgrade(dispatch);
    }

    pub fn settings(&self) -> &ModuleSettings {
        &self.settings
    }

    /// What module `id` was granted.
    pub fn granted(&self, id: &str) -> Vec<String> {
        self.grants.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned().unwrap_or_default()
    }

    pub fn all_grants(&self) -> BTreeMap<String, Vec<String>> {
        self.grants.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn all_sources(&self) -> BTreeMap<String, String> {
        self.sources.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// How module `id` got its grants: `bundled` (see [`HostBus::grant_bundled`]), or `None` (granted by `modules.grant`).
    pub fn grant_source(&self, id: &str) -> Option<String> {
        self.sources.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned()
    }

    fn save(&self, g: &BTreeMap<String, Vec<String>>) -> Result<(), CapError> {
        self.save_with(g, &self.sources.lock().unwrap_or_else(|p| p.into_inner()).clone())
    }

    fn save_with(&self, g: &BTreeMap<String, Vec<String>>, sources: &BTreeMap<String, String>) -> Result<(), CapError> {
        let bytes = serde_json::to_vec_pretty(&json!({ "schema": 1, "modules": g, "sources": sources })).map_err(|e| CapError::new("failed", e.to_string()))?;
        crate::store::write_atomic(&grants_file(&self.paths), &bytes).map_err(|e| CapError::new("failed", format!("the grants were not saved: {e}")))
    }

    /// Grant module `id` the `permissions` (added to what it holds). A permission no module may hold is refused, nothing changes.
    pub fn grant(&self, id: &str, permissions: &[String]) -> Result<Vec<String>, CapError> {
        if !battalion_app_api::manifest::valid_id(id) {
            return Err(CapError::bad_args(format!("'{id}' is not a module id")));
        }
        if let Some(p) = permissions.iter().find(|p| !grantable(p)) {
            return Err(CapError::new("permission", format!("'{p}' is never granted to a module")));
        }
        let mut g = self.grants.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = g.clone();
        let list = next.entry(id.to_string()).or_default();
        for p in permissions {
            if !list.contains(p) {
                list.push(p.clone());
            }
        }
        list.sort();
        let out = list.clone();
        self.save(&next)?;
        *g = next;
        crate::oslog::line(format!("modules: {id} granted {}", out.join(", ")));
        Ok(out)
    }

    /// MOD-PCNOTICES-2, the grant policy: a module that is BUNDLED with the OS and signed with the OS key (the caller has verified
    /// both) gets the permissions its signed `module.json` declares, as far as a module may hold them; a privileged or forbidden
    /// one is skipped and logged, never granted. Recorded with the source `bundled`. Every other module (a feed's, a sideloaded one)
    /// is granted nothing here; it needs `modules.grant`. Returns what the module holds afterwards.
    pub fn grant_bundled(&self, id: &str, declared: &[String]) -> Result<Vec<String>, CapError> {
        let (ok, never): (Vec<String>, Vec<String>) = declared.iter().cloned().partition(|p| grantable(p));
        if !never.is_empty() {
            crate::oslog::line(format!("modules: {id} declares {}, which is never granted to a module", never.join(", ")));
        }
        if ok.is_empty() {
            return Ok(self.granted(id));
        }
        let out = self.grant(id, &ok)?;
        let mut sources = self.sources.lock().unwrap_or_else(|p| p.into_inner());
        sources.insert(id.to_string(), "bundled".into());
        self.save_with(&self.all_grants(), &sources)?;
        Ok(out)
    }

    /// Does every permission module `id` declares come with a grant, and none that a module may never hold? A swap of a module that
    /// fails this is refused (the version serving stays), so a missing grant shows at the swap and not as a failing call later.
    pub fn check_declared(&self, id: &str, declared: &[String]) -> Result<(), String> {
        let granted = self.granted(id);
        for p in declared {
            if !grantable(p) {
                return Err(format!("the module declares '{p}', which is never granted to a module"));
            }
            if !granted.contains(p) {
                return Err(format!("the module declares '{p}' but it was not granted (modules.grant {id} {p})"));
            }
        }
        Ok(())
    }

    /// Take `permissions` back from module `id` (all of them when empty). Applies to its next host call.
    pub fn revoke(&self, id: &str, permissions: &[String]) -> Result<Vec<String>, CapError> {
        let mut g = self.grants.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = g.clone();
        if permissions.is_empty() {
            next.remove(id);
        } else if let Some(list) = next.get_mut(id) {
            list.retain(|p| !permissions.contains(p));
            if list.is_empty() {
                next.remove(id);
            }
        }
        let out = next.get(id).cloned().unwrap_or_default();
        let mut sources = self.sources.lock().unwrap_or_else(|p| p.into_inner());
        if out.is_empty() {
            sources.remove(id);
        }
        self.save_with(&next, &sources)?;
        *g = next;
        crate::oslog::line(format!("modules: {id} grants now [{}]", out.join(", ")));
        Ok(out)
    }

    /// The caller a module's host call runs as: declared AND granted, never a forbidden one.
    pub fn caller(&self, who: &HostAccess) -> Caller {
        let granted = self.granted(&who.id);
        let permissions = who.declared.iter().filter(|p| granted.contains(p) && grantable(p)).cloned().collect();
        Caller { id: caller_id(&who.id), permissions, user: who.user.clone() }
    }

    fn refuse(&self, who: &HostAccess, cmd: &str, e: CapError) -> CapError {
        crate::oslog::line(format!("modules: host call {cmd} by {}: refused {}: {}", caller_id(&who.id), e.code, e.message));
        e
    }

    /// One host call of module `who`. Checks (in this order): not its own prefix nor a forbidden one, the target's permission
    /// declared and granted, then the dispatch on a thread of its own, answered `timeout` after `modules.hostCallMs`.
    pub fn call(&self, who: &HostAccess, cmd: &str, args: &Value) -> Result<Value, CapError> {
        let module = caller_id(&who.id);
        if cmd.starts_with(who.prefix.as_str()) {
            return Err(self.refuse(who, cmd, CapError::new("permission", format!("{module} may not call its own prefix '{}'", who.prefix))));
        }
        if FORBIDDEN_PREFIXES.iter().any(|p| cmd.starts_with(p)) || FORBIDDEN_CMDS.contains(&cmd) {
            return Err(self.refuse(who, cmd, CapError::new("permission", format!("'{cmd}' is never a module's call"))));
        }
        if !READ_ONLY_CMDS.contains(&cmd) && self.read_only.lock().unwrap_or_else(|p| p.into_inner()).contains_key(&who.id) {
            return Err(self.refuse(who, cmd, CapError::new("read-only", format!("{module} may only read right now (a dry round), so '{cmd}' is refused"))));
        }
        let Some(dispatch) = self.dispatch.lock().unwrap_or_else(|p| p.into_inner()).upgrade() else {
            return Err(CapError::new("unavailable", "the OS bus is not ready yet"));
        };
        let needed = dispatch.permission_of(cmd).map_err(|e| self.refuse(who, cmd, e))?;
        if let Some(p) = needed {
            if !grantable(p) {
                return Err(self.refuse(who, cmd, CapError::new("permission", format!("'{cmd}' needs '{p}', which is never a module's"))));
            }
            if !who.declared.iter().any(|d| d == p) {
                return Err(self.refuse(who, cmd, CapError::new("permission", format!("{module} does not declare '{p}' in its module.json, so '{cmd}' is refused"))));
            }
            if !self.granted(&who.id).iter().any(|g| g == p) {
                return Err(self.refuse(who, cmd, CapError::new("permission", format!("{module} declares '{p}' but it was not granted (modules.grant), so '{cmd}' is refused"))));
            }
        }
        let caller = self.caller(who);
        {
            let mut r = self.running.lock().unwrap_or_else(|p| p.into_inner());
            let e = r.entry(who.run_key()).or_default();
            if e.abandoned > 0 {
                return Err(self.refuse(who, cmd, CapError::new("busy", format!("an earlier host call of {module} timed out and is still running"))));
            }
            e.running += 1;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let abandoned = Arc::new(AtomicBool::new(false));
        let (ab, running, id, c, a) = (abandoned.clone(), self.running.clone(), who.run_key(), cmd.to_string(), args.clone());
        let spawned = std::thread::Builder::new().name("bos-hostcall".into()).spawn(move || {
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch.call(&caller, &c, &a))).unwrap_or_else(|_| Err(CapError::new("failed", "the host call panicked")));
            let _ = tx.send(out);
            let mut r = running.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(e) = r.get_mut(&id) {
                e.running = e.running.saturating_sub(1);
                if ab.load(Ordering::SeqCst) {
                    e.abandoned = e.abandoned.saturating_sub(1);
                }
            }
        });
        if let Err(e) = spawned {
            let mut r = self.running.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(x) = r.get_mut(&who.run_key()) {
                x.running = x.running.saturating_sub(1);
            }
            return Err(CapError::new("failed", format!("the host call could not start: {e}")));
        }
        let out = match rx.recv_timeout(Duration::from_millis(self.settings.host_call_ms)) {
            Ok(out) => out,
            Err(_) => {
                // Mark it abandoned under the same lock its thread takes, so the count never goes wrong.
                let mut r = self.running.lock().unwrap_or_else(|p| p.into_inner());
                match rx.try_recv() {
                    Ok(out) => out,
                    Err(_) => {
                        abandoned.store(true, Ordering::SeqCst);
                        r.entry(who.run_key()).or_default().abandoned += 1;
                        drop(r);
                        return Err(self.refuse(who, cmd, CapError::new("timeout", format!("'{cmd}' did not answer within modules.hostCallMs ({} ms)", self.settings.host_call_ms))));
                    }
                }
            }
        };
        match &out {
            Err(e) => crate::oslog::line(format!("modules: host call {cmd} by {module}: err {}: {}", e.code, e.message)),
            Ok(_) if self.settings.log_calls => crate::oslog::line(format!("modules: host call {cmd} by {module}: ok")),
            Ok(_) => {}
        }
        out
    }
}

fn arg_str<'a>(args: &'a Value, k: &str) -> Result<&'a str, CapError> {
    args.get(k).and_then(Value::as_str).ok_or_else(|| CapError::bad_args(format!("'{k}' is required")))
}

// ---- pclink. -----------------------------------------------------------------------------------------------------------------

/// `pclink.call {pc, method, path, body?}`: [`crate::armory::pcsource::pc_call`] for a module.
pub struct PclinkCap {
    paths: Paths,
}

impl PclinkCap {
    pub fn new(paths: Paths) -> PclinkCap {
        PclinkCap { paths }
    }
}

impl Capability for PclinkCap {
    fn prefix(&self) -> &'static str {
        "pclink."
    }
    fn permission(&self) -> Option<&'static str> {
        Some(PERM_PCLINK)
    }
    fn call(&self, _caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        use crate::armory::pcsource::{pc_call, PcCallError};
        if cmd != "pclink.call" {
            return Err(CapError::new("unknown", format!("'{cmd}' is not a pclink call")));
        }
        let (pc, path) = (arg_str(args, "pc")?, arg_str(args, "path")?);
        let method = args.get("method").and_then(Value::as_str).unwrap_or(if args.get("body").is_some() { "POST" } else { "GET" });
        match pc_call(&self.paths, pc, method, path, args.get("body")) {
            Ok(body) => Ok(json!({ "status": 200, "body": body })),
            Err(PcCallError::Status(status, error)) => Ok(json!({ "status": status, "error": error })),
            Err(PcCallError::Offline(m)) => Err(CapError::new("offline", m)),
            Err(PcCallError::Unpaired(m)) => Err(CapError::new("unpaired", m)),
            Err(PcCallError::WrongPc(m)) => Err(CapError::new("wrong-pc", m)),
            Err(PcCallError::Refused(m)) => Err(CapError::new("refused", m)),
        }
    }
}

// ---- syncfs. -----------------------------------------------------------------------------------------------------------------

/// `syncfs.*`: a module's files under the two sync roots, nowhere else.
pub struct SyncfsCap {
    paths: Paths,
    /// Fixed roots (tests); `None` = resolved per call (the Files root can change in Settings).
    fixed: Option<(Option<PathBuf>, PathBuf)>,
    max_bytes: usize,
}

impl SyncfsCap {
    pub fn new(paths: Paths) -> SyncfsCap {
        let max_bytes = ModuleSettings::load(&paths).syncfs_max_bytes;
        SyncfsCap { paths, fixed: None, max_bytes }
    }

    /// The two roots given (`collections` may be absent: no Files root).
    pub fn with_roots(paths: Paths, collections: Option<PathBuf>, sync: PathBuf, max_bytes: usize) -> SyncfsCap {
        SyncfsCap { paths, fixed: Some((collections, sync)), max_bytes }
    }

    fn root(&self, caller: &Caller, name: &str) -> Result<PathBuf, CapError> {
        let (coll, sync) = match &self.fixed {
            Some((c, s)) => (c.clone(), s.clone()),
            // UR-4: the two roots of the caller's user (their Files root's `Collections`, their `sync`).
            None => {
                let p = caller.paths(&self.paths);
                (crate::fs::open_for(&p).ok().map(|f| f.root().join("Collections")), p.sync_dir())
            }
        };
        match name {
            "collections" => coll.ok_or_else(|| CapError::new("no-root", "there is no Files root on this device")),
            "sync" => Ok(sync),
            _ => Err(CapError::bad_args(format!("root '{name}' is none of collections, sync"))),
        }
    }

    /// `root` + `rel`, refused unless it stays inside the root: plain segments only, and no symlink or junction on the way.
    fn resolve(&self, caller: &Caller, args: &Value, key: &str) -> Result<PathBuf, CapError> {
        let root = self.root(caller, arg_str(args, "root")?)?;
        let rel = arg_str(args, key)?;
        inside(&root, rel)
    }
}

fn outside(rel: &str) -> CapError {
    CapError::new("outside", format!("'{rel}' is not inside the root"))
}

/// The path `rel` names under `root`, refused when it could leave it.
pub fn inside(root: &Path, rel: &str) -> Result<PathBuf, CapError> {
    let p = Path::new(rel);
    // ':' covers a Windows drive and an alternate data stream; '\\' a second separator on Unix.
    if rel.is_empty() || rel.contains([':', '\0']) || p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_))) || rel.split(['/', '\\']).any(|s| s.is_empty() || s == "." || s == "..") {
        return Err(outside(rel));
    }
    std::fs::create_dir_all(root).map_err(|e| CapError::new("failed", format!("the root could not be made: {e}")))?;
    if std::fs::symlink_metadata(root).map(|m| m.file_type().is_symlink()).unwrap_or(true) {
        return Err(CapError::new("outside", "the root is a link"));
    }
    let real_root = std::fs::canonicalize(root).map_err(|e| CapError::new("failed", e.to_string()))?;
    let mut cur = root.to_path_buf();
    for c in p.components() {
        cur.push(c);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Err(outside(rel)),
            Ok(_) => {
                // A junction or reparse point reads as a directory here; its real path tells.
                let real = std::fs::canonicalize(&cur).map_err(|_| outside(rel))?;
                if !real.starts_with(&real_root) {
                    return Err(outside(rel));
                }
            }
            Err(_) => break, // not there yet: nothing below can be a link
        }
    }
    Ok(root.join(p))
}

fn io(e: std::io::Error) -> CapError {
    match e.kind() {
        std::io::ErrorKind::NotFound => CapError::new("not-found", e.to_string()),
        _ => CapError::new("failed", e.to_string()),
    }
}

impl SyncfsCap {
    fn data(&self, args: &Value) -> Result<Vec<u8>, CapError> {
        use base64::Engine;
        let bytes = match (args.get("text").and_then(Value::as_str), args.get("base64").and_then(Value::as_str)) {
            (Some(t), None) => t.as_bytes().to_vec(),
            (None, Some(b)) => base64::engine::general_purpose::STANDARD.decode(b).map_err(|_| CapError::bad_args("'base64' is not base64"))?,
            _ => return Err(CapError::bad_args("give one of 'text' or 'base64'")),
        };
        if bytes.len() > self.max_bytes {
            return Err(CapError::new("too-large", format!("{} bytes is over modules.syncfsMaxBytes", bytes.len())));
        }
        Ok(bytes)
    }

    /// Make the parent folder, then check again that it is still inside (a folder made in between cannot be a link).
    fn parent_ready(&self, caller: &Caller, args: &Value, key: &str) -> Result<PathBuf, CapError> {
        let p = self.resolve(caller, args, key)?;
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        self.resolve(caller, args, key)
    }
}

impl Capability for SyncfsCap {
    fn prefix(&self) -> &'static str {
        "syncfs."
    }
    fn permission(&self) -> Option<&'static str> {
        Some(PERM_SYNCFS)
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        use base64::Engine;
        match cmd {
            "syncfs.read" => {
                let p = self.resolve(caller, args, "path")?;
                let len = std::fs::metadata(&p).map_err(io)?.len();
                if len > self.max_bytes as u64 {
                    return Err(CapError::new("too-large", format!("{len} bytes is over modules.syncfsMaxBytes")));
                }
                let b = std::fs::read(&p).map_err(io)?;
                let mut out = json!({ "base64": base64::engine::general_purpose::STANDARD.encode(&b) });
                if let Ok(t) = String::from_utf8(b) {
                    out["text"] = Value::String(t);
                }
                Ok(out)
            }
            "syncfs.exists" => Ok(json!({ "exists": self.resolve(caller, args, "path")?.exists() })),
            // MOD-SYNC-2: a tombstone removes a record file, a trim a kept version. Files only, never a folder or a link.
            "syncfs.remove" => {
                let p = self.resolve(caller, args, "path")?;
                match std::fs::symlink_metadata(&p) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({ "removed": false })),
                    Err(e) => Err(io(e)),
                    Ok(m) if !m.is_file() => Err(CapError::bad_args("only a file can be removed")),
                    Ok(_) => {
                        std::fs::remove_file(&p).map_err(io)?;
                        Ok(json!({ "removed": true }))
                    }
                }
            }
            "syncfs.write" => {
                let bytes = self.data(args)?;
                let p = self.parent_ready(caller, args, "path")?;
                crate::store::write_atomic(&p, &bytes).map_err(io)?;
                Ok(json!({ "bytes": bytes.len() }))
            }
            "syncfs.append" => {
                use std::io::Write;
                let bytes = self.data(args)?;
                let p = self.parent_ready(caller, args, "path")?;
                let have = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                if have + bytes.len() as u64 > self.max_bytes as u64 {
                    return Err(CapError::new("too-large", "the file would grow over modules.syncfsMaxBytes"));
                }
                let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p).map_err(io)?;
                f.write_all(&bytes).and_then(|_| f.sync_all()).map_err(io)?;
                Ok(json!({ "bytes": have + bytes.len() as u64 }))
            }
            "syncfs.list" => {
                let root = self.root(caller, arg_str(args, "root")?)?;
                let dir = match args.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    Some(rel) => inside(&root, rel)?,
                    None => {
                        std::fs::create_dir_all(&root).map_err(io)?;
                        if std::fs::symlink_metadata(&root).map(|m| m.file_type().is_symlink()).unwrap_or(true) {
                            return Err(CapError::new("outside", "the root is a link"));
                        }
                        root
                    }
                };
                let mut entries = Vec::new();
                for e in std::fs::read_dir(&dir).map_err(io)?.flatten() {
                    let Ok(m) = std::fs::symlink_metadata(e.path()) else { continue };
                    if m.file_type().is_symlink() {
                        continue; // a link is never shown, so it is never followed
                    }
                    entries.push(json!({ "name": e.file_name().to_string_lossy(), "dir": m.is_dir(), "bytes": m.len() }));
                }
                entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                Ok(json!({ "entries": entries }))
            }
            "syncfs.rename" => {
                if args.get("toRoot").is_some_and(|r| r != &args["root"]) {
                    return Err(CapError::bad_args("a rename stays in its root"));
                }
                let from = self.resolve(caller, args, "from")?;
                let to = self.parent_ready(caller, args, "to")?;
                std::fs::rename(&from, &to).map_err(io)?;
                Ok(json!({ "renamed": true }))
            }
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a syncfs call"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::Events;

    fn bus(dir: &Path, ms: u64) -> Arc<HostBus> {
        HostBus::with_settings(&Paths::new(dir), ModuleSettings { host_call_ms: ms, ..ModuleSettings::default() })
    }
    fn who(bus: &Arc<HostBus>, declared: &[&str]) -> HostAccess {
        HostAccess { bus: bus.clone(), id: "sync".into(), prefix: "sync.".into(), declared: declared.iter().map(|s| s.to_string()).collect(), user: crate::paths::UserId::owner() }
    }

    /// Answers the caller it saw, or sleeps `sleep_ms` first.
    struct Echo(&'static str, Option<&'static str>, u64);
    impl Capability for Echo {
        fn prefix(&self) -> &'static str {
            self.0
        }
        fn permission(&self) -> Option<&'static str> {
            self.1
        }
        fn call(&self, caller: &Caller, cmd: &str, _args: &Value) -> Result<Value, CapError> {
            std::thread::sleep(Duration::from_millis(self.2));
            Ok(json!({ "cmd": cmd, "caller": caller.id, "perms": caller.permissions }))
        }
    }

    fn dispatch(caps: Vec<Arc<dyn Capability>>) -> Arc<Dispatch> {
        Arc::new(Dispatch::new(caps, Events::new(4)))
    }

    #[test]
    fn a_granted_call_runs_as_the_module_and_an_ungranted_one_is_refused() {
        let dir = crate::test_dir::TestDir::new("hostcall-grant");
        let b = bus(dir.path(), 2_000);
        let d = dispatch(vec![Arc::new(Echo("syncfs.", Some(PERM_SYNCFS), 0)), Arc::new(Echo("pclink.", Some(PERM_PCLINK), 0))]);
        b.bind(&d);
        let w = who(&b, &[PERM_SYNCFS]);
        // declared, not granted
        let e = b.call(&w, "syncfs.read", &json!({})).unwrap_err();
        assert_eq!(e.code, "permission");
        assert!(e.message.contains("not granted"), "{e}");
        // not declared, even when granted
        b.grant("sync", &[PERM_PCLINK.to_string()]).unwrap();
        let e = b.call(&w, "pclink.call", &json!({})).unwrap_err();
        assert!(e.message.contains("does not declare"), "{e}");
        // declared and granted
        b.grant("sync", &[PERM_SYNCFS.to_string()]).unwrap();
        let v = b.call(&w, "syncfs.read", &json!({})).unwrap();
        assert_eq!(v["caller"], "module:sync");
        assert_eq!(v["perms"], json!([PERM_SYNCFS]), "only declared AND granted");
        // the grant survives a restart; a revoke applies to the next call
        assert_eq!(bus(dir.path(), 2_000).granted("sync"), vec![PERM_PCLINK.to_string(), PERM_SYNCFS.to_string()]);
        b.revoke("sync", &[PERM_SYNCFS.to_string()]).unwrap();
        assert_eq!(b.call(&w, "syncfs.read", &json!({})).unwrap_err().code, "permission");
    }

    #[test]
    fn own_prefix_forbidden_prefixes_and_forbidden_permissions_are_refused() {
        let dir = crate::test_dir::TestDir::new("hostcall-forbid");
        let b = bus(dir.path(), 2_000);
        let d = dispatch(vec![Arc::new(Echo("sync.", None, 0)), Arc::new(Echo("modules.", Some("os.modules"), 0)), Arc::new(Echo("keystore.", Some("keystore"), 0)), Arc::new(Echo("armory.", Some("armory.manage"), 0)), Arc::new(Echo("net.", Some("net.user-origins"), 0))]);
        b.bind(&d);
        let w = who(&b, &["keystore", "os.modules", "armory.manage", "net.user-origins"]);
        assert!(b.call(&w, "sync.round", &json!({})).unwrap_err().message.contains("own prefix"));
        assert!(b.call(&w, "modules.swap", &json!({})).unwrap_err().message.contains("never a module's"));
        assert!(b.call(&w, "keystore.get", &json!({})).unwrap_err().message.contains("never a module's"));
        assert!(b.call(&w, "armory.install", &json!({})).unwrap_err().message.contains("never a module's"));
        assert!(b.call(&w, "net.request_origin", &json!({})).unwrap_err().message.contains("never a module's"));
        for p in ["keystore", "os.modules", "armory.manage", "ssh", "terminal", "process.spawn"] {
            assert_eq!(b.grant("sync", &[p.to_string()]).unwrap_err().code, "permission", "{p}");
        }
        assert!(b.granted("sync").is_empty());
        assert_eq!(b.call(&w, "nothing.here", &json!({})).unwrap_err().code, "unknown");
    }

    #[test]
    fn an_unbound_bus_answers_unavailable() {
        let dir = crate::test_dir::TestDir::new("hostcall-unbound");
        let b = bus(dir.path(), 2_000);
        assert_eq!(b.call(&who(&b, &[]), "x.y", &json!({})).unwrap_err().code, "unavailable");
    }

    #[test]
    fn a_hanging_host_call_times_out_and_the_next_is_busy_until_it_returns() {
        let dir = crate::test_dir::TestDir::new("hostcall-timeout");
        let b = bus(dir.path(), 100);
        let d = dispatch(vec![Arc::new(Echo("slow.", None, 600)), Arc::new(Echo("fast.", None, 0))]);
        b.bind(&d);
        let w = who(&b, &[]);
        let t = std::time::Instant::now();
        assert_eq!(b.call(&w, "slow.x", &json!({})).unwrap_err().code, "timeout");
        assert!(t.elapsed() < Duration::from_millis(500), "answered at the timeout, not when the call ended");
        assert_eq!(b.call(&w, "fast.x", &json!({})).unwrap_err().code, "busy", "one hung call at a time per module");
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(b.call(&w, "fast.x", &json!({})).unwrap()["cmd"], "fast.x", "free again once the hung call returned");
    }

    #[test]
    fn syncfs_stays_inside_its_two_roots() {
        let dir = crate::test_dir::TestDir::new("hostcall-syncfs");
        let coll = dir.path().join("files").join("Collections");
        let sync = dir.path().join("home").join("sync");
        let fs = SyncfsCap::with_roots(Paths::new(dir.path().join("home")), Some(coll.clone()), sync.clone(), 1024);
        let c = Caller { id: "module:sync".into(), permissions: vec![PERM_SYNCFS.into()], user: crate::paths::UserId::owner() };
        fs.call(&c, "syncfs.write", &json!({"root": "collections", "path": "notes/records/a.json", "text": "{}"})).unwrap();
        assert_eq!(std::fs::read_to_string(coll.join("notes/records/a.json")).unwrap(), "{}");
        fs.call(&c, "syncfs.append", &json!({"root": "sync", "path": "journal.jsonl", "text": "a\n"})).unwrap();
        fs.call(&c, "syncfs.append", &json!({"root": "sync", "path": "journal.jsonl", "text": "b\n"})).unwrap();
        assert_eq!(fs.call(&c, "syncfs.read", &json!({"root": "sync", "path": "journal.jsonl"})).unwrap()["text"], "a\nb\n");
        fs.call(&c, "syncfs.rename", &json!({"root": "sync", "from": "journal.jsonl", "to": "old/journal.jsonl"})).unwrap();
        assert_eq!(fs.call(&c, "syncfs.list", &json!({"root": "sync"})).unwrap()["entries"][0]["name"], "old");
        std::fs::write(dir.path().join("secret.txt"), "no").unwrap();
        for bad in ["../secret.txt", "..\\secret.txt", "notes/../../secret.txt", "/etc/passwd", "C:/Windows/win.ini", "C:secret", "a/./b", "", "a//b", "notes/a.json:stream"] {
            for verb in ["syncfs.read", "syncfs.write"] {
                let e = fs.call(&c, verb, &json!({"root": "collections", "path": bad, "text": "x"})).unwrap_err();
                assert!(e.code == "outside" || e.code == "bad-args", "{verb} {bad}: {e}");
            }
        }
        let e = fs.call(&c, "syncfs.rename", &json!({"root": "sync", "from": "old/journal.jsonl", "to": "../escaped"})).unwrap_err();
        assert_eq!(e.code, "outside");
        assert_eq!(fs.call(&c, "syncfs.read", &json!({"root": "home", "path": "x"})).unwrap_err().code, "bad-args", "only the two roots");
        assert_eq!(fs.call(&c, "syncfs.write", &json!({"root": "sync", "path": "big", "text": "x".repeat(2048)})).unwrap_err().code, "too-large");
    }

    #[test]
    fn syncfs_refuses_a_link_out_of_its_root() {
        let dir = crate::test_dir::TestDir::new("hostcall-link");
        let sync = dir.path().join("sync");
        let away = dir.path().join("away");
        std::fs::create_dir_all(&sync).unwrap();
        std::fs::create_dir_all(&away).unwrap();
        std::fs::write(away.join("secret.txt"), "no").unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&away, sync.join("link")).is_ok();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&away, sync.join("link")).is_ok() || std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(sync.join("link")).arg(&away).output().is_ok_and(|o| o.status.success());
        assert!(made, "the test could not make a link or junction");
        let fs = SyncfsCap::with_roots(Paths::new(dir.path()), None, sync.clone(), 1024);
        let c = Caller { id: "module:sync".into(), permissions: vec![PERM_SYNCFS.into()], user: crate::paths::UserId::owner() };
        for verb in ["syncfs.read", "syncfs.write", "syncfs.exists"] {
            assert_eq!(fs.call(&c, verb, &json!({"root": "sync", "path": "link/secret.txt", "text": "x"})).unwrap_err().code, "outside", "{verb}");
        }
        assert_eq!(fs.call(&c, "syncfs.list", &json!({"root": "sync", "path": "link"})).unwrap_err().code, "outside");
        assert!(fs.call(&c, "syncfs.list", &json!({"root": "sync"})).unwrap()["entries"].as_array().unwrap().is_empty(), "a link is not listed");
        assert_eq!(std::fs::read_to_string(away.join("secret.txt")).unwrap(), "no");
        assert_eq!(fs.call(&c, "syncfs.read", &json!({"root": "collections", "path": "a"})).unwrap_err().code, "no-root");
    }

    #[test]
    fn pclink_refuses_an_unpaired_pc_and_a_bad_path() {
        let dir = crate::test_dir::TestDir::new("hostcall-pclink");
        let p = PclinkCap::new(Paths::new(dir.path()));
        let c = Caller { id: "module:sync".into(), permissions: vec![PERM_PCLINK.into()], user: crate::paths::UserId::owner() };
        assert_eq!(p.call(&c, "pclink.call", &json!({"pc": "nope", "path": "v1/hello"})).unwrap_err().code, "refused");
        assert_eq!(p.call(&c, "pclink.call", &json!({"pc": "nope", "path": "../x"})).unwrap_err().code, "refused");
        assert_eq!(p.call(&c, "pclink.call", &json!({"path": "v1/hello"})).unwrap_err().code, "bad-args");
    }
}
