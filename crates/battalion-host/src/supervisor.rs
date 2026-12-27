// SPDX-License-Identifier: MPL-2.0
//! The app supervisor: one app worker per app, owned by the OS. The OS starts its own program as the
//! app's worker (see [`crate::worker`]), the worker loads the app's library and runs it on its own
//! thread. The worker is the OS's child, in its own job (Windows Job Object; unix process group), and
//! the OS holds its stdin: end of file means stop, so when the OS ends for any reason the app ends too.
//! Stopping is: close stdin (the app's `stop` is called), wait `stopTimeoutMs`, end the job.
//! Health, restart with backoff and the ready file are as in contract v1. A leftover recorded by an
//! older run is stopped by its recorded pid and start time, never by name.
//!
//! Isolation is the worker boundary: apps share nothing but the supervisor's bookkeeping, and each
//! app has its own worker, entry, lock, monitor thread and run folder.
//!
//! ```text
//! <home>/run/<id>/ready.json   written by the app (BATTALION_READY_FILE)
//! <home>/run/<id>/token        per-start secret the app may use (BATTALION_TOKEN_FILE)
//! <home>/run/<id>/proc.json    our record: pid + start time of the worker WE started
//! <home>/logs/<id>.log         its stdout and stderr
//! ```
//! A process is ours only when `proc.json` names it and the OS agrees on pid and start time.
//! A ready file with a live pid and no such record is a foreign process: refused, never killed.
//!
//! Numbers live in `os.json` under `"supervisor"` ([`Settings`]); every one has a default.

use crate::lock::{Lock, LockError};
use crate::paths::{BadAppId, Paths, UserId};
use crate::process::{self, ProcId, Worker, WorkerSpec};
use crate::state::{AppState, Current};
use crate::store;
use battalion_app_api::manifest::ProcessSpec;
use battalion_app_api::{env, Health, Manifest, ReadyFile, CONTRACT};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `os.json` -> `"supervisor": { ... }`. Unknown keys are ignored; missing keys take the default.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// How often the ready file is looked at while an app starts.
    pub ready_poll_ms: u64,
    pub health_interval_ms: u64,
    /// One health call that takes longer than this counts as a failed probe.
    pub health_timeout_ms: u64,
    /// Failed probes in a row before a running (but silent) app is killed and restarted.
    pub health_fail_limit: u32,
    pub backoff_initial_ms: u64,
    pub backoff_max_ms: u64,
    /// An app that stayed healthy this long starts its backoff and restart count over.
    pub backoff_reset_after_ms: u64,
    /// Automatic restarts in a row before the supervisor gives up and leaves the app failed.
    pub max_restarts: u32,
    /// Wait after a tree kill for the process to be gone.
    pub kill_wait_ms: u64,
    /// Restart a dead or hung app by itself. Off = it is only reported.
    pub auto_restart: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            ready_poll_ms: 50,
            health_interval_ms: 2_000,
            health_timeout_ms: 2_000,
            health_fail_limit: 3,
            backoff_initial_ms: 1_000,
            backoff_max_ms: 60_000,
            backoff_reset_after_ms: 60_000,
            max_restarts: 5,
            kill_wait_ms: 5_000,
            auto_restart: true,
        }
    }
}

impl Settings {
    pub fn load(paths: &Paths) -> Settings {
        battalion_app_api::settings::section(&paths.os_json(), "supervisor")
    }
    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }
}

#[derive(Debug)]
pub enum SupError {
    BadId(String),
    NotInstalled(String),
    /// The app is not in a state this call can start from or stop (message names it).
    WrongState(String),
    /// Another Armory action or start holds the app lock.
    Busy,
    /// A live process we did not start is on this app's run files. Not touched.
    Foreign { pid: u32 },
    NoProcessPart,
    /// It did not become ready; the message says why (timeout, exit with log tail, bad ready file).
    NotReady(String),
    Io(String),
}
impl std::fmt::Display for SupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SupError::BadId(i) => write!(f, "app id '{i}' is not allowed"),
            SupError::NotInstalled(i) => write!(f, "app '{i}' is not installed"),
            SupError::WrongState(s) => write!(f, "{s}"),
            SupError::Busy => write!(f, "the app is busy with another action"),
            SupError::Foreign { pid } => write!(f, "process {pid} is using this app's run files and was not started by the OS; not touched"),
            SupError::NoProcessPart => write!(f, "{}", not_available(&platform_key())),
            SupError::NotReady(m) => write!(f, "the app did not become ready: {m}"),
            SupError::Io(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for SupError {}
impl From<BadAppId> for SupError {
    fn from(e: BadAppId) -> SupError {
        SupError::BadId(e.0)
    }
}
fn io_err(e: std::io::Error) -> SupError {
    SupError::Io(e.to_string())
}

/// What the run folder of an app says is left of an earlier process (REF-SUP-1). One reading of
/// `proc.json` and `ready.json` for `recover`, `start_locked` and `stop`; each keeps its own action.
enum Leftover {
    /// No record and no live ready-file pid.
    None,
    /// The record matches a live process (pid and start time): ours.
    Ours(Record),
    /// A record whose process is gone; the field is a live ready-file pid (not ours), if any.
    Stale(Option<u32>),
    /// No record, but the ready-file pid is alive: somebody else's.
    Foreign(u32),
    /// `proc.json` could not be read.
    Unreadable(String),
}

impl Leftover {
    fn read(run: &std::path::Path) -> Leftover {
        let rec: Option<Record> = match store::read_json(&run.join("proc.json")) {
            Ok(r) => r,
            Err(e) => return Leftover::Unreadable(e.to_string()),
        };
        let foreign = || -> Option<u32> {
            let text = std::fs::read_to_string(run.join("ready.json")).ok()?;
            let rf = serde_json::from_str::<ReadyFile>(&text).ok()?;
            process::pid_running(rf.pid).then_some(rf.pid)
        };
        match rec {
            Some(r) if process::is_alive(&r.id) => Leftover::Ours(r),
            Some(_) => Leftover::Stale(foreign()),
            None => foreign().map_or(Leftover::None, Leftover::Foreign),
        }
    }
}

/// What the supervisor can say about one app.
#[derive(Debug, Clone, PartialEq)]
pub struct AppStatus {
    pub id: String,
    /// `current.json` state name.
    pub state: String,
    pub pid: Option<u32>,
    pub url: Option<String>,
    pub paused: bool,
    /// Automatic restarts since the app was last stable.
    pub restarts: u32,
    pub last_error: Option<String>,
}

/// Our record of a process we started. The only proof that a pid is ours.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    id: ProcId,
    version: String,
    url: String,
    health: String,
    stop_timeout_ms: u64,
    /// UPDATE-LIVE-1: the app's `prepare` path from its ready file; `None` = the app is not asked before an update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prepare: Option<String>,
}

