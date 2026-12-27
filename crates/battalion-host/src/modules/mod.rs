// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1: an OS feature as a swappable module (docs/plans/OS-MODULES-PLAN.md).
//!
//! A [`Slot`] owns one command prefix (`notices.`) and the module instance serving it. [`SwapCap`] is the slot as a
//! [`Capability`], so it sits in `Dispatch` like any other and `Dispatch` does not change: the indirection lives here.
//! [`Slot::swap`] does: init the new one, close the gate (new calls wait, bounded), drain in-flight calls, hand the state
//! over, health-check, switch, open the gate. Any failure leaves the old module serving. The old one is kept for a rollback
//! window; too many errors in it switch back and mark that version bad. Numbers are os.json `modules` ([`ModuleSettings`]).
//! The core names no module.

pub mod manifest;
pub mod notices;
pub mod openwith;
pub mod openwith_logic;
pub mod schedule;
pub mod schedule_logic;
#[cfg(feature = "wasm")]
pub mod wasm;

use crate::caps::{Caller, CapError, Capability};
use crate::paths::UserId;
use crate::Paths;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The numbers of the module host (os.json `modules`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModuleSettings {
    /// The longest a swap waits for in-flight calls to finish.
    pub drain_ms: u64,
    /// The longest a call that arrives during a swap waits before it is answered `busy`.
    pub swap_wait_ms: u64,
    /// How long the old version stays loaded after a swap, ready for rollback.
    pub rollback_ms: u64,
    /// Errors (or traps) of the new version inside the window that trigger the rollback.
    pub max_errors: usize,
    /// How often the OS looks in `<home>/modules` for a newer signed version to swap in (0 = never).
    pub watch_ms: u64,
    /// MOD-HEADLESS-1: how often a headless host (bos-server built with feature `wasm`) syncs the module feeds (`armory.moduleFeeds`) while
    /// `armory.autoUpdate.os` is on (0 = only at start). The desktop syncs on its OS-update cadence instead. Default: 6 hours.
    pub feed_sync_ms: u64,
    /// The most work one wasm call may do (wasmtime fuel units).
    pub wasm_fuel: u64,
    /// The most memory a wasm module may grow to (MiB).
    pub wasm_memory_mb: usize,
    /// One OS log line per served call (`modules: <cmd> by <version>: ok id=<n>`), so a swap's "no lost call" is checkable. Off by default.
    pub log_calls: bool,
    /// TEST HOMES ONLY (never the default home): how often the OS answers a request file in `<home>/test-probe/` (0 = off, the
    /// default). It lets a headless test call `modules.*` / `notices.*` and read the answer without the GUI (see `modhost::probe`).
    pub probe_ms: u64,
    /// OS-MODULES-3: the fewest ms between two writes of a module's state to disk (0 = after every change). A change inside
    /// the window is written by the next change, a swap, or the slot's shutdown (`Slot::flush`, also on drop).
    pub state_write_ms: u64,
    /// OS-MODULES-3: the largest state file a module may persist (bytes). A bigger state is not written and is logged.
    pub state_max_bytes: usize,
    /// MOD-HOSTCALL-1: the longest one host call of a module may take before it is answered `timeout` (ms). A timed-out call
    /// that is still running makes that module's next host calls answer `busy` until it returns.
    pub host_call_ms: u64,
    /// MOD-HOSTCALL-1: the most host calls one call into a module may make; more are answered `too-many`.
    pub host_calls_per_call: u32,
    /// MOD-HOSTCALL-1: the fuel one host call costs the module (counted against `wasmFuel`, refused or not), so a module that spams
    /// host calls runs out of fuel like one that loops.
    pub host_call_fuel: u64,
    /// MOD-HOSTCALL-1: the largest file a module reads or writes through `syncfs.*` (bytes).
    pub syncfs_max_bytes: usize,
    /// UR-6: how long a person's instance of a user-scoped module may sit unused before it is stopped (its state is written first,
    /// and it starts again on that person's next call). 0 = never. The owner's instance is never stopped.
    pub user_idle_ms: u64,
}

impl Default for ModuleSettings {
    fn default() -> Self {
        ModuleSettings { drain_ms: 5_000, swap_wait_ms: 2_000, rollback_ms: 60_000, max_errors: 3, watch_ms: 2_000, feed_sync_ms: 21_600_000, wasm_fuel: 200_000_000, wasm_memory_mb: 64, log_calls: false, probe_ms: 0, state_write_ms: 500, state_max_bytes: 1_048_576, host_call_ms: 15_000, host_calls_per_call: 256, host_call_fuel: 1_000_000, syncfs_max_bytes: 16 * 1024 * 1024, user_idle_ms: 600_000 }
    }
}

impl ModuleSettings {
    pub fn load(paths: &Paths) -> ModuleSettings {
        battalion_app_api::settings::section(&paths.os_json(), "modules")
    }
}

/// One version of one OS feature. Values are JSON, the bus's type, so a Rust and a wasm module look the same.
pub trait Module: Send + Sync {
    fn version(&self) -> String;
    /// Called once before the module serves anything (and before a swap's gate closes).
    fn init(&self) -> Result<(), String> {
        Ok(())
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError>;
    /// The swap's canary: an `Err` stops the swap and the old module keeps serving.
    fn health(&self) -> Result<(), String> {
        Ok(())
    }
    /// Opaque, self-versioned bytes for the next version. Empty = no state.
    fn export_state(&self) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }
    fn import_state(&self, _state: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

/// Why a swap or rollback did not happen. The old module is serving in every case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwapError {
    /// A swap is already running.
    Busy,
    /// This version was rolled back before and is not tried again.
    BadVersion(String),
    Init(String),
    Drain,
    State(String),
    Health(String),
    NothingToRollBack,
}

impl std::fmt::Display for SwapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SwapError::Busy => write!(f, "a swap is already running"),
            SwapError::BadVersion(v) => write!(f, "version {v} was rolled back before"),
            SwapError::Init(e) => write!(f, "the new module did not start: {e}"),
            SwapError::Drain => write!(f, "in-flight calls did not finish in time"),
            SwapError::State(e) => write!(f, "the state did not hand over: {e}"),
            SwapError::Health(e) => write!(f, "the new module is not healthy: {e}"),
            SwapError::NothingToRollBack => write!(f, "there is no previous version to go back to"),
        }
    }
}

