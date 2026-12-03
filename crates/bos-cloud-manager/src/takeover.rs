// SPDX-License-Identifier: MPL-2.0
//! The manager's own update by takeover (design `CLOUD-MANAGER.md` section 7.6, slice C5).
//!
//! The manager runs with `--network host` and binds `127.0.0.1:18995` itself, so there is no published port to move:
//! the port moves with the serving lock. Exactly one process holds `/state/serve.lock` and only the holder binds the
//! port. The handover is a state machine in `/state/takeover.json`, every transition taken under `/state/takeover.lock`
//! (short, a flock: a crash releases it) and journaled in `/state/takeover.jsonl` (the `battalion-host` journal format,
//! its own file so the engine's recovery never reads a manager handover as a service change):
//!
//! ```text
//!   old (serving, holds serve.lock)            watchdog (old image)            next (new image, no restart)
//!   prepared -- start watchdog -- start next
//!   releasing: restart policy off, rename -prev
//!   released -- close listener, drop serve.lock, exit 0
//!                                                                             sees released, takes serve.lock,
//!                                                                             binds, self-check (state + runtime),
//!                                                                             renames itself to the name, restores
//!                                                                             the restart policy, committed,
//!                                                                             removes the watchdog and -prev
//!                                              deadline passed, or old died
//!                                              mid-release, or next died:
//!                                              rolling-back: remove next,
//!                                              rename -prev back, restore its
//!                                              restart policy, start it
//!                                              rolled-back
//! ```
//!
//! Rules that make every crash end with exactly one serving manager:
//! - `next` touches `serve.lock` only once the record says `released`, so an old manager restarted by Docker before
//!   that always gets its lock back and settles the record in its own favour ([`reconcile`]).
//! - The old manager's restart policy is switched off before it lets go, so Docker never restarts it into a fight
//!   with `next`; the watchdog (or a later reconcile) restores it on rollback, `next` copies it on commit.
//! - `committed` and `rolling-back` are exclusive: each is written under `takeover.lock` after re-reading the phase.
//!   Once `rolling-back` is written `next` never commits; once `committed` is written the watchdog never rolls back.
//! - Every step is idempotent, so a restarted watchdog, old or next manager simply runs its part again.
//! - Only the serve-lock holder writes the audit chain (it holds the chain's last hash in memory).
//!
//! Crash points (`crash-points` feature, tests only): `BATTALION_KILL_AT=<point>` ends the process at that point once
//! (a marker under `/state/.crash-points/` keeps a restarted process from dying there again);
//! `BATTALION_HANG_AT=<point>` stops there for good (a new manager that never becomes healthy).

use battalion_host::{store, Journal, Lock, LockError};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const RECORD: &str = "takeover.json";
pub const TAKEOVER_LOCK: &str = "takeover.lock";
pub const JOURNAL: &str = "takeover.jsonl";
pub const RECORD_SCHEMA: u32 = 1;
/// The journal's `app` for a manager handover.
pub const JOURNAL_APP: &str = "battalion-cloud-manager";
/// The restart policy of `next` until it commits, and of nothing else.
pub const NO_RESTART: &str = "no";
/// The watchdog restarts itself when it crashes; it exits 0 once the takeover is settled.
pub const WATCHDOG_RESTART: &str = "on-failure";
/// Environment the old manager never hands to `next` (test-only crash controls).
pub const CRASH_ENV: &[&str] = &["BATTALION_KILL_AT", "BATTALION_HANG_AT"];

/// Every point a crash test kills at, in the order a successful takeover passes them (then the rollback's own).
#[allow(dead_code)] // the crash test and the guard test read it
pub const POINTS: &[&str] = &[
    "old.prepared",
    "old.watchdog-started",
    "old.next-started",
    "old.releasing",
    "old.restart-off",
    "old.renamed",
    "old.released",
    "new.start",
    "new.locked",
    "new.bound",
    "new.checked",
    "new.renamed",
    "new.restart-on",
    "new.committed",
    "new.cleaned",
    "wd.start",
    "wd.rolling-back",
    "wd.next-removed",
    "wd.prev-started",
];