#[derive(Clone)]
struct Live {
    rec: Record,
    /// The worker, owned by the OS. The last reference dropped ends it and its job.
    worker: Arc<Worker>,
    since: Instant,
}

#[derive(Default)]
struct Entry {
    /// One start/stop/restart at a time per app. Other apps are not affected. Taken with [`Entry::begin`] only.
    op: Mutex<()>,
    /// RUNNING-TRUTH-1: odd while a start, stop or recover is under way; every one moves it by two. [`Supervisor::status`] reads it
    /// before and after, so it never takes the moment between two steps of one for "nothing runs".
    op_seq: AtomicU64,
    live: Mutex<Option<Live>>,
    /// Bumped by every start and stop; a monitor thread of an older value ends itself.
    gen: AtomicU64,
    paused: AtomicBool,
    /// AND-1: the app runs as its page only (a `ui` and no process part for this platform): no worker,
    /// no health, nothing to restart. Same states as a process app (starting, running, stopping, stopped).
    page: AtomicBool,
    restarts: AtomicU32,
    last_error: Mutex<Option<String>>,
}

/// The app's `op` lock, held: see [`Entry::begin`].
struct Op<'a> {
    e: &'a Entry,
    _lock: std::sync::MutexGuard<'a, ()>,
}
impl Drop for Op<'_> {
    fn drop(&mut self) {
        self.e.op_seq.fetch_add(1, Ordering::SeqCst); // before the lock is released
    }
}

impl Entry {
    /// Wait for the app's turn and begin one start, stop or recover.
    fn begin(&self) -> Op<'_> {
        let lock = self.op.lock().unwrap();
        self.op_seq.fetch_add(1, Ordering::SeqCst);
        Op { e: self, _lock: lock }
    }
    /// The worker this run holds, while its process lives.
    fn alive(&self) -> Option<Live> {
        self.live.lock().unwrap().clone().filter(|l| process::is_alive(&l.rec.id))
    }
}

struct Inner {
    paths: Paths,
    settings: Settings,
    /// The OS's own program, started with the worker argument. Tests name their fixture OS here.
    worker_exe: PathBuf,
    apps: Mutex<HashMap<String, Arc<Entry>>>,
    /// BOS-P0-1: apps safe mode turned off for this run: `start` refuses them (the next normal start forgets the list).
    held: Mutex<std::collections::HashSet<String>>,
    /// SVC-APP-2: the OS capabilities url handed to each app started after it is set (`crate::caps`).
    os_url: Mutex<Option<String>>,
}

#[derive(Clone)]
pub struct Supervisor {
    inner: Arc<Inner>,
}

/// WEB-9: what an app with no process part for this host says. On a server (Linux) it is "not available on this server".
pub fn not_available(platform: &str) -> String {
    let place = if platform.starts_with("linux-") { "this server" } else { "this platform" };
    format!("not available on {place}: the app has no process part for {platform}")
}