struct Active {
    module: Arc<dyn Module>,
    version: String,
    errors: AtomicUsize,
    since: Instant,
}

struct State {
    cur: Arc<Active>,
    prev: Option<Arc<Active>>,
    swapping: bool,
    inflight: usize,
    bad: BTreeSet<String>,
}

/// OS-MODULES-3: a slot's state file. Keyed by the slot, so a swap and a restart both find it.
struct Store {
    path: PathBuf,
    last: Option<Instant>,
    /// The bytes on disk now (compared to skip a write that changes nothing).
    written: Vec<u8>,
    dirty: bool,
    /// MOD-FIX-1: where the bad-version marks live (beside the state file), written at the moment of a rollback.
    bad_path: PathBuf,
}

/// One prefix and the module serving it.
pub struct Slot {
    prefix: &'static str,
    permission: Option<&'static str>,
    settings: ModuleSettings,
    st: Mutex<State>,
    cv: Condvar,
    store: Mutex<Option<Store>>,
    /// MOD-FIX-1: the reason of the rollback now running (for the os.log line).
    why: Mutex<String>,
    /// MOD-HOSTCALL-1: the bus a wasm module loaded into this slot calls the host through (`None` = it gets `unavailable`).
    host: Mutex<Option<Arc<crate::hostcall::HostBus>>>,
    /// MOD-SYNC-2: what the owner of this slot wraps around every module version loaded from a file (`None` = served as is).
    adapter: Mutex<Option<Adapter>>,
    /// UR-6: the person this slot serves. The owner for every slot made by [`Slot::new`] (the machine's, and the owner's instance
    /// of a user-scoped module); another person for an instance the slot made for them.
    uid: Mutex<UserId>,
    /// UR-6: set on a user-scoped slot: how to make a person's instance. `None` = a system slot (one instance, as before).
    scope: Mutex<Option<UserScope>>,
    /// UR-6: how the version serving now is made for any instance (set by [`Slot::swap_with`]); `None` = the compiled-in version.
    maker: Mutex<Option<ModuleMaker>>,
    /// UR-6: the other people's instances (the slot itself is the owner's).
    users: Mutex<BTreeMap<String, Instance>>,
}

/// UR-6: makes the compiled-in module of one person's instance of a user-scoped module (`docs/user-roles.md` section 6).
pub type UserModule = Arc<dyn Fn(&UserId) -> Result<Arc<dyn Module>, String> + Send + Sync>;