/// A crash point. Without the `crash-points` feature it compiles to nothing.
#[allow(unused_variables)]
pub fn point(root: &Path, name: &str) {
    #[cfg(feature = "crash-points")]
    {
        if std::env::var("BATTALION_KILL_AT").is_ok_and(|v| v == name) {
            let dir = root.join(".crash-points");
            let marker = dir.join(name);
            if !marker.exists() {
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::write(&marker, b"");
                crate::log(&format!("crash point {name}: exiting now (test)"));
                std::process::exit(99);
            }
        }
        if std::env::var("BATTALION_HANG_AT").is_ok_and(|v| v == name) {
            crate::log(&format!("hang point {name}: stopping here for good (test)"));
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Prepared,
    Releasing,
    Released,
    Committed,
    RollingBack,
    RolledBack,
    Aborted,
}

impl Phase {
    /// Nothing more will happen to the containers (cleanup and the audit line may still be owed).
    pub fn settled(self) -> bool {
        matches!(self, Phase::Committed | Phase::RolledBack | Phase::Aborted)
    }
}

/// `/state/takeover.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub schema: u32,
    /// Random per takeover; `next` carries it as `serve --takeover-tx`.
    pub tx: String,
    pub journal_tx: u64,
    pub phase: Phase,
    /// The manager's container name (`battalion-cloud-manager`).
    pub name: String,
    pub prev_id: String,
    pub prev_image: String,
    /// The old container's restart policy, given back to whoever wins.
    pub prev_restart: String,
    pub next_image: String,
    #[serde(default)]
    pub next_id: Option<String>,
    #[serde(default)]
    pub watchdog_id: Option<String>,
    pub version: String,
    pub manifest_sha256: String,
    pub started_at: u64,
    /// Ms since the epoch: `next` must commit before this, or the watchdog rolls back.
    pub deadline: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The audit line for the outcome is written.
    #[serde(default)]
    pub audited: bool,
    /// The leftover containers (watchdog, `-prev`) are removed.
    #[serde(default)]
    pub cleaned: bool,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn next_name(name: &str) -> String {
    format!("{name}-next")
}
pub fn prev_name(name: &str) -> String {
    format!("{name}-prev")
}
pub fn watchdog_name(name: &str) -> String {
    format!("{name}-watchdog")
}

/// The only container names the takeover may touch.
pub fn is_own_name(base: &str, name: &str) -> bool {
    name == base || name == next_name(base) || name == prev_name(base) || name == watchdog_name(base)
}

/// One container as the takeover sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CView {
    pub id: String,
    pub name: String,
    /// The image id (`sha256:...`).
    pub image: String,
    pub running: bool,
    /// Docker's state word: `running`, `restarting`, `exited`, `created`, ...
    pub status: String,
    pub restart: String,
    /// The arguments to the entrypoint (`serve --config ...`).
    pub cmd: Vec<String>,
}

impl CView {
    /// Running, or about to run again under its restart policy.
    pub fn alive(&self) -> bool {
        self.running || self.status == "restarting"
    }
}

/// A clone of the manager's own container: the same mounts (the Docker socket, `/state`, the config), network mode,
/// labels and user environment, with another image, command and restart policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneSpec {
    pub name: String,
    /// An image id or digest-pinned reference.
    pub image: String,
    /// Arguments to the image's entrypoint.
    pub cmd: Vec<String>,
    /// Environment keys left out of the copy.
    pub strip_env: Vec<String>,
    pub restart: String,
    /// The watchdog serves nothing, so it has no health check.
    pub no_healthcheck: bool,
}

/// What the takeover asks of Docker, about the manager's own containers only. Errors are one-line messages.
pub trait SelfRuntime: Send + Sync {
    /// `None` when there is no such container.
    fn inspect(&self, name_or_id: &str) -> Result<Option<CView>, String>;
    /// The local image id of a release image: an image id present locally, or `reference@digest` pulled. Errors when
    /// it cannot be had or does not match the digest.
    fn resolve_image(&self, reference: &str, digest: &str) -> Result<String, String>;
    fn clone_container(&self, src_id: &str, spec: &CloneSpec) -> Result<String, String>;
    fn start(&self, id: &str) -> Result<(), String>;
    /// Kill and remove; a missing container is fine.
    fn remove(&self, id: &str) -> Result<(), String>;
    fn rename(&self, id: &str, name: &str) -> Result<(), String>;
    fn set_restart(&self, id: &str, policy: &str) -> Result<(), String>;
    /// The runtime answers (the new manager's self-check).
    fn ping(&self) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `limits.takeoverWindowMs`: how long `next` has to commit.
    pub window_ms: u64,
    /// `limits.takeoverLockMs`: how long a transition waits for `takeover.lock`.
    pub lock_ms: u64,
    /// `limits.pollMs`: how often the watchdog and `next` look at the record.
    pub poll_ms: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { window_ms: 60_000, lock_ms: 30_000, poll_ms: 250 }
    }
}

pub struct Ctx<'a> {
    pub root: PathBuf,
    pub name: String,
    pub rt: &'a dyn SelfRuntime,
    pub settings: Settings,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PrepareError {
    /// Another takeover is not settled yet.
    Busy,
    /// The release image cannot be had or does not match its digest.
    Image(String),
    /// The release is the image already running.
    SameImage,
    /// The manager's own container is not found under its name.
    NoSelf,
    Failed(String),
}

impl std::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrepareError::Busy => write!(f, "another manager update is in progress"),
            PrepareError::Image(e) => write!(f, "release image: {e}"),
            PrepareError::SameImage => write!(f, "the release is the image already running"),
            PrepareError::NoSelf => write!(f, "the manager's own container was not found by its name"),
            PrepareError::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// What the release names (verified by the caller).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub reference: String,
    pub digest: String,
    pub manifest_sha256: String,
}