pub fn platform_key() -> String {
    // AND-1: an Android OS runs pages only (no native app content), so every Android device (the x86_64
    // emulator too) takes the feed's one `android-aarch64` package.
    if cfg!(bos_mobile) {
        return "android-aarch64".into();
    }
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

impl Supervisor {
    /// Settings are read from `os.json` once, here.
    pub fn new(paths: Paths) -> Supervisor {
        let settings = Settings::load(&paths);
        Supervisor::with_settings(paths, settings)
    }
    pub fn with_settings(paths: Paths, settings: Settings) -> Supervisor {
        let exe = std::env::current_exe().unwrap_or_default();
        Supervisor::with_worker_exe(paths, settings, exe)
    }
    /// `worker_exe` is the program that answers to the worker argument (the OS itself).
    pub fn with_worker_exe(paths: Paths, settings: Settings, worker_exe: PathBuf) -> Supervisor {
        Supervisor { inner: Arc::new(Inner { paths, settings, worker_exe, apps: Mutex::new(HashMap::new()), held: Mutex::new(Default::default()), os_url: Mutex::new(None) }) }
    }

    /// SRV-WORKER-1: the page origin this supervisor names for app `id` (`BATTALION_UI_ORIGIN` of its process part): a dev app's
    /// own dev server, else its kept page port. None when it has none. The gateway's process-part proxy presents it as `Origin`.
    pub fn page_origin(&self, id: &str) -> Option<String> {
        let paths = &self.inner.paths;
        match crate::dev::load(paths, id).and_then(|d| d.dev_url) {
            Some(u) => crate::dev::dev_url_origin(&u).ok(),
            None => crate::uiport::origin_for(paths, id).ok(),
        }
    }

    /// BOS-P0-1: safe mode turns app `id` off for this run: every later `start` of it is refused with a plain reason.
    pub fn hold(&self, id: &str) {
        self.inner.held.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string());
    }
    pub fn is_held(&self, id: &str) -> bool {
        self.inner.held.lock().unwrap_or_else(|p| p.into_inner()).contains(id)
    }
    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }
    /// SVC-APP-2: the OS capabilities server's url (`crate::caps::CapsServer::url`): every app started from now on gets it as
    /// `osUrl` / `BATTALION_OS_URL`.
    pub fn set_os_url(&self, url: Option<String>) {
        *self.inner.os_url.lock().unwrap_or_else(|p| p.into_inner()) = url;
    }

    fn entry(&self, id: &str) -> Arc<Entry> {
        self.inner.apps.lock().unwrap().entry(id.to_string()).or_default().clone()
    }
    fn run_dir(&self, id: &str) -> Result<PathBuf, SupError> {
        self.inner.paths.app_dir(id)?; // validates the id
        Ok(self.inner.paths.run_dir(id))
    }
    /// UR-4: app `id`'s `current.json` as this supervisor's user sees it, and the file its run transitions go to. The owner:
    /// `apps/<id>/current.json`, unchanged. Another user: the install record (version, key) from `current.json` with that
    /// user's own run state (`users/<uid>/run/<id>/state.json`, `stopped` until they first start it), so the owner's state and
    /// theirs never mix. While the install engine holds the app (downloading, updating, removing ...) its state shows through
    /// and a start is refused.
    fn load_current(&self, id: &str) -> Result<Option<(Current, PathBuf)>, SupError> {
        let paths = &self.inner.paths;
        let sys_path = paths.current_json(id)?;
        let Some(mut cur) = Current::load(&sys_path).map_err(io_err)? else { return Ok(None) };
        let own = paths.run_state_json(id)?;
        if own == sys_path {
            return Ok(Some((cur, sys_path)));
        }
        if matches!(cur.state, AppState::Stopped | AppState::Starting | AppState::Running | AppState::Stopping | AppState::Failed(_)) {
            cur.state = Current::load(&own).map_err(io_err)?.map(|c| c.state).unwrap_or(AppState::Stopped);
        }
        Ok(Some((cur, own)))
    }

    // ---- public API -------------------------------------------------------------------------

    /// Start an installed, stopped app and return once it is ready and healthy.
    pub fn start(&self, id: &str) -> Result<AppStatus, SupError> {
        if self.is_held(id) {
            return Err(SupError::WrongState(format!("app '{id}' was turned off by safe mode for this run (BattalionOS did not start twice in a row); it starts again after the next normal start")));
        }
        let e = self.entry(id);
        let up = |e: &Entry| e.page.load(Ordering::SeqCst) || e.alive().is_some();
        let was_up = up(&e);
        let op = e.begin();
        // RUNNING-TRUTH-1: somebody else (the apps that come back at the OS's start, another window) started it while this call
        // waited its turn: it runs, which is what was asked.
        if was_up || !up(&e) {
            e.restarts.store(0, Ordering::SeqCst);
            self.start_locked(id, &e)?;
        }
        drop(op);
        self.status(id)
    }

    /// Ask the app to stop (its worker sees end of file on stdin and calls the app's `stop`), then end the worker's job if it does not go in time.
    /// An app that is not running is `Ok`. A foreign process is refused.
    pub fn stop(&self, id: &str) -> Result<AppStatus, SupError> {
        let e = self.entry(id);
        e.gen.fetch_add(1, Ordering::SeqCst); // the monitor ends; no restart races the stop
        let op = e.begin();
        self.stop_locked(id, &e)?;
        drop(op);
        self.status(id)
    }

    /// Stop supervising: no health kills, no restarts. The process keeps running untouched.
    pub fn pause(&self, id: &str) {
        self.entry(id).paused.store(true, Ordering::SeqCst);
    }
    pub fn resume(&self, id: &str) {
        let e = self.entry(id);
        e.paused.store(false, Ordering::SeqCst);
    }

    /// What app `id` is doing now.
    ///
    /// RUNNING-TRUTH-1: `current.json` is what the last transition wrote, not proof that anything runs: an OS that was killed (or
    /// a container that was stopped) leaves `running` there. So an app recorded as up with no live process behind it, and no
    /// start or stop under way, is `stopped`, and whoever opens it starts it.
    pub fn status(&self, id: &str) -> Result<AppStatus, SupError> {
        let e = self.entry(id);
        let seq = e.op_seq.load(Ordering::SeqCst);
        let state = self.load_current(id)?.ok_or_else(|| SupError::NotInstalled(id.into()))?.0.state;
        let (live, page) = (e.alive(), e.page.load(Ordering::SeqCst));
        let settled = seq % 2 == 0 && e.op_seq.load(Ordering::SeqCst) == seq;
        let up = matches!(state, AppState::Starting | AppState::Running | AppState::Stopping);
        // A worker of an older run that still lives (not settled by `recover` yet) is a live process: the record stands.
        let gone = up && settled && live.is_none() && !page && !matches!(Leftover::read(&self.run_dir(id)?), Leftover::Ours(_));
        let last_error = e.last_error.lock().unwrap().clone();
        Ok(AppStatus {
            id: id.into(),
            state: if gone { AppState::Stopped.name() } else { state.name() }.into(),
            pid: live.as_ref().map(|l| l.rec.id.pid),
            url: live.as_ref().map(|l| l.rec.url.clone()),
            paused: e.paused.load(Ordering::SeqCst),
            restarts: e.restarts.load(Ordering::SeqCst),
            last_error,
        })
    }

    /// One health call. `Err` = no answer; `Ok(health)` = whatever the app said.
    pub fn health(&self, id: &str) -> Result<Health, SupError> {
        let live = self.entry(id).live.lock().unwrap().clone().ok_or_else(|| SupError::WrongState(format!("app '{id}' is not running")))?;
        probe(&live.rec, &self.inner.settings).map_err(SupError::NotReady)
    }

    /// UPDATE-LIVE-1: one `POST <prepare>` with the app's per-start secret as bearer. `Ok(None)` = the running app names no
    /// `prepare` (it is not asked before an update); `Err` = it names one but gave no valid answer.
    pub fn prepare(&self, id: &str, req: &battalion_app_api::PrepareRequest) -> Result<Option<battalion_app_api::PrepareAnswer>, SupError> {
        let live = self.entry(id).live.lock().unwrap().clone().ok_or_else(|| SupError::WrongState(format!("app '{id}' is not running")))?;
        let Some(path) = live.rec.prepare.clone() else { return Ok(None) };
        let token = std::fs::read_to_string(self.run_dir(id)?.join("token")).map_err(io_err)?;
        let body = serde_json::to_string(req).map_err(|e| SupError::NotReady(e.to_string()))?;
        let (code, text) = process::http_body("POST", &live.rec.url, &path, Some(token.trim()), Some(&body), Settings::ms(self.inner.settings.health_timeout_ms)).map_err(|e| SupError::NotReady(e.to_string()))?;
        if code != 200 {
            return Err(SupError::NotReady(format!("prepare answered {code}")));
        }
        serde_json::from_str(&text).map(Some).map_err(|e| SupError::NotReady(format!("prepare answer is not valid: {e}")))
    }

    /// SITE-3: one `POST <path>` of a paired computer's call to app `id`'s process part, with the app's per-start secret as bearer
    /// (as [`Supervisor::prepare`]). A stopped app is started first. Answers the status code and the body; waits at most
    /// `timeout_ms` for the answer.
    pub fn peer_call(&self, id: &str, path: &str, body: &str, timeout_ms: u64) -> Result<(u16, String), SupError> {
        if self.entry(id).alive().is_none() {
            self.start(id)?;
        }
        let live = self.entry(id).live.lock().unwrap().clone().ok_or_else(|| SupError::WrongState(format!("app '{id}' is not running")))?;
        let token = std::fs::read_to_string(self.run_dir(id)?.join("token")).map_err(io_err)?;
        process::http_body("POST", &live.rec.url, path, Some(token.trim()), Some(body), Duration::from_millis(timeout_ms)).map_err(|e| SupError::NotReady(e.to_string()))
    }

    /// When the OS starts: settle what an older run left behind. A worker or process recorded in
    /// `proc.json` that still runs is stopped by its recorded pid and start time (never by name),
    /// and an app whose state says up with nothing behind it is set to stopped. Apps are not
    /// adopted: an app belongs to the OS run that started it.
    pub fn recover_all(&self) -> Vec<(String, Result<bool, SupError>)> {
        self.app_ids().into_iter().map(|id| (id.clone(), self.recover(&id))).collect()
    }

    /// APPS-COME-BACK-1: the apps the last run recorded as up and this one does not run: that run ended without stopping them
    /// (a stop records `stopping`, then `stopped`). Asked before [`Supervisor::recover_all`] settles their state.
    pub fn left_up(&self) -> Vec<String> {
        let up = |id: &String| self.load_current(id).ok().flatten().is_some_and(|(c, _)| matches!(c.state, AppState::Starting | AppState::Running));
        self.app_ids().into_iter().filter(|id| up(id) && self.entry(id).live.lock().unwrap().is_none()).collect()
    }

    /// The ids of the app folders, sorted.
    fn app_ids(&self) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(self.inner.paths.apps()) else { return Vec::new() };
        let mut ids: Vec<String> = rd.flatten().filter(|d| d.path().is_dir()).map(|d| d.file_name().to_string_lossy().to_string()).filter(|id| battalion_app_api::manifest::valid_id(id)).collect();
        ids.sort();
        ids
    }

    /// `Ok(true)` = a leftover was stopped or a state was settled.
    pub fn recover(&self, id: &str) -> Result<bool, SupError> {
        let e = self.entry(id);
        let _op = e.begin();
        let Some((mut cur, cur_path)) = self.load_current(id)? else { return Ok(false) };
        if e.live.lock().unwrap().is_some() || e.page.load(Ordering::SeqCst) {
            return Ok(false); // ours, this run
        }
        let run = self.run_dir(id)?;
        let left = Leftover::read(&run);
        let was_up = matches!(cur.state, AppState::Starting | AppState::Running | AppState::Stopping);
        let mut did = false;
        match left {
            Leftover::Unreadable(x) => return Err(SupError::Io(x)),
            Leftover::Ours(rec) => {
                // Recorded by us (pid and start time match): ours to stop, by pid.
                process::kill_tree(&rec.id);
                process::wait_gone(&rec.id, Settings::ms(self.inner.settings.kill_wait_ms));
                self.cleanup(&run);
                did = true;
            }
            Leftover::Stale(..) => {
                self.cleanup(&run);
                did = true;
            }
            Leftover::None | Leftover::Foreign(_) => {}
        }
        if was_up {
            self.mark_dead(&mut cur, &cur_path, "the app ended when the OS ended");
            did = true;
        }
        Ok(did)
    }

    /// The OS exits: stop every running app cleanly (the app's `stop`, the timeout, then the job).
    /// Returns (id, error) of an app that could not be stopped; the exit goes on regardless.
    pub fn stop_all(&self) -> Vec<(String, String)> {
        let ids: Vec<String> = self.inner.apps.lock().unwrap().iter().filter(|(_, e)| e.live.lock().unwrap().is_some() || e.page.load(Ordering::SeqCst)).map(|(k, _)| k.clone()).collect();
        let mut failed = Vec::new();
        for id in ids {
            if let Err(e) = self.stop(&id) {
                failed.push((id, e.to_string()));
            }
        }
        failed
    }

    // ---- start ------------------------------------------------------------------------------

    fn start_locked(&self, id: &str, e: &Arc<Entry>) -> Result<(), SupError> {
        let paths = &self.inner.paths;
        let st = &self.inner.settings;
        // Its process ended and the monitor has not looked yet: settle that first, so this start is not refused as "running".
        if e.live.lock().unwrap().is_some() && e.alive().is_none() {
            self.bury(id, e, "the process ended");
        }
        let (mut cur, cur_path) = self.load_current(id)?.ok_or_else(|| SupError::NotInstalled(id.into()))?;
        if e.live.lock().unwrap().is_some() || e.page.load(Ordering::SeqCst) {
            return Err(SupError::WrongState(format!("app '{id}' is already running")));
        }
        let app_lock = match Lock::try_acquire(&paths.app_lock(id)?) {
            Ok(l) => l,
            Err(LockError::Busy) => return Err(SupError::Busy),
            Err(LockError::Io(x)) => return Err(io_err(x)),
        };
        let run = self.run_dir(id)?;
        std::fs::create_dir_all(&run).map_err(io_err)?;

        // Before anything is written: is something already there that is not ours?
        let ready_path = run.join("ready.json");
        match Leftover::read(&run) {
            Leftover::Unreadable(x) => return Err(SupError::Io(x)),
            // Ours and running although we hold no handle (e.g. adopt was not called): refuse a
            // second copy; the caller adopts or stops it.
            Leftover::Ours(r) => return Err(SupError::WrongState(format!("app '{id}' already has a running process (pid {}); adopt or stop it", r.id.pid))),
            Leftover::Foreign(pid) => return Err(SupError::Foreign { pid }),
            Leftover::Stale(..) | Leftover::None => {}
        }
        self.cleanup(&run); // stale files of a dead process

        match cur.state {
            AppState::Stopped => {}
            AppState::Failed(_) => cur.transition(&cur_path, AppState::Stopped).map_err(io_err)?,
            AppState::Starting | AppState::Running | AppState::Stopping => {
                // The state says up but nothing of ours is: the OS died in between. Settle it.
                self.mark_dead(&mut cur, &cur_path, "no running process behind the recorded state");
            }
            ref s => return Err(SupError::WrongState(format!("app '{id}' is {}, not stopped", s.name()))),
        }

        let version = cur.version.clone();
        let vdir = paths.content_dir(id, &version)?;
        let manifest_text = std::fs::read_to_string(vdir.join("app.json")).map_err(io_err)?;
        let manifest = Manifest::parse(&manifest_text, &platform_key(), CONTRACT).map_err(|x| SupError::NotReady(format!("manifest: {x}")))?;
        let Some(spec) = manifest.process_for(&platform_key()) else {
            // AND-1 page runner: an app with a page and no process part for this platform opens as its page.
            if manifest.ui.is_none() {
                return Err(SupError::NoProcessPart);
            }
            std::fs::create_dir_all(state_dir_of(&manifest, paths, id)?).map_err(io_err)?;
            cur.transition(&cur_path, AppState::Starting).map_err(io_err)?;
            cur.transition(&cur_path, AppState::Running).map_err(io_err)?;
            *e.last_error.lock().unwrap() = None;
            e.page.store(true, Ordering::SeqCst);
            drop(app_lock);
            return Ok(());
        };
        let spec: &ProcessSpec = spec;

        let state_dir = state_dir_of(&manifest, paths, id)?;
        std::fs::create_dir_all(&state_dir).map_err(io_err)?;
        // An app with a page gets the page's origin before it starts: one port that stays the same between runs, so the app
        // can let exactly that origin reach its socket and the page keeps its saved settings.
        let ui_origin = match manifest.ui {
            // A dev app with its own dev server: that server's origin is the page's origin (loopback only, checked at registration).
            Some(_) => match crate::dev::load(paths, id).and_then(|d| d.dev_url) {
                Some(u) => Some(crate::dev::dev_url_origin(&u).map_err(SupError::Io)?),
                None => Some(crate::uiport::origin_for(paths, id).map_err(io_err)?),
            },
            None => None,
        };
        let library = crate::dev::library_to_load(paths, id, &vdir.join(&spec.library)).map_err(SupError::Io)?;
        let token = process::random_token().map_err(io_err)?;
        store::write_atomic(&run.join("token"), token.as_bytes()).map_err(io_err)?;
        let log = paths.logs().join(format!("{id}.log"));
        cur.transition(&cur_path, AppState::Starting).map_err(io_err)?;
        // The OS's own BATTALION_* and whatever the manifest scrubs (`envScrub` prefixes) are not the
        // app's; the contract values are set, the manifest's own values next, and the rest (the
        // user's tools) passes through.
        let env_remove = process::os_env_remove(&spec.env_scrub);
        let mut envs: Vec<(String, String)> = spec.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        // BOS-31: what a developer registered for this dev app (a free port for its server, say) goes on top of its manifest's own.
        if let Some(d) = crate::dev::load(paths, id) {
            envs.extend(d.env);
        }
        envs.extend([
            (env::CONTRACT.into(), CONTRACT.to_string()),
            (env::APP_ID.into(), id.into()),
            (env::APP_VERSION.into(), version.clone()),
            (env::APP_DIR.into(), vdir.display().to_string()),
            (env::STATE_DIR.into(), state_dir.display().to_string()),
            (env::READY_FILE.into(), ready_path.display().to_string()),
            (env::TOKEN_FILE.into(), run.join("token").display().to_string()),
        ]);
        if let Some(o) = &ui_origin {
            envs.push((env::UI_ORIGIN.into(), o.clone()));
        }
        let os_url = self.inner.os_url.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(u) = &os_url {
            envs.push((env::OS_URL.into(), u.clone()));
        }
        // OS-BIN-1: the BattalionOS Path in front of its PATH (read now, so a Settings change applies to the next start).
        crate::tools::apply_to_env(paths, &mut envs);
        // OS-ENV-1: BOS_APP_DATA (its state folder), XDG_* under it, and the installed apps' exports.
        crate::appenv::apply(paths, &state_dir, &mut envs);
        let context = battalion_app_api::abi::Context {
            contract: CONTRACT,
            abi: battalion_app_api::abi::ABI_VERSION,
            app_id: id.into(),
            app_version: version.clone(),
            app_dir: vdir.display().to_string(),
            state_dir: state_dir.display().to_string(),
            ready_file: ready_path.display().to_string(),
            token_file: run.join("token").display().to_string(),
            args: spec.args.clone(),
            ui_origin: ui_origin.clone(),
            os_url,
        };
        let spawn = process::spawn_worker(&WorkerSpec {
            exe: self.inner.worker_exe.clone(),
            library,
            env: envs,
            env_remove,
            cwd: vdir.clone(),
            log: log.clone(),
            context: serde_json::to_string(&context).unwrap_or_default(),
            // LOG-TS-2: cap the log before the worker appends to it (os.json `logs`).
            rotate: Some(crate::applog::Settings::load(paths)),
        });
        let worker = match spawn {
            Ok(w) => Arc::new(w),
            Err(x) => return self.fail_start(&mut cur, &cur_path, &run, None, e, format!("could not start the worker for {}: {x}", spec.library)),
        };
        let pid = worker.id.clone();

        // Wait for the ready file; a process that dies first ends the wait at once.
        let deadline = Instant::now() + Duration::from_millis(spec.ready_timeout_ms);
        let ready = loop {
            if let Ok(text) = std::fs::read_to_string(&ready_path) {
                match ReadyFile::parse(&text, CONTRACT) {
                    Ok(r) => break r,
                    Err(x) => return self.fail_start(&mut cur, &cur_path, &run, Some(&worker), e, x.to_string()),
                }
            }
            if !process::is_alive(&worker.id) {
                let why = process::exit_reason(&log);
                return self.fail_start(&mut cur, &cur_path, &run, Some(&worker), e, why);
            }
            if Instant::now() >= deadline {
                return self.fail_start(&mut cur, &cur_path, &run, Some(&worker), e, format!("no ready file after {} ms", spec.ready_timeout_ms));
            }
            std::thread::sleep(Settings::ms(st.ready_poll_ms));
        };
        let rec = Record {
            id: pid.clone(),
            version,
            url: ready.url.clone(),
            health: ready.health.clone(),
            stop_timeout_ms: spec.stop_timeout_ms,
            prepare: ready.prepare.clone().filter(|p| p.starts_with('/')),
        };
        // First health call must pass inside what is left of the ready window.
        loop {
            match probe(&rec, st) {
                Ok(_) => break,
                Err(m) if Instant::now() >= deadline => return self.fail_start(&mut cur, &cur_path, &run, Some(&worker), e, format!("ready but not healthy: {m}")),
                Err(_) => std::thread::sleep(Settings::ms(st.ready_poll_ms)),
            }
        }
        store::write_json(&run.join("proc.json"), &rec).map_err(io_err)?;
        cur.transition(&cur_path, AppState::Running).map_err(io_err)?;
        *e.last_error.lock().unwrap() = None;
        *e.live.lock().unwrap() = Some(Live { rec, worker, since: Instant::now() });
        let gen = e.gen.fetch_add(1, Ordering::SeqCst) + 1;
        drop(app_lock);
        self.spawn_monitor(id, e, gen);
        Ok(())
    }

    fn fail_start(&self, cur: &mut Current, cur_path: &std::path::Path, run: &std::path::Path, worker: Option<&Arc<Worker>>, e: &Entry, why: String) -> Result<(), SupError> {
        if let Some(w) = worker {
            w.kill();
            process::wait_gone(&w.id, Settings::ms(self.inner.settings.kill_wait_ms));
            w.try_exit();
        }
        self.cleanup(run);
        let _ = cur.transition(cur_path, AppState::Failed(why.clone()));
        let _ = cur.transition(cur_path, AppState::Stopped);
        *e.last_error.lock().unwrap() = Some(why.clone());
        Err(SupError::NotReady(why))
    }

    // ---- stop -------------------------------------------------------------------------------

    fn stop_locked(&self, id: &str, e: &Arc<Entry>) -> Result<(), SupError> {
        let (mut cur, cur_path) = self.load_current(id)?.ok_or_else(|| SupError::NotInstalled(id.into()))?;
        let run = self.run_dir(id)?;
        if e.page.swap(false, Ordering::SeqCst) {
            // A page-only app: nothing to end but its state.
            if cur.state == AppState::Running {
                cur.transition(&cur_path, AppState::Stopping).map_err(io_err)?;
            }
            if cur.state == AppState::Stopping {
                cur.transition(&cur_path, AppState::Stopped).map_err(io_err)?;
            }
            return Ok(());
        }
        let live = e.live.lock().unwrap().clone();
        // `live` = a worker of this run. Without it only a leftover of an older run can be ours: the
        // record and the OS must agree on pid and start time.
        let (rec, worker, foreign) = match live {
            Some(l) => (Some(l.rec), Some(l.worker), None),
            None => match Leftover::read(&run) {
                Leftover::Unreadable(x) => return Err(SupError::Io(x)),
                Leftover::Ours(r) => (Some(r), None, None),
                Leftover::Stale(f) => (None, None, f),
                Leftover::Foreign(p) => (None, None, Some(p)),
                Leftover::None => (None, None, None),
            },
        };
        let Some(rec) = rec else {
            // Nothing of ours is running. A live ready-file pid here is somebody else's: say so, touch nothing.
            if let Some(pid) = foreign {
                if !matches!(cur.state, AppState::Stopped | AppState::Installed) {
                    return Err(SupError::Foreign { pid });
                }
            }
            self.cleanup(&run);
            if matches!(cur.state, AppState::Starting | AppState::Running | AppState::Stopping) {
                self.mark_dead(&mut cur, &cur_path, "stop: no running process");
            }
            return Ok(());
        };
        if cur.state == AppState::Running {
            cur.transition(&cur_path, AppState::Stopping).map_err(io_err)?;
        }
        match &worker {
            Some(w) => {
                // Polite first: the worker sees end of file and calls the app's stop. A hung app does
                // not end; the timeout passes and the job is ended.
                w.close_stdin();
                if !process::wait_gone(&rec.id, Duration::from_millis(rec.stop_timeout_ms)) {
                    w.kill();
                    if !process::wait_gone(&rec.id, Settings::ms(self.inner.settings.kill_wait_ms)) {
                        return Err(SupError::Io(format!("worker {} did not end after its job was ended", rec.id.pid)));
                    }
                } else {
                    w.kill(); // the worker ended on its own; whatever the app started in the job goes with it
                }
                w.try_exit();
            }
            None => {
                process::kill_tree(&rec.id);
                if !process::wait_gone(&rec.id, Settings::ms(self.inner.settings.kill_wait_ms)) {
                    return Err(SupError::Io(format!("process {} did not end after a tree kill", rec.id.pid)));
                }
            }
        }
        *e.live.lock().unwrap() = None;
        self.cleanup(&run);
        if cur.state == AppState::Stopping {
            cur.transition(&cur_path, AppState::Stopped).map_err(io_err)?;
        }
        Ok(())
    }

    // ---- monitor ----------------------------------------------------------------------------

    fn spawn_monitor(&self, id: &str, e: &Arc<Entry>, gen: u64) {
        let (sup, id, e) = (self.clone(), id.to_string(), e.clone());
        let _ = std::thread::Builder::new().name(format!("bos-sup-{id}")).spawn(move || sup.monitor(&id, &e, gen));
    }

    /// Sleep in small slices; false = this monitor was replaced or the OS released the app.
    fn nap(&self, e: &Entry, gen: u64, total: Duration) -> bool {
        let end = Instant::now() + total;
        while Instant::now() < end {
            if e.gen.load(Ordering::SeqCst) != gen {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20).min(total));
        }
        e.gen.load(Ordering::SeqCst) == gen
    }

    fn monitor(&self, id: &str, e: &Arc<Entry>, gen: u64) {
        let st = &self.inner.settings;
        let mut fails = 0u32;
        loop {
            if !self.nap(e, gen, Settings::ms(st.health_interval_ms)) {
                return;
            }
            if e.paused.load(Ordering::SeqCst) {
                continue;
            }
            let Some(live) = e.live.lock().unwrap().clone() else { return };
            let alive = process::is_alive(&live.rec.id);
            if alive && probe(&live.rec, st).is_ok() {
                fails = 0;
                if live.since.elapsed() >= Settings::ms(st.backoff_reset_after_ms) {
                    e.restarts.store(0, Ordering::SeqCst);
                }
                continue;
            }
            if alive {
                fails += 1;
                if fails < st.health_fail_limit {
                    continue;
                }
            }
            let reason = if alive { format!("no healthy answer in {fails} probes") } else { "the process ended".to_string() };
            self.on_failure(id, e, gen, reason);
            return; // a restart starts its own monitor
        }
    }

    fn on_failure(&self, id: &str, e: &Arc<Entry>, gen: u64, reason: String) {
        {
            let _op = e.begin();
            if e.gen.load(Ordering::SeqCst) != gen || e.paused.load(Ordering::SeqCst) {
                return; // stopped, replaced or paused while we waited for the lock
            }
            if !self.bury(id, e, &reason) {
                return;
            }
        }
        if self.inner.settings.auto_restart {
            self.restart_loop(id, e, gen);
        }
    }

    /// The worker of this run failed or is gone: end what is left of it and record why. `false` = there was none. The caller
    /// holds the app's `op`.
    fn bury(&self, id: &str, e: &Entry, reason: &str) -> bool {
        let Some(live) = e.live.lock().unwrap().take() else { return false };
        // Ours (our worker, our job): end it. Another app is never in reach.
        live.worker.kill();
        process::wait_gone(&live.rec.id, Settings::ms(self.inner.settings.kill_wait_ms));
        live.worker.try_exit();
        if let Ok(run) = self.run_dir(id) {
            self.cleanup(&run);
            if let Ok(Some((mut cur, cp))) = self.load_current(id) {
                self.mark_dead(&mut cur, &cp, reason);
            }
        }
        *e.last_error.lock().unwrap() = Some(reason.to_string());
        true
    }

    /// Wait (backoff), start again; a start that fails counts and is retried, up to `max_restarts`.
    fn restart_loop(&self, id: &str, e: &Arc<Entry>, gen: u64) {
        let st = &self.inner.settings;
        loop {
            let n = e.restarts.load(Ordering::SeqCst);
            if n >= st.max_restarts {
                let msg = format!("{}; gave up after {n} restarts", e.last_error.lock().unwrap().clone().unwrap_or_default());
                *e.last_error.lock().unwrap() = Some(msg.clone());
                if let Ok(Some((mut cur, cp))) = self.load_current(id) {
                    let _ = cur.transition(&cp, AppState::Failed(msg));
                }
                return;
            }
            let delay = st.backoff_initial_ms.saturating_mul(1u64 << n.min(20)).min(st.backoff_max_ms);
            // Back off without holding the app's lock: a stop must get in.
            if !self.nap(e, gen, Settings::ms(delay)) {
                return;
            }
            let _op = e.begin();
            if e.gen.load(Ordering::SeqCst) != gen || e.paused.load(Ordering::SeqCst) {
                return;
            }
            e.restarts.fetch_add(1, Ordering::SeqCst);
            match self.start_locked(id, e) {
                Ok(()) => return, // running again, with its own monitor
                Err(err) => *e.last_error.lock().unwrap() = Some(format!("restart failed: {err}")),
            }
        }
    }
    // ---- small helpers ----------------------------------------------------------------------

    /// Remove the run files of a process that is gone (or being replaced). Never the state dir.
    fn cleanup(&self, run: &std::path::Path) {
        for f in ["ready.json", "proc.json", "token"] {
            let _ = std::fs::remove_file(run.join(f));
        }
    }

    /// The state said up, nothing is: record it as failed, then stopped, so a start can follow.
    fn mark_dead(&self, cur: &mut Current, path: &std::path::Path, why: &str) {
        let _ = cur.transition(path, AppState::Failed(why.into()));
        let _ = cur.transition(path, AppState::Stopped);
    }
}