/// UR-6: makes the module a slot or instance serves from a loaded file; it is called once per instance, so each has its own
/// (wasm instance, host access as that person).
pub type ModuleMaker = Arc<dyn Fn(&Slot) -> Result<Arc<dyn Module>, String> + Send + Sync>;

#[derive(Clone)]
struct UserScope {
    paths: Paths,
    make: UserModule,
}

struct Instance {
    slot: Arc<Slot>,
    used: Instant,
}

/// MOD-SYNC-2: wraps a module version loaded from a file before it is swapped in (with the access its host calls run as), so the
/// owner of a slot can add what every version of its feature needs: the settings passed in, a fallback for calls a version does
/// not serve, a stricter canary in `health`. A generic seam: the core names no feature.
pub type Adapter = Arc<dyn Fn(Arc<dyn Module>, Option<&crate::hostcall::HostAccess>) -> Arc<dyn Module> + Send + Sync>;

fn active(module: Arc<dyn Module>) -> Arc<Active> {
    Arc::new(Active { version: module.version(), module, errors: AtomicUsize::new(0), since: Instant::now() })
}

impl Slot {
    /// A slot serving `module` (already `init`ed by the caller or here).
    pub fn new(prefix: &'static str, permission: Option<&'static str>, module: Arc<dyn Module>, settings: ModuleSettings) -> Result<Arc<Slot>, String> {
        module.init()?;
        let st = State { cur: active(module), prev: None, swapping: false, inflight: 0, bad: BTreeSet::new() };
        Ok(Arc::new(Slot { prefix, permission, settings, st: Mutex::new(st), cv: Condvar::new(), store: Mutex::new(None), why: Mutex::new(String::new()), host: Mutex::new(None), adapter: Mutex::new(None), uid: Mutex::new(UserId::owner()), scope: Mutex::new(None), maker: Mutex::new(None), users: Mutex::new(BTreeMap::new()) }))
    }