impl Ctx<'_> {
    fn path(&self, f: &str) -> PathBuf {
        self.root.join(f)
    }

    pub fn read(&self) -> io::Result<Option<Record>> {
        store::read_json(&self.path(RECORD))
    }

    fn write(&self, r: &Record) -> io::Result<()> {
        store::write_json(&self.path(RECORD), r)
    }

    fn lock(&self) -> io::Result<Lock> {
        match Lock::acquire_within(&self.path(TAKEOVER_LOCK), Duration::from_millis(self.settings.lock_ms)) {
            Ok(l) => Ok(l),
            Err(LockError::Busy) => Err(io::Error::new(io::ErrorKind::WouldBlock, "takeover.lock stayed busy")),
            Err(LockError::Io(e)) => Err(e),
        }
    }

    fn journal(&self) -> io::Result<Journal> {
        Journal::open(self.path(JOURNAL))
    }

    fn step(&self, r: &Record, step: &str) {
        if let Err(e) = self.journal().and_then(|j| j.step(r.journal_tx, step)) {
            crate::log(&format!("takeover: journal step {step}: {e}"));
        }
    }

    fn set_phase(&self, r: &mut Record, phase: Phase) -> io::Result<()> {
        r.phase = phase;
        self.write(r)?;
        let word = serde_json::to_value(phase).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        self.step(r, &word);
        Ok(())
    }

    fn finish_journal(&self, r: &Record) {
        let res = self.journal().and_then(|j| match r.phase {
            Phase::Committed => j.commit(r.journal_tx),
            _ => j.abort(r.journal_tx, r.reason.as_deref().unwrap_or("")),
        });
        if let Err(e) = res {
            crate::log(&format!("takeover: journal end: {e}"));
        }
    }

    /// Remove a container by id, after checking it is one of ours by name. Missing is fine.
    fn remove_own(&self, id: Option<&str>) -> Result<(), String> {
        let Some(id) = id else { return Ok(()) };
        match self.rt.inspect(id)? {
            None => Ok(()),
            Some(c) if is_own_name(&self.name, &c.name) => self.rt.remove(&c.id),
            Some(c) => Err(format!("refused to remove {}: not a manager container", c.name)),
        }
    }

    fn remove_by_name(&self, name: &str) -> Result<(), String> {
        debug_assert!(is_own_name(&self.name, name));
        match self.rt.inspect(name)? {
            Some(c) if c.name == name => self.rt.remove(&c.id),
            _ => Ok(()),
        }
    }
}

/// Settled records need no lock holder's attention any more.
fn done(r: &Record) -> bool {
    r.phase.settled() && r.audited && r.cleaned
}

/// The old manager (serving, holding `serve.lock`) starts a takeover: the record, the watchdog (from its own image),
/// then `next`. On any failure everything it made is removed and the record is `aborted`.
pub fn prepare(ctx: &Ctx, release: &Release, state_arg: &str) -> Result<Record, PrepareError> {
    let fail = |e: io::Error| PrepareError::Failed(e.to_string());
    let _g = ctx.lock().map_err(fail)?;
    if let Some(r) = ctx.read().map_err(fail)? {
        if !r.phase.settled() {
            return Err(PrepareError::Busy);
        }
    }
    let me = ctx.rt.inspect(&ctx.name).map_err(PrepareError::Failed)?.filter(|c| c.name == ctx.name).ok_or(PrepareError::NoSelf)?;
    let next_image = ctx.rt.resolve_image(&release.reference, &release.digest).map_err(PrepareError::Image)?;
    if next_image == me.image {
        return Err(PrepareError::SameImage);
    }
    // Leftovers of an earlier, settled takeover.
    for n in [next_name(&ctx.name), watchdog_name(&ctx.name), prev_name(&ctx.name)] {
        ctx.remove_by_name(&n).map_err(PrepareError::Failed)?;
    }
    let tx = crate::state::new_uuid().map_err(fail)?;
    let journal_tx = ctx.journal().and_then(|mut j| j.begin(JOURNAL_APP, "manager.update", &tx)).map_err(fail)?;
    let now = now_ms();
    let mut r = Record {
        schema: RECORD_SCHEMA,
        tx: tx.clone(),
        journal_tx,
        phase: Phase::Prepared,
        name: ctx.name.clone(),
        prev_id: me.id.clone(),
        prev_image: me.image.clone(),
        prev_restart: me.restart.clone(),
        next_image: next_image.clone(),
        next_id: None,
        watchdog_id: None,
        version: release.version.clone(),
        manifest_sha256: release.manifest_sha256.clone(),
        started_at: now,
        deadline: now + ctx.settings.window_ms,
        reason: None,
        audited: false,
        cleaned: false,
    };
    ctx.write(&r).map_err(fail)?;
    ctx.step(&r, "prepared");
    point(&ctx.root, "old.prepared");
    let made = (|| -> Result<(), String> {
        let wd = CloneSpec {
            name: watchdog_name(&ctx.name),
            image: me.image.clone(),
            cmd: vec!["watchdog".into(), "--state".into(), state_arg.into(), "--tx".into(), tx.clone(), "--name".into(), ctx.name.clone()],
            strip_env: Vec::new(),
            restart: WATCHDOG_RESTART.into(),
            no_healthcheck: true,
        };
        let id = ctx.rt.clone_container(&me.id, &wd)?;
        r.watchdog_id = Some(id.clone());
        ctx.write(&r).map_err(|e| e.to_string())?;
        ctx.rt.start(&id)?;
        point(&ctx.root, "old.watchdog-started");
        let next = CloneSpec {
            name: next_name(&ctx.name),
            image: next_image.clone(),
            cmd: next_cmd(&me.cmd, &tx),
            strip_env: CRASH_ENV.iter().map(|s| s.to_string()).collect(),
            restart: NO_RESTART.into(),
            no_healthcheck: false,
        };
        let id = ctx.rt.clone_container(&me.id, &next)?;
        r.next_id = Some(id.clone());
        ctx.write(&r).map_err(|e| e.to_string())?;
        ctx.rt.start(&id)?;
        point(&ctx.root, "old.next-started");
        Ok(())
    })();
    if let Err(e) = made {
        crate::log(&format!("takeover {tx}: prepare failed: {e}; undoing"));
        let _ = ctx.remove_own(r.next_id.as_deref());
        let _ = ctx.remove_own(r.watchdog_id.as_deref());
        r.reason = Some(format!("prepare failed: {e}"));
        r.cleaned = true;
        let _ = ctx.set_phase(&mut r, Phase::Aborted);
        ctx.finish_journal(&r);
        return Err(PrepareError::Failed(e));
    }
    Ok(r)
}