/// UR-4: the supervisors of one home, one per user, so apps are keyed `(user, app)`: each person's app process has its own
/// run folder, token, page port and state, and two people can run the same app at once. The owner's supervisor is the one the
/// OS always had (unscoped paths, `apps/<id>/current.json`), so a login-off start is unchanged. Another user's supervisor is
/// made on first use, with the same settings, worker program, capabilities url and safe-mode holds.
#[derive(Clone)]
pub struct Supervisors {
    owner: Supervisor,
    others: Arc<Mutex<HashMap<UserId, Supervisor>>>,
}

impl Supervisors {
    pub fn new(owner: Supervisor) -> Supervisors {
        Supervisors { owner, others: Arc::new(Mutex::new(HashMap::new())) }
    }
    pub fn owner(&self) -> &Supervisor {
        &self.owner
    }
    /// The supervisor of `uid`'s app processes.
    pub fn for_user(&self, uid: &UserId) -> Supervisor {
        if uid.is_owner() {
            return self.owner.clone();
        }
        let mut m = self.others.lock().unwrap_or_else(|p| p.into_inner());
        m.entry(uid.clone())
            .or_insert_with(|| {
                let o = &self.owner.inner;
                let sup = Supervisor::with_worker_exe(o.paths.system().as_user(uid), o.settings.clone(), o.worker_exe.clone());
                sup.set_os_url(o.os_url.lock().unwrap_or_else(|p| p.into_inner()).clone());
                *sup.inner.held.lock().unwrap_or_else(|p| p.into_inner()) = o.held.lock().unwrap_or_else(|p| p.into_inner()).clone();
                sup
            })
            .clone()
    }
    /// Every user's supervisor gets the url (and every one made later).
    pub fn set_os_url(&self, url: Option<String>) {
        self.owner.set_os_url(url.clone());
        for s in self.others.lock().unwrap_or_else(|p| p.into_inner()).values() {
            s.set_os_url(url.clone());
        }
    }
    /// Safe mode holds app `id` for every user.
    pub fn hold(&self, id: &str) {
        self.owner.hold(id);
        for s in self.others.lock().unwrap_or_else(|p| p.into_inner()).values() {
            s.hold(id);
        }
    }
    /// Stop one user's apps (a switch with `login.stopAppsOnSwitch`, a sign-out). Returns (app, error) of those that failed.
    pub fn stop_user(&self, uid: &UserId) -> Vec<(String, String)> {
        if uid.is_owner() {
            return self.owner.stop_all();
        }
        let sup = self.others.lock().unwrap_or_else(|p| p.into_inner()).get(uid).cloned();
        sup.map(|s| s.stop_all()).unwrap_or_default()
    }
    /// BUG reinstall: app `id` is stopped for EVERY user and the call returns only when each of its worker processes is gone
    /// (`stop` waits: polite end, then the tree kill, then a bounded wait), so a reinstall that follows never meets the old
    /// worker still holding the app's port. The users are those with a supervisor now plus those with a run folder for the app on
    /// disk (a worker an earlier OS run left). A user who never had the app is not an error. Returns (user, error) of failures.
    pub fn stop_app_everywhere(&self, id: &str) -> Vec<(UserId, String)> {
        let mut users: Vec<UserId> = self.others.lock().unwrap_or_else(|p| p.into_inner()).keys().cloned().collect();
        if let Ok(rd) = std::fs::read_dir(self.owner.inner.paths.system().users_dir()) {
            for e in rd.flatten() {
                let Some(uid) = e.file_name().to_str().and_then(|n| UserId::new(n).ok()) else { continue };
                if !uid.is_owner() && !users.contains(&uid) && e.path().join("run").join(id).is_dir() {
                    users.push(uid);
                }
            }
        }
        let mut failed = Vec::new();
        for uid in std::iter::once(UserId::owner()).chain(users) {
            match self.for_user(&uid).stop(id) {
                Ok(_) | Err(SupError::NotInstalled(_)) => {}
                Err(e) => failed.push((uid, e.to_string())),
            }
        }
        failed
    }
    /// RUNNING-TRUTH-1: when the OS starts, [`Supervisor::recover_all`] for every user but the owner: a worker of theirs that
    /// outlived the last run is ended (by its recorded pid and start time), so it never blocks their next start of the app. The
    /// users are those with a run folder on disk.
    pub fn recover_users(&self) -> Vec<(UserId, String, SupError)> {
        let Ok(rd) = std::fs::read_dir(self.owner.inner.paths.system().users_dir()) else { return Vec::new() };
        rd.flatten()
            .filter(|d| d.path().join("run").is_dir())
            .filter_map(|d| d.file_name().to_str().and_then(|n| UserId::new(n).ok()))
            .filter(|uid| !uid.is_owner())
            .flat_map(|uid| self.for_user(&uid).recover_all().into_iter().filter_map(move |(id, r)| r.err().map(|e| (uid.clone(), id, e))))
            .collect()
    }
    /// WEB-7: every app process of every user that is running now: (user, app, pid, restarts since stable). For the sampler.
    pub fn running(&self) -> Vec<(UserId, String, u32, u32)> {
        let mut users: Vec<(UserId, Supervisor)> = self.others.lock().unwrap_or_else(|p| p.into_inner()).iter().map(|(u, s)| (u.clone(), s.clone())).collect();
        users.push((UserId::owner(), self.owner.clone()));
        users
            .into_iter()
            .flat_map(|(u, s)| {
                let ids: Vec<String> = s.inner.apps.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|(_, e)| e.live.lock().unwrap_or_else(|p| p.into_inner()).is_some()).map(|(k, _)| k.clone()).collect();
                ids.into_iter().filter_map(move |id| s.status(&id).ok().and_then(|st| st.pid.map(|pid| (u.clone(), id, pid, st.restarts))))
            })
            .collect()
    }

    /// The OS exits: every user's apps stop.
    pub fn stop_all(&self) -> Vec<(UserId, String, String)> {
        let mut users: Vec<(UserId, Supervisor)> = self.others.lock().unwrap_or_else(|p| p.into_inner()).iter().map(|(u, s)| (u.clone(), s.clone())).collect();
        users.push((UserId::owner(), self.owner.clone()));
        users.into_iter().flat_map(|(u, s)| s.stop_all().into_iter().map(move |(a, e)| (u.clone(), a, e))).collect()
    }
}