    /// OS-MODULES-3: keep this slot's module state in `path`. A state file already there is handed to the serving module now
    /// (a restart); later changes, swaps and `flush` write it back. A file the module does not understand is logged and left alone.
    pub fn persist(&self, path: PathBuf) {
        let bytes = std::fs::read(&path).unwrap_or_default();
        if !bytes.is_empty() {
            let cur = self.lock().cur.clone();
            if let Err(e) = cur.module.import_state(&bytes) {
                crate::oslog::line(format!("modules: {}: saved state not loaded: {e}", self.prefix));
            }
        }
        // MOD-FIX-1: a version rolled back before stays bad across a restart.
        let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        name.push(".bad.json");
        let bad_path = path.with_file_name(name);
        if let Some(marks) = std::fs::read_to_string(&bad_path).ok().and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok()) {
            self.lock().bad.extend(marks);
        }
        *self.store.lock().unwrap_or_else(|p| p.into_inner()) = Some(Store { path, last: None, written: bytes, dirty: false, bad_path });
    }

    /// Write the bad marks now, atomically (not inside the state-write window).
    fn save_bad(&self, bad: &BTreeSet<String>) {
        let g = self.store.lock().unwrap_or_else(|p| p.into_inner());
        let Some(s) = g.as_ref() else { return };
        if let Some(dir) = s.bad_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let list: Vec<&String> = bad.iter().collect();
        if let Err(e) = crate::store::write_atomic(&s.bad_path, serde_json::to_string(&list).unwrap_or_default().as_bytes()) {
            crate::oslog::line(format!("modules: {}: bad version not saved: {e}", self.prefix));
        }
    }

    fn save(&self, state: &[u8], force: bool) {
        let mut g = self.store.lock().unwrap_or_else(|p| p.into_inner());
        let Some(s) = g.as_mut() else { return };
        if state == s.written.as_slice() {
            s.dirty = false;
            return;
        }
        if !force && s.last.is_some_and(|t| t.elapsed() < Duration::from_millis(self.settings.state_write_ms)) {
            s.dirty = true;
            return;
        }
        if state.len() > self.settings.state_max_bytes {
            crate::oslog::line(format!("modules: {}: state is {} bytes, over modules.stateMaxBytes; not saved", self.prefix, state.len()));
            return;
        }
        if let Some(dir) = s.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match crate::store::write_atomic(&s.path, state) {
            Ok(()) => {
                s.written = state.to_vec();
                s.last = Some(Instant::now());
                s.dirty = false;
            }
            Err(e) => crate::oslog::line(format!("modules: {}: state not saved: {e}", self.prefix)),
        }
    }

    /// Write the serving module's state now (shutdown). Also runs when the slot is dropped.
    pub fn flush(&self) {
        let cur = self.lock().cur.clone();
        if let Ok(state) = cur.module.export_state() {
            self.save(&state, true);
        }
        let others: Vec<Arc<Slot>> = self.users.lock().unwrap_or_else(|p| p.into_inner()).values().map(|i| i.slot.clone()).collect();
        for o in others {
            o.flush();
        }
    }

    pub fn prefix(&self) -> &'static str {
        self.prefix
    }

    /// UR-6: the person this slot serves (host calls of its module run as them).
    pub fn user(&self) -> UserId {
        self.uid.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// UR-6: serve this slot per person: the slot stays the owner's instance (same state file, same behaviour as before) and every
    /// other person who calls gets an instance of their own, made by `make`, with its state under that person
    /// ([`Paths::module_state_for`]). Call before the slot serves.
    pub fn per_user(&self, paths: &Paths, make: UserModule) {
        *self.scope.lock().unwrap_or_else(|p| p.into_inner()) = Some(UserScope { paths: paths.system(), make });
    }

    pub fn is_per_user(&self) -> bool {
        self.scope.lock().unwrap_or_else(|p| p.into_inner()).is_some()
    }

    /// `user` for a per-person slot, `system` for the machine's.
    pub fn scope_name(&self) -> &'static str {
        if self.is_per_user() { "user" } else { "system" }
    }

    /// The people with a running instance besides the owner (sorted).
    pub fn instance_users(&self) -> Vec<String> {
        self.users.lock().unwrap_or_else(|p| p.into_inner()).keys().cloned().collect()
    }

    /// One person's instance, started now when they have none. `None` for a system slot and for the owner (the slot itself serves them).
    fn instance_for(&self, uid: &UserId) -> Result<Option<Arc<Slot>>, CapError> {
        let Some(scope) = self.scope.lock().unwrap_or_else(|p| p.into_inner()).clone() else { return Ok(None) };
        if *uid == self.user() {
            return Ok(None);
        }
        let mut g = self.users.lock().unwrap_or_else(|p| p.into_inner());
        // Stop what has sat idle (nobody holds it: no call in flight), writing its state first (Drop).
        if self.settings.user_idle_ms > 0 {
            let idle = Duration::from_millis(self.settings.user_idle_ms);
            g.retain(|_, i| i.used.elapsed() < idle || Arc::strong_count(&i.slot) > 1);
        }
        if let Some(i) = g.get_mut(uid.as_str()) {
            i.used = Instant::now();
            return Ok(Some(i.slot.clone()));
        }
        let fail = |e: String| CapError::new("internal", format!("'{}' could not start for {uid}: {e}", self.prefix));
        let module = (scope.make)(uid).map_err(fail)?;
        let child = Slot::new(self.prefix, self.permission, module, self.settings.clone()).map_err(fail)?;
        *child.uid.lock().unwrap_or_else(|p| p.into_inner()) = uid.clone();
        *child.host.lock().unwrap_or_else(|p| p.into_inner()) = self.host();
        *child.adapter.lock().unwrap_or_else(|p| p.into_inner()) = self.adapter.lock().unwrap_or_else(|p| p.into_inner()).clone();
        child.persist(scope.paths.module_state_for(uid, self.prefix.trim_end_matches('.')));
        // The version the slot serves now (a loaded file) is the version a new instance starts on.
        let maker = self.maker.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(mk) = maker {
            let m = mk(&child).map_err(fail)?;
            child.swap(m).map_err(|e| fail(e.to_string()))?;
        }
        g.insert(uid.as_str().to_string(), Instance { slot: child.clone(), used: Instant::now() });
        Ok(Some(child))
    }

    /// UR-6: swap in the version `make` builds, on this slot and on EVERY running instance of it, or on none: every module is built
    /// first (a build that fails changes nothing), and if a later swap is refused the ones already switched go back. An instance
    /// started afterwards starts on the new version. For a system slot this is [`Slot::swap`] of one module.
    pub fn swap_with(&self, make: ModuleMaker) -> Result<(), SwapError> {
        // Held to the end: an instance cannot start half-way through and miss the new version.
        let users = self.users.lock().unwrap_or_else(|p| p.into_inner());
        let mut targets: Vec<&Slot> = vec![self];
        targets.extend(users.values().map(|i| &*i.slot));
        let mut built = Vec::new();
        for t in &targets {
            built.push(make(t).map_err(SwapError::Init)?);
        }
        let mut done: Vec<&Slot> = Vec::new();
        for (t, m) in targets.iter().zip(built) {
            if let Err(e) = t.swap(m) {
                for d in done {
                    let _ = d.rollback_why("another instance refused the swap");
                }
                return Err(e);
            }
            done.push(t);
        }
        if self.is_per_user() {
            *self.maker.lock().unwrap_or_else(|p| p.into_inner()) = Some(make);
        }
        Ok(())
    }

    /// MOD-HOSTCALL-1: the bus the module versions loaded into this slot from now on call the host through.
    pub fn set_host(&self, bus: Arc<crate::hostcall::HostBus>) {
        *self.host.lock().unwrap_or_else(|p| p.into_inner()) = Some(bus);
    }

    pub fn host(&self) -> Option<Arc<crate::hostcall::HostBus>> {
        self.host.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// MOD-SYNC-2: wrap every module version loaded from a file into this slot from now on (see [`Adapter`]).
    pub fn set_adapter(&self, adapter: Adapter) {
        *self.adapter.lock().unwrap_or_else(|p| p.into_inner()) = Some(adapter);
    }

    /// A module version loaded from a file, as this slot serves it (wrapped by the slot's adapter, when it has one).
    pub fn adapt(&self, module: Arc<dyn Module>, who: Option<&crate::hostcall::HostAccess>) -> Arc<dyn Module> {
        let adapter = self.adapter.lock().unwrap_or_else(|p| p.into_inner()).clone();
        match adapter {
            Some(a) => a(module, who),
            None => module,
        }
    }

    pub fn settings(&self) -> &ModuleSettings {
        &self.settings
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The version serving now.
    pub fn version(&self) -> String {
        self.lock().cur.version.clone()
    }

    /// The version kept for rollback, while its window is open.
    pub fn previous(&self) -> Option<String> {
        let mut g = self.lock();
        self.expire(&mut g);
        g.prev.as_ref().map(|p| p.version.clone())
    }

    fn expire(&self, g: &mut State) {
        if g.prev.is_some() && g.cur.since.elapsed() >= Duration::from_millis(self.settings.rollback_ms) {
            g.prev = None;
        }
    }

    /// Serve one call through the current module. A call during a swap waits (bounded); a module that traps or errs
    /// counts against the rollback window.
    pub fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        // UR-6: a per-person slot answers each person from their own instance.
        if let Some(inst) = self.instance_for(&caller.user)? {
            return inst.call(caller, cmd, args);
        }
        let act = {
            let mut g = self.lock();
            let deadline = Instant::now() + Duration::from_millis(self.settings.swap_wait_ms);
            while g.swapping {
                let now = Instant::now();
                if now >= deadline {
                    return Err(CapError::new("busy", format!("'{}' is being updated, try again", self.prefix)));
                }
                g = self.cv.wait_timeout(g, deadline - now).unwrap_or_else(|p| p.into_inner()).0;
            }
            g.inflight += 1;
            g.cur.clone()
        };
        let out = catch_unwind(AssertUnwindSafe(|| act.module.call(caller, cmd, args))).unwrap_or_else(|_| Err(CapError::new("trap", "the module panicked")));
        let failed = matches!(&out, Err(e) if e.code == "trap" || e.code == "internal");
        let e_trap = matches!(&out, Err(e) if e.code == "trap");
        if self.settings.log_calls {
            let what = match &out {
                Ok(v) => format!("ok{}", v.get("id").map(|i| format!(" id={i}")).unwrap_or_default()),
                Err(e) => format!("err {}", e.code),
            };
            crate::oslog::line(format!("modules: {cmd} by {}: {what}", act.module.version()));
        }
        if out.is_ok() && self.store.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
            if let Ok(state) = act.module.export_state() {
                self.save(&state, false);
            }
        }
        let mut g = self.lock();
        g.inflight -= 1;
        self.cv.notify_all();
        if failed && Arc::ptr_eq(&g.cur, &act) && g.prev.is_some() && act.since.elapsed() < Duration::from_millis(self.settings.rollback_ms) {
            let n = act.errors.fetch_add(1, Ordering::SeqCst) + 1;
            if n >= self.settings.max_errors {
                drop(g);
                let _ = self.rollback_why(&format!("{n} {} in the window", if e_trap { "traps" } else { "errors" }));
            }
        }
        out
    }

    /// Replace the module. On any `Err` the old module is still serving and nothing was lost.
    pub fn swap(&self, new: Arc<dyn Module>) -> Result<(), SwapError> {
        let version = new.version();
        {
            let g = self.lock();
            if g.swapping {
                return Err(SwapError::Busy);
            }
            if g.bad.contains(&version) {
                return Err(SwapError::BadVersion(version));
            }
        }
        new.init().map_err(SwapError::Init)?;
        self.switch(active(new), false)
    }

    /// Go back to the previous version (kept for the rollback window) and mark the current one bad.
    pub fn rollback(&self) -> Result<(), SwapError> {
        let out = self.rollback_why("asked for");
        // UR-6: a per-person slot goes back everywhere (an instance with nothing to go back to stays as it is).
        let others: Vec<Arc<Slot>> = self.users.lock().unwrap_or_else(|p| p.into_inner()).values().map(|i| i.slot.clone()).collect();
        for o in others {
            let _ = o.rollback_why("asked for");
        }
        if out.is_ok() {
            *self.maker.lock().unwrap_or_else(|p| p.into_inner()) = None;
        }
        out
    }

    fn rollback_why(&self, why: &str) -> Result<(), SwapError> {
        *self.why.lock().unwrap_or_else(|p| p.into_inner()) = why.to_string();
        let prev = {
            let mut g = self.lock();
            self.expire(&mut g);
            g.prev.clone().ok_or(SwapError::NothingToRollBack)?
        };
        self.switch(prev, true)
    }

    fn switch(&self, next: Arc<Active>, back: bool) -> Result<(), SwapError> {
        let mut g = self.lock();
        if g.swapping {
            return Err(SwapError::Busy);
        }
        g.swapping = true;
        let old = g.cur.clone();
        let deadline = Instant::now() + Duration::from_millis(self.settings.drain_ms);
        let open = |mut g: MutexGuard<'_, State>, this: &Slot| {
            g.swapping = false;
            this.cv.notify_all();
        };
        while g.inflight > 0 {
            let now = Instant::now();
            if now >= deadline {
                open(g, self);
                return Err(SwapError::Drain);
            }
            g = self.cv.wait_timeout(g, deadline - now).unwrap_or_else(|p| p.into_inner()).0;
        }
        // The gate is closed and nothing is in flight: nobody changes the state under us. The module calls run unlocked.
        drop(g);
        let mut handed = Vec::new();
        let moved = (|| {
            let state = old.module.export_state().map_err(SwapError::State)?;
            if !state.is_empty() || !back {
                next.module.import_state(&state).map_err(SwapError::State)?;
            }
            handed = state;
            next.module.health().map_err(SwapError::Health)
        })();
        let mut g = self.lock();
        if let Err(e) = moved {
            open(g, self);
            return Err(e);
        }
        if back {
            g.bad.insert(old.version.clone());
            let bad = g.bad.clone();
            let why = self.why.lock().unwrap_or_else(|p| p.into_inner()).clone();
            crate::oslog::line(rollback_note(self.prefix, &old.version, &next.version, &why));
            self.save_bad(&bad);
            g.prev = None;
            g.cur = Arc::new(Active { module: next.module.clone(), version: next.version.clone(), errors: AtomicUsize::new(0), since: Instant::now() });
        } else {
            g.prev = Some(old);
            g.cur = next;
        }
        open(g, self);
        if !handed.is_empty() {
            self.save(&handed, true);
        }
        Ok(())
    }
}