/// The command of `next`: the old manager's own `serve` arguments (config, listen, state ...) with any earlier
/// takeover flags dropped and `--takeover --takeover-tx <tx>` added.
pub fn next_cmd(old: &[String], tx: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut it = old.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--takeover" | "--new-pair-code" | "--new-control-key" => {}
            "--takeover-tx" => {
                it.next();
            }
            _ => out.push(a.clone()),
        }
    }
    if out.first().map(String::as_str) != Some("serve") {
        out.insert(0, "serve".into());
    }
    out.extend(["--takeover".into(), "--takeover-tx".into(), tx.into()]);
    out
}

/// The old manager, after answering `manager.update` and leaving its accept loop: let go. `Ok(true)`: released, the
/// caller closes its listener, drops the serving lock and exits 0. `Ok(false)`: the takeover was given up (`next`
/// already died, or the watchdog rolled back); keep serving.
pub fn release(ctx: &Ctx, tx: &str) -> io::Result<bool> {
    let _g = ctx.lock()?;
    let Some(mut r) = ctx.read()? else { return Ok(false) };
    if r.tx != tx || r.phase != Phase::Prepared {
        crate::log(&format!("takeover {tx}: not releasing, the record is {:?}", r.phase));
        return Ok(false);
    }
    // A `next` that already died (a broken image) is not worth a handover.
    let next_alive = r.next_id.as_deref().map(|id| ctx.rt.inspect(id)).transpose().map_err(io::Error::other)?.flatten().is_some_and(|c| c.alive());
    if !next_alive {
        crate::log(&format!("takeover {tx}: the new manager is not running; giving the update up, still serving"));
        let _ = ctx.remove_own(r.next_id.as_deref());
        let _ = ctx.remove_own(r.watchdog_id.as_deref());
        r.reason = Some("the new manager stopped before the handover".into());
        r.cleaned = true;
        ctx.set_phase(&mut r, Phase::Aborted)?;
        ctx.finish_journal(&r);
        return Ok(false);
    }
    ctx.set_phase(&mut r, Phase::Releasing)?;
    point(&ctx.root, "old.releasing");
    let res = (|| -> Result<(), String> {
        ctx.rt.set_restart(&r.prev_id, NO_RESTART)?;
        point(&ctx.root, "old.restart-off");
        ctx.rt.rename(&r.prev_id, &prev_name(&ctx.name))?;
        point(&ctx.root, "old.renamed");
        Ok(())
    })();
    if let Err(e) = res {
        crate::log(&format!("takeover {tx}: release failed: {e}; giving the update up, still serving"));
        settle_as_holder(ctx, &mut r, &format!("release failed: {e}"))?;
        return Ok(false);
    }
    ctx.set_phase(&mut r, Phase::Released)?;
    point(&ctx.root, "old.released");
    Ok(true)
}

/// What a `serve --takeover-tx` should do before it touches the serving lock.
#[derive(Debug, PartialEq, Eq)]
pub enum Wait {
    /// The old manager let go: take the lock and the port before the deadline.
    Proceed(Record),
    /// This takeover already committed (Docker restarted the new manager): serve normally, finish the cleanup.
    Committed(Record),
    /// The takeover was given up or belongs to another update: exit.
    Abandon(String),
}

/// `next`, before the serving lock: wait for `released`.
pub fn await_release(ctx: &Ctx, tx: &str) -> io::Result<Wait> {
    loop {
        let r = ctx.read()?;
        match r {
            Some(r) if r.tx == tx => match r.phase {
                Phase::Released => return Ok(Wait::Proceed(r)),
                Phase::Committed => return Ok(Wait::Committed(r)),
                Phase::Prepared | Phase::Releasing if now_ms() < r.deadline => {}
                p => return Ok(Wait::Abandon(format!("the takeover is {p:?}"))),
            },
            Some(_) | None => return Ok(Wait::Abandon("no takeover for this tx".into())),
        }
        std::thread::sleep(Duration::from_millis(ctx.settings.poll_ms));
    }
}