pub(crate) fn state_dir_of(m: &Manifest, paths: &Paths, id: &str) -> Result<PathBuf, SupError> {
    // A manifest that names its own folder wins (`state.dir.<os>`); the OS never deletes it.
    // BOS-31: a dev app never uses the folder its manifest names (that is the installed app's real data): it has its own under the
    // OS's own data folder.
    let own = m.state.as_ref().and_then(|s| s.dir.get(std::env::consts::OS)).filter(|d| !d.is_empty()).filter(|_| crate::dev::load(paths, id).is_none());
    match own {
        Some(d) => Ok(PathBuf::from(expand_env(d))),
        None => Ok(paths.data_dir(id)?),
    }
}

/// `%NAME%` (and `$NAME`-free) expansion for a manifest's own state folder.
fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        match rest[i + 1..].find('%') {
            Some(j) => {
                let name = &rest[i + 1..i + 1 + j];
                out.push_str(&std::env::var(name).unwrap_or_default());
                rest = &rest[i + 2 + j..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// One health call against a recorded process. `Err(message)` = unhealthy.
fn probe(rec: &Record, st: &Settings) -> Result<Health, String> {
    let (code, body) = process::http("GET", &rec.url, &rec.health, None, Settings::ms(st.health_timeout_ms)).map_err(|e| e.to_string())?;
    if code != 200 {
        return Err(format!("health answered {code}"));
    }
    let h: Health = serde_json::from_str(&body).map_err(|e| format!("health answer is not valid: {e}"))?;
    if h.ok {
        Ok(h)
    } else {
        Err(h.detail.unwrap_or_else(|| "app says it is not ok".into()))
    }
}

#[cfg(test)]
mod web9_tests {
    use super::*;

    #[test]
    fn a_server_refusal_says_not_available_on_this_server() {
        assert!(not_available("linux-x86_64").starts_with("not available on this server"));
        assert!(not_available("windows-x86_64").contains("this platform"));
    }

    #[test]
    fn the_demo_app_picks_its_linux_part_and_a_windows_only_app_has_none() {
        let text = include_str!("../../../fixtures/demo-app/app.json");
        let m = Manifest::parse(text, "linux-x86_64", CONTRACT).unwrap();
        assert!(format!("{:?}", m.process_for("linux-x86_64").unwrap().library).contains("libdemo_app.so"));
        assert!(m.process_for("linux-aarch64").is_none());
    }
}