/// MOD-FIX-1: the os.log line written at a rollback: module, from -> to, and why.
pub(crate) fn rollback_note(prefix: &str, from: &str, to: &str, why: &str) -> String {
    format!("modules: {} rolled back {from} -> {to}: {why}", prefix.trim_end_matches('.'))
}

impl Drop for Slot {
    fn drop(&mut self) {
        let dirty = self.store.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|s| s.dirty);
        if dirty {
            self.flush();
        }
    }
}

/// A [`Slot`] as a capability: put it in `Dispatch::new(vec![...])`.
pub struct SwapCap(pub Arc<Slot>);

impl Capability for SwapCap {
    fn prefix(&self) -> &'static str {
        self.0.prefix
    }
    fn permission(&self) -> Option<&'static str> {
        self.0.permission
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        self.0.call(caller, cmd, args)
    }
}

#[cfg(test)]
mod tests;

/// The OS notification store's slot (`notices.`): the compiled-in version until a signed module file replaces it.
pub fn notices_slot(paths: &Paths) -> Arc<Slot> {
    let slot = Slot::new(notices::PREFIX, None, Arc::new(notices::Notices::new("1.0.0")), ModuleSettings::load(paths)).expect("the notices module starts");
    slot.persist(paths.module_state(notices::PREFIX.trim_end_matches('.')));
    // UR-6: notices are a person's own list: one instance per person (the owner's is this slot, in its place as before).
    slot.per_user(paths, Arc::new(|_| Ok(Arc::new(notices::Notices::new("1.0.0")) as Arc<dyn Module>)));
    slot
}