/// `next`, holding the serving lock and the port, after its self-check: commit. Errors mean the takeover was rolled
/// back under it; the caller exits.
pub fn commit(ctx: &Ctx, tx: &str) -> Result<Record, String> {
    let _g = ctx.lock().map_err(|e| e.to_string())?;
    let mut r = ctx.read().map_err(|e| e.to_string())?.ok_or("the takeover record is gone")?;
    if r.tx != tx {
        return Err("another takeover replaced this one".into());
    }
    match r.phase {
        Phase::Released => {}
        Phase::Committed => return Ok(r),
        p => return Err(format!("the takeover is {p:?}")),
    }
    let next_id = r.next_id.clone().ok_or("the record has no new container")?;
    let me = ctx.rt.inspect(&next_id)?.ok_or("the new manager's container is not found")?;
    if me.name != ctx.name {
        if let Some(other) = ctx.rt.inspect(&ctx.name)?.filter(|c| c.name == ctx.name && c.id != me.id) {
            return Err(format!("the name {} is still taken by {}", ctx.name, other.id));
        }
        ctx.rt.rename(&next_id, &ctx.name)?;
    }
    point(&ctx.root, "new.renamed");
    ctx.rt.set_restart(&next_id, &r.prev_restart)?;
    point(&ctx.root, "new.restart-on");
    ctx.set_phase(&mut r, Phase::Committed).map_err(|e| e.to_string())?;
    ctx.finish_journal(&r);
    point(&ctx.root, "new.committed");
    Ok(r)
}

/// The serve-lock holder that is not this takeover's `next` settles an unsettled record in its own favour: remove
/// `next` and the watchdog, give its container back the name and restart policy. `aborted` before the release,
/// `rolled-back` after.
fn settle_as_holder(ctx: &Ctx, r: &mut Record, reason: &str) -> io::Result<()> {
    let e = io::Error::other;
    ctx.remove_own(r.next_id.as_deref()).map_err(e)?;
    ctx.remove_own(r.watchdog_id.as_deref()).map_err(e)?;
    if let Some(prev) = ctx.rt.inspect(&r.prev_id).map_err(e)? {
        if prev.name != ctx.name {
            ctx.rt.rename(&prev.id, &ctx.name).map_err(e)?;
        }
        ctx.rt.set_restart(&prev.id, &r.prev_restart).map_err(e)?;
    }
    r.reason.get_or_insert_with(|| reason.into());
    r.cleaned = true;
    let phase = if r.phase == Phase::Prepared { Phase::Aborted } else { Phase::RolledBack };
    ctx.set_phase(r, phase)?;
    ctx.finish_journal(r);
    Ok(())
}