/// MOD-OPENWITH-1: the "open with" slot (`openwith.`, permission `os.openwith`, held by the OS shell only): the compiled-in version
/// until a signed module file replaces it. The remembered defaults live in `module-state/openwith/state.bin`; the old
/// `state/open-with.json` is read ONCE (when no state file exists yet) and no longer written.
pub fn openwith_slot(paths: &Paths) -> Arc<Slot> {
    let module = Arc::new(openwith::OpenWith::new("1.0.0"));
    let state = paths.module_state(openwith::PREFIX.trim_end_matches('.'));
    let legacy = (!state.exists()).then(|| std::fs::read(paths.open_with_file()).ok()).flatten();
    let imported = match legacy {
        Some(bytes) => match module.import_state(&bytes) {
            Ok(()) => !bytes.is_empty(),
            Err(e) => {
                crate::oslog::line(format!("modules: openwith: the old defaults file was not read: {e}"));
                false
            }
        },
        None => false,
    };
    let slot = Slot::new(openwith::PREFIX, Some(openwith::PERMISSION), module, ModuleSettings::load(paths)).expect("the openwith module starts");
    slot.persist(state);
    if imported {
        slot.flush();
    }
    // UR-6: the remembered defaults are per person (the owner's is this slot, in its place as before).
    slot.per_user(paths, Arc::new(|_| Ok(Arc::new(openwith::OpenWith::new("1.0.0")) as Arc<dyn Module>)));
    slot
}