/// What [`reconcile`] did, for the audit line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // made once per start
pub enum Outcome {
    Nothing,
    /// `manager-update-aborted`, `manager-rolled-back` or `done` (committed).
    Audit { outcome: &'static str, record: Record },
}

/// Every manager that holds the serving lock runs this before serving. `my_tx` is its own `--takeover-tx`, if any.
/// The caller writes the audit line of the outcome and then calls [`mark_audited`].
pub fn reconcile(ctx: &Ctx, my_tx: Option<&str>) -> io::Result<Outcome> {
    let _g = ctx.lock()?;
    // No takeover writer runs while this lock is held: its temp files are safe to sweep now.
    let _ = sweep_takeover_temp(&ctx.root);
    let Some(mut r) = ctx.read()? else { return Ok(Outcome::Nothing) };
    if done(&r) {
        return Ok(Outcome::Nothing);
    }
    let mine = my_tx == Some(r.tx.as_str());
    match r.phase {
        Phase::Committed => {
            if mine && !r.cleaned {
                ctx.remove_own(r.watchdog_id.as_deref()).map_err(io::Error::other)?;
                ctx.remove_own(Some(&r.prev_id)).map_err(io::Error::other)?;
                r.cleaned = true;
                ctx.write(&r)?;
                point(&ctx.root, "new.cleaned");
            }
            if mine && !r.audited {
                return Ok(Outcome::Audit { outcome: "done", record: r });
            }
            if !mine {
                crate::log(&format!("takeover {}: committed to another container, yet this one holds the serving lock", r.tx));
            }
            Ok(Outcome::Nothing)
        }
        Phase::Aborted | Phase::RolledBack => {
            if !r.cleaned {
                ctx.remove_own(r.next_id.as_deref()).map_err(io::Error::other)?;
                ctx.remove_own(r.watchdog_id.as_deref()).map_err(io::Error::other)?;
                r.cleaned = true;
                ctx.write(&r)?;
            }
            let outcome = if r.phase == Phase::Aborted { "manager-update-aborted" } else { "manager-rolled-back" };
            Ok(if r.audited { Outcome::Nothing } else { Outcome::Audit { outcome, record: r } })
        }
        Phase::Released if mine => Ok(Outcome::Nothing), // the commit path handles it
        _ => {
            crate::log(&format!("takeover {}: found {:?} while holding the serving lock; settling it for this manager", r.tx, r.phase));
            settle_as_holder(ctx, &mut r, "the old manager restarted before the handover finished")?;
            let outcome = if r.phase == Phase::Aborted { "manager-update-aborted" } else { "manager-rolled-back" };
            Ok(Outcome::Audit { outcome, record: r })
        }
    }
}

fn sweep_takeover_temp(root: &Path) -> io::Result<()> {
    for e in std::fs::read_dir(root)? {
        let name = e?.file_name().to_string_lossy().into_owned();
        if name.starts_with(".takeover.") && name.ends_with(".tmp") {
            let _ = std::fs::remove_file(root.join(&name));
        }
    }
    Ok(())
}

pub fn mark_audited(ctx: &Ctx, tx: &str) -> io::Result<()> {
    let _g = ctx.lock()?;
    if let Some(mut r) = ctx.read()? {
        if r.tx == tx && !r.audited {
            r.audited = true;
            ctx.write(&r)?;
        }
    }
    Ok(())
}

/// Why the watchdog should roll back now, if it should.
fn rollback_reason(ctx: &Ctx, r: &Record) -> Result<Option<String>, String> {
    if r.phase == Phase::RollingBack {
        return Ok(Some(r.reason.clone().unwrap_or_else(|| "resuming a rollback".into())));
    }
    if now_ms() > r.deadline {
        return Ok(Some("the new manager did not commit within the window".into()));
    }
    let alive = |id: Option<&str>| -> Result<bool, String> { Ok(match id { Some(id) => ctx.rt.inspect(id)?.is_some_and(|c| c.alive()), None => false }) };
    match r.phase {
        Phase::Releasing if !alive(Some(&r.prev_id))? => Ok(Some("the old manager stopped during the release".into())),
        Phase::Released if !alive(r.next_id.as_deref())? => Ok(Some("the new manager stopped before it committed".into())),
        _ => Ok(None),
    }
}

/// The watchdog's rollback. Idempotent: a restarted watchdog resumes at `rolling-back`.
pub fn rollback(ctx: &Ctx, tx: &str, reason: &str) -> io::Result<()> {
    let _g = ctx.lock()?;
    let Some(mut r) = ctx.read()? else { return Ok(()) };
    if r.tx != tx || r.phase.settled() {
        return Ok(());
    }
    let e = io::Error::other;
    if r.phase != Phase::RollingBack {
        r.reason = Some(reason.into());
        ctx.set_phase(&mut r, Phase::RollingBack)?;
    }
    point(&ctx.root, "wd.rolling-back");
    ctx.remove_own(r.next_id.as_deref()).map_err(e)?;
    point(&ctx.root, "wd.next-removed");
    match ctx.rt.inspect(&r.prev_id).map_err(e)? {
        Some(prev) => {
            if prev.name != ctx.name {
                ctx.rt.rename(&prev.id, &ctx.name).map_err(e)?;
            }
            ctx.rt.set_restart(&prev.id, &r.prev_restart).map_err(e)?;
            ctx.rt.start(&prev.id).map_err(e)?;
        }
        None => crate::log(&format!("takeover {tx}: the old manager's container is gone; nothing to roll back to")),
    }
    point(&ctx.root, "wd.prev-started");
    ctx.set_phase(&mut r, Phase::RolledBack)?;
    ctx.finish_journal(&r);
    crate::log(&format!("takeover {tx}: rolled back ({reason})"));
    Ok(())
}

/// The watchdog's loop: exit once the takeover is settled; roll back when it must.
pub fn watch(ctx: &Ctx, tx: &str) -> io::Result<()> {
    point(&ctx.root, "wd.start");
    loop {
        let r = match ctx.read()? {
            Some(r) if r.tx == tx => r,
            _ => return Ok(()),
        };
        if r.phase.settled() {
            return Ok(());
        }
        match rollback_reason(ctx, &r) {
            Ok(Some(reason)) => return rollback(ctx, tx, &reason),
            Ok(None) => {}
            Err(e) => crate::log(&format!("watchdog: {e}")),
        }
        std::thread::sleep(Duration::from_millis(ctx.settings.poll_ms));
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// Containers in memory.
    #[derive(Default)]
    pub struct Fake {
        pub c: Mutex<BTreeMap<String, CView>>,
        pub n: Mutex<u32>,
        pub images: Vec<String>,
    }

    impl Fake {
        pub fn with_self(name: &str, image: &str) -> Fake {
            let f = Fake { images: vec!["sha256:new".into(), image.into()], ..Default::default() };
            f.c.lock().unwrap().insert("id-old".into(), CView { id: "id-old".into(), name: name.into(), image: image.into(), running: true, status: "running".into(), restart: "unless-stopped".into(), cmd: vec!["serve".into()] });
            f
        }
        pub fn by_name(&self, n: &str) -> Option<CView> {
            self.c.lock().unwrap().values().find(|c| c.name == n).cloned()
        }
        pub fn stop(&self, id: &str) {
            if let Some(c) = self.c.lock().unwrap().get_mut(id) {
                c.running = false;
                c.status = "exited".into();
            }
        }
    }

    impl SelfRuntime for Fake {
        fn inspect(&self, k: &str) -> Result<Option<CView>, String> {
            let c = self.c.lock().unwrap();
            Ok(c.get(k).cloned().or_else(|| c.values().find(|v| v.name == k).cloned()))
        }
        fn resolve_image(&self, _r: &str, d: &str) -> Result<String, String> {
            self.images.iter().find(|i| *i == d).cloned().ok_or_else(|| format!("no image {d}"))
        }
        fn clone_container(&self, _src: &str, s: &CloneSpec) -> Result<String, String> {
            let mut n = self.n.lock().unwrap();
            *n += 1;
            let id = format!("id-{}", *n);
            let mut c = self.c.lock().unwrap();
            if c.values().any(|v| v.name == s.name) {
                return Err(format!("name {} in use", s.name));
            }
            c.insert(id.clone(), CView { id: id.clone(), name: s.name.clone(), image: s.image.clone(), running: false, status: "created".into(), restart: s.restart.clone(), cmd: s.cmd.clone() });
            Ok(id)
        }
        fn start(&self, id: &str) -> Result<(), String> {
            let mut c = self.c.lock().unwrap();
            let v = c.get_mut(id).ok_or("no such container")?;
            v.running = true;
            v.status = "running".into();
            Ok(())
        }
        fn remove(&self, id: &str) -> Result<(), String> {
            self.c.lock().unwrap().remove(id);
            Ok(())
        }
        fn rename(&self, id: &str, name: &str) -> Result<(), String> {
            let mut c = self.c.lock().unwrap();
            if c.values().any(|v| v.name == name && v.id != id) {
                return Err(format!("name {name} in use"));
            }
            c.get_mut(id).ok_or("no such container")?.name = name.into();
            Ok(())
        }
        fn set_restart(&self, id: &str, p: &str) -> Result<(), String> {
            self.c.lock().unwrap().get_mut(id).ok_or("no such container")?.restart = p.into();
            Ok(())
        }
        fn ping(&self) -> Result<(), String> {
            Ok(())
        }
    }

    const N: &str = "mgr";

    fn ctx<'a>(dir: &Path, rt: &'a Fake) -> Ctx<'a> {
        Ctx { root: dir.to_path_buf(), name: N.into(), rt, settings: Settings { window_ms: 60_000, lock_ms: 1000, poll_ms: 5 } }
    }