/// MOD-SCHEDULE-1: the `schedule.` slot (permission `schedule`, the one an app's manifest asks for): the compiled-in version until a
/// signed module file replaces it. Every registered wake lives in `module-state/schedule/state.bin`, so a swap and an OS restart
/// keep them. The host fronts it (`crate::schedule::ScheduleCap`): the real timer calls `schedule.due`, an app never does.
pub fn schedule_slot(paths: &Paths) -> Arc<Slot> {
    let slot = Slot::new(schedule::PREFIX, Some(battalion_app_api::manifest::PERM_SCHEDULE), Arc::new(schedule::Schedule::new("1.0.0")), ModuleSettings::load(paths)).expect("the schedule module starts");
    slot.persist(paths.module_state(schedule::PREFIX.trim_end_matches('.')));
    slot
}

/// MOD-SYNC-1: the `sync.` slot of this home (permission `os.sync`, held by the OS only): the compiled-in 1.0.0 over today's
/// engine (`collsync::module`, beside the engine it wraps), one per home per process, so every caller reaches the same version. No state file: the bookkeeping
/// stays on disk in the host's format and is never handed to a module.
pub fn sync_slot(paths: &Paths) -> Arc<Slot> {
    crate::collsync::module::slot(paths)
}

/// MOD-CATALOG-1: the `catalog.` slot (permission `os.catalog`, held by the OS only): the compiled-in 1.0.0 (`armory::catalogmod`) until
/// a signed module file replaces it. `sync` gives it the means to fetch and swap modules from the feeds; without it the module
/// only reports the sources. Its state (the sources it last saw and the last module sync) is kept across a restart and a swap.
pub fn catalog_slot(paths: &Paths, sync: Option<crate::armory::catalogmod::ModuleSync>) -> Arc<Slot> {
    crate::armory::catalogmod::slot(paths, sync)
}