    fn rel() -> Release {
        Release { version: "0.2.0".into(), reference: "bos-test".into(), digest: "sha256:new".into(), manifest_sha256: "ab".repeat(32) }
    }

    fn names(f: &Fake) -> Vec<String> {
        f.c.lock().unwrap().values().map(|c| c.name.clone()).collect()
    }

    #[test]
    fn every_crash_point_in_the_source_is_listed() {
        let src = include_str!("takeover.rs").to_string() + include_str!("main.rs");
        let mut found: Vec<&str> = src.match_indices("point(&").filter_map(|(i, _)| src[i..].split('"').nth(1)).filter(|p| p.contains('.') && p.bytes().all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'-')).collect();
        found.sort();
        found.dedup();
        let mut listed = POINTS.to_vec();
        listed.sort();
        assert_eq!(found, listed);
    }

    #[test]
    fn next_cmd_keeps_the_serve_args_and_replaces_old_takeover_flags() {
        let old: Vec<String> = ["serve", "--config", "/c.json", "--takeover", "--takeover-tx", "old", "--new-pair-code"].iter().map(|s| s.to_string()).collect();
        assert_eq!(next_cmd(&old, "t1"), ["serve", "--config", "/c.json", "--takeover", "--takeover-tx", "t1"]);
        assert_eq!(next_cmd(&[], "t2"), ["serve", "--takeover", "--takeover-tx", "t2"]);
    }

    #[test]
    fn a_full_takeover_ends_with_the_new_manager_under_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::with_self(N, "sha256:old");
        let c = ctx(dir.path(), &f);
        let r = prepare(&c, &rel(), "/state").unwrap();
        assert_eq!(names(&f).len(), 3);
        assert!(release(&c, &r.tx).unwrap());
        assert_eq!(f.by_name("mgr-prev").unwrap().restart, "no");
        assert!(matches!(await_release(&c, &r.tx).unwrap(), Wait::Proceed(_)));
        let r = commit(&c, &r.tx).unwrap();
        assert_eq!(r.phase, Phase::Committed);
        // the committed manager cleans up and owes the audit line once
        assert!(matches!(reconcile(&c, Some(&r.tx)).unwrap(), Outcome::Audit { outcome: "done", .. }));
        assert_eq!(names(&f), vec!["mgr".to_string()]);
        let me = f.by_name(N).unwrap();
        assert_eq!((me.image.as_str(), me.restart.as_str()), ("sha256:new", "unless-stopped"));
        mark_audited(&c, &r.tx).unwrap();
        assert_eq!(reconcile(&c, Some(&r.tx)).unwrap(), Outcome::Nothing);
        // the journal closed the transaction
        assert!(Journal::open(dir.path().join(JOURNAL)).unwrap().pending().unwrap().is_empty());
    }

    #[test]
    fn a_second_update_while_one_is_open_is_busy_and_the_same_image_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::with_self(N, "sha256:old");
        let c = ctx(dir.path(), &f);
        assert_eq!(prepare(&c, &Release { digest: "sha256:old".into(), ..rel() }, "/state").unwrap_err(), PrepareError::SameImage);
        prepare(&c, &rel(), "/state").unwrap();
        assert_eq!(prepare(&c, &rel(), "/state").unwrap_err(), PrepareError::Busy);
        assert!(matches!(prepare(&c, &Release { digest: "sha256:none".into(), ..rel() }, "/state"), Err(PrepareError::Busy)));
    }

    #[test]
    fn an_old_manager_restarted_before_the_release_aborts_and_keeps_serving() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::with_self(N, "sha256:old");
        let c = ctx(dir.path(), &f);
        let r = prepare(&c, &rel(), "/state").unwrap();
        // old crashes here; Docker restarts it; it takes serve.lock and reconciles
        assert!(matches!(reconcile(&c, None).unwrap(), Outcome::Audit { outcome: "manager-update-aborted", .. }));
        assert_eq!(names(&f), vec![N.to_string()]);
        assert_eq!(c.read().unwrap().unwrap().phase, Phase::Aborted);
        assert!(matches!(await_release(&c, &r.tx).unwrap(), Wait::Abandon(_)));
        assert!(Journal::open(dir.path().join(JOURNAL)).unwrap().pending().unwrap().is_empty());
    }

    #[test]
    fn a_dead_new_manager_is_rolled_back_by_the_watchdog() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::with_self(N, "sha256:old");
        let c = ctx(dir.path(), &f);
        let r = prepare(&c, &rel(), "/state").unwrap();
        assert!(release(&c, &r.tx).unwrap());
        f.stop("id-old");
        f.stop(r.next_id.as_deref().unwrap());
        watch(&c, &r.tx).unwrap();
        let rec = c.read().unwrap().unwrap();
        assert_eq!(rec.phase, Phase::RolledBack);
        let me = f.by_name(N).unwrap();
        assert_eq!((me.id.as_str(), me.running, me.restart.as_str()), ("id-old", true, "unless-stopped"));
        assert!(f.by_name("mgr-next").is_none());
        // the new manager can no longer commit
        assert!(commit(&c, &r.tx).is_err());
        // the restored old manager audits once and removes the watchdog
        assert!(matches!(reconcile(&c, None).unwrap(), Outcome::Audit { outcome: "manager-rolled-back", .. }));
        mark_audited(&c, &r.tx).unwrap();
        assert_eq!(names(&f), vec![N.to_string()]);
    }

    #[test]
    fn the_watchdog_rolls_back_after_the_window_and_a_commit_stops_it() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::with_self(N, "sha256:old");
        let mut c = ctx(dir.path(), &f);
        c.settings.window_ms = 0;
        let r = prepare(&c, &rel(), "/state").unwrap();
        std::thread::sleep(Duration::from_millis(5));
        watch(&c, &r.tx).unwrap();
        assert_eq!(c.read().unwrap().unwrap().phase, Phase::RolledBack);
        // a release after a rollback is refused: the old manager keeps serving
        assert!(!release(&c, &r.tx).unwrap());

        let dir = tempfile::tempdir().unwrap();
        let f = Fake::with_self(N, "sha256:old");
        let c = ctx(dir.path(), &f);
        let r = prepare(&c, &rel(), "/state").unwrap();
        assert!(release(&c, &r.tx).unwrap());
        commit(&c, &r.tx).unwrap();
        watch(&c, &r.tx).unwrap();
        assert_eq!(c.read().unwrap().unwrap().phase, Phase::Committed);
    }

    #[test]
    fn a_new_manager_that_died_before_the_release_means_no_handover() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::with_self(N, "sha256:old");
        let c = ctx(dir.path(), &f);
        let r = prepare(&c, &rel(), "/state").unwrap();
        f.stop(r.next_id.as_deref().unwrap());
        assert!(!release(&c, &r.tx).unwrap());
        assert_eq!(names(&f), vec![N.to_string()]);
        assert_eq!(f.by_name(N).unwrap().restart, "unless-stopped");
    }

    #[test]
    fn a_restored_old_manager_finishes_an_interrupted_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::with_self(N, "sha256:old");
        let c = ctx(dir.path(), &f);
        let r = prepare(&c, &rel(), "/state").unwrap();
        assert!(release(&c, &r.tx).unwrap());
        // the watchdog wrote rolling-back and removed next, then died
        let mut rec = c.read().unwrap().unwrap();
        rec.phase = Phase::RollingBack;
        c.write(&rec).unwrap();
        f.remove(r.next_id.as_deref().unwrap()).unwrap();
        // a manual start of -prev (or a restarted watchdog) settles it
        watch(&c, &r.tx).unwrap();
        assert_eq!(f.by_name(N).unwrap().id, "id-old");
        assert_eq!(c.read().unwrap().unwrap().phase, Phase::RolledBack);
    }

    #[test]
    fn only_manager_containers_are_ever_removed() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::with_self(N, "sha256:old");
        f.c.lock().unwrap().insert("foreign".into(), CView { id: "foreign".into(), name: "postgres".into(), image: "x".into(), running: true, status: "running".into(), restart: "no".into(), cmd: vec![] });
        let c = ctx(dir.path(), &f);
        assert!(c.remove_own(Some("foreign")).is_err());
        assert!(f.by_name("postgres").is_some());
        assert!(is_own_name("mgr", "mgr-watchdog") && !is_own_name("mgr", "mgr-other"));
    }
}
