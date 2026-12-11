// SPDX-License-Identifier: MPL-2.0
//! UR-2: the one-time move of the owner's data under `users/owner/` (`docs/user-roles.md` 2.4). Zero loss, reversible, backup
//! first, resumable after a crash at any step.
//!
//! 1. **Check.** Already migrated: nothing to do. Free space on the home's volume < size of the user rows x 1.2: refuse; the
//!    home stays in legacy mode (every row read at its old place) and the caller raises a notice.
//! 2. **Backup.** Copy every user row ([`USER_ROWS`]) to `backup/user-migration-<ts>/files/`, then verify each copy and write
//!    `manifest.json` (path, size, SHA-256 of each file). A failed backup stops the migration (legacy mode).
//! 3. **Move.** One same-volume rename per row into `users/owner/`, each journaled (`journal.jsonl`, op `user-migrate`) before it
//!    runs. A crash anywhere resumes from the journal at the next start (a row's state is read back from disk: moved or not).
//! 4. **Settings.** The user sections of `os.json` are copied to `users/owner/user.json`; `os.json` is left as it is.
//! 5. **Files root.** Not moved (it is the person's folder, outside the home); `user.json` records it as the owner's root.
//! 6. **Registry.** Every moved file is verified against the manifest, then `etc/users.json` is written: the commit point. From
//!    then on [`SystemPaths::user_root`] is `users/owner`.
//! 7. **Revert.** `bos-app users migrate --revert` renames every row back, removes `user.json` and `etc/users.json`, and marks the
//!    home "reverted" (`etc/users-migration.json`) so the next start does not migrate it again. The backup is never deleted by
//!    the OS.
//!
//! An error (not a crash) after the backup rolls the moved rows back and leaves legacy mode. Everything runs under `os.lock`.

use crate::journal::{Journal, Pending};
use crate::lock::{Lock, LockError};
use crate::paths::{SystemPaths, UserPaths, USER_ROWS};
use crate::{store, userreg};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// The journal ops of a migration and of a revert (the Armory's recovery leaves both to this module).
pub const OP_MIGRATE: &str = "user-migrate";
pub const OP_REVERT: &str = "user-migrate-revert";
/// The journal's `app` field for both ops (the journal is per action; this one is not an app's).
const JOURNAL_SUBJECT: &str = "users";
/// The manifest and the copied files inside one backup folder.
pub const MANIFEST: &str = "manifest.json";
const FILES: &str = "files";
/// The file under `etc/` that records the migration's state (`migrated` / `reverted`) and its backup.
pub const STATE_FILE: &str = "users-migration.json";
/// The free space the backup needs, as a multiple of the rows' size (2.4 step 1: x 1.2), in tenths.
const SPACE_FACTOR_TENTHS: u64 = 12;
/// The `os.json` sections that belong to the person (2.4 step 4), copied into `user.json`.
pub const USER_SECTIONS: &[&str] = &["windows", "fs", "keystore", "sync", "schedule"];
/// How long a start waits for `os.lock` (a stopping OS of an update hand-over may still hold it).
const LOCK_WAIT_MS: u64 = 5_000;
const BUF: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Relative to the home, `/`-separated (`data/my-app/x.json`).
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub version: u32,
    pub created: u64,
    /// The rows that existed when the backup was taken.
    pub rows: Vec<String>,
    pub files: Vec<FileEntry>,
}

/// `etc/users-migration.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MigrationState {
    /// `migrated` or `reverted`.
    pub state: String,
    /// The backup folder, relative to the home (`backup/user-migration-<ts>`).
    pub backup: String,
    pub at: u64,
}
pub const STATE_MIGRATED: &str = "migrated";
pub const STATE_REVERTED: &str = "reverted";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// `etc/users.json` exists and nothing was in flight.
    AlreadyDone,
    /// The owner reverted earlier: the home stays in legacy mode until `bos-app users migrate` is run.
    RevertedEarlier,
    Migrated { backup: PathBuf, files: usize, bytes: u64 },
    /// Nothing moved (no space, a backup that failed): legacy mode.
    Refused { reason: String },
    /// Something failed after the backup; the moved rows were put back (legacy mode), unless `rolled_back` is false, in which
    /// case the journal keeps the action and the next start resumes it.
    Failed { reason: String, rolled_back: bool },
    Reverted { backup: PathBuf, rows: usize, changed_since_backup: usize },
    NotMigrated,
    /// Another holder has `os.lock` (a running BattalionOS on this home).
    Busy,
}

impl Outcome {
    /// The notice for the person, when there is one (a refusal or a failure: the data stays where it was).
    pub fn notice(&self) -> Option<String> {
        match self {
            Outcome::Refused { reason } => Some(format!("Your data was not moved to the per-user layout and stays where it was: {reason}")),
            Outcome::Failed { reason, rolled_back: true } => Some(format!("Moving your data to the per-user layout failed and was undone; it stays where it was: {reason}")),
            Outcome::Failed { reason, rolled_back: false } => Some(format!("Moving your data to the per-user layout stopped half way; it will be finished at the next start: {reason}")),
            _ => None,
        }
    }
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Outcome::AlreadyDone => json!({"state": "already-done"}),
            Outcome::RevertedEarlier => json!({"state": "reverted-earlier"}),
            Outcome::Migrated { backup, files, bytes } => json!({"state": "migrated", "backup": backup, "files": files, "bytes": bytes}),
            Outcome::Refused { reason } => json!({"state": "refused", "reason": reason}),
            Outcome::Failed { reason, rolled_back } => json!({"state": "failed", "reason": reason, "rolledBack": rolled_back}),
            Outcome::Reverted { backup, rows, changed_since_backup } => json!({"state": "reverted", "backup": backup, "rows": rows, "changedSinceBackup": changed_since_backup}),
            Outcome::NotMigrated => json!({"state": "not-migrated"}),
            Outcome::Busy => json!({"state": "busy", "reason": "BattalionOS is running on this home; close it first"}),
        }
    }
}

/// Test seams: the free-space probe and a crash point (the process "dies" right after that journal step, with no clean-up).
pub struct Opts {
    pub free_space: fn(&Path) -> Option<u64>,
    pub crash_at: Option<String>,
}
impl Default for Opts {
    fn default() -> Self {
        Opts { free_space: free_space, crash_at: None }
    }
}

/// Why a run stopped: an error, or (tests) a simulated power cut.
#[derive(Debug)]
enum Stop {
    Crash,
    Err(String),
}
impl From<io::Error> for Stop {
    fn from(e: io::Error) -> Self {
        Stop::Err(e.to_string())
    }
}
type R<T> = Result<T, Stop>;

struct Run<'a> {
    paths: &'a SystemPaths,
    j: Journal,
    tx: u64,
    opts: &'a Opts,
}
impl Run<'_> {
    /// Journal `name`, then die there if asked (`opts.crash_at`, or `BATTALION_KILL_AT` with the `crash-points` feature).
    fn step(&self, name: &str) -> R<()> {
        self.j.step(self.tx, name)?;
        self.point(name)
    }
    fn point(&self, name: &str) -> R<()> {
        if self.opts.crash_at.as_deref() == Some(name) {
            return Err(Stop::Crash);
        }
        #[cfg(feature = "crash-points")]
        if std::env::var("BATTALION_KILL_AT").is_ok_and(|v| v == name) {
            std::process::exit(99);
        }
        Ok(())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn rel_to_path(base: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(base.to_path_buf(), |p, s| p.join(s))
}

pub fn load_state(paths: &SystemPaths) -> io::Result<Option<MigrationState>> {
    store::read_json(&paths.etc().join(STATE_FILE))
}
fn save_state(paths: &SystemPaths, state: &str, backup: &str) -> io::Result<()> {
    store::write_json(&paths.etc().join(STATE_FILE), &MigrationState { state: state.into(), backup: backup.into(), at: now_ms() })
}

/// The migration or revert in flight on this home, if any.
fn in_flight(j: &Journal) -> io::Result<Option<Pending>> {
    Ok(j.pending()?.into_iter().rev().find(|p| p.op == OP_MIGRATE || p.op == OP_REVERT))
}

/// Every regular file under `dir`, relative to `base` (`/`-separated). A link is refused: the backup copies files only, and a
/// link could point out of the home.
fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    let md = match std::fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let rel = || dir.strip_prefix(base).unwrap_or(dir).to_string_lossy().replace('\\', "/");
    if md.file_type().is_symlink() {
        return Err(io::Error::other(format!("{} is a link; the backup copies files only", rel())));
    }
    if md.is_file() {
        // A lock file (any `*.lock`) is held by a running process: on Windows its bytes cannot be read, and
        // it carries no data (the OS recreates it), so the backup leaves it out on every platform.
        if dir.extension().is_some_and(|e| e.eq_ignore_ascii_case("lock")) {
            return Ok(());
        }
        out.push((rel(), dir.to_path_buf()));
        return Ok(());
    }
    let mut kids: Vec<_> = std::fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    kids.sort_by_key(|e| e.file_name());
    for k in kids {
        walk(base, &k.path(), out)?;
    }
    Ok(())
}

pub fn hash_file(p: &Path) -> io::Result<(u64, String)> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; BUF];
    let mut n = 0u64;
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        h.update(&buf[..k]);
        n += k as u64;
    }
    Ok((n, h.finalize().iter().map(|b| format!("{b:02x}")).collect()))
}

/// The user rows' files at their legacy places (path relative to the home, absolute path).
fn legacy_files(paths: &SystemPaths) -> io::Result<Vec<(String, PathBuf)>> {
    let mut out = vec![];
    for row in USER_ROWS {
        walk(paths.root(), &paths.legacy_row(row), &mut out)?;
    }
    Ok(out)
}

fn legacy_size(paths: &SystemPaths) -> io::Result<u64> {
    let mut n = 0;
    for (_, p) in legacy_files(paths)? {
        n += std::fs::metadata(p)?.len();
    }
    Ok(n)
}

/// Step 2: copy, verify the copy, then write the manifest (its presence = a verified backup).
fn backup(paths: &SystemPaths, dir: &Path) -> io::Result<Manifest> {
    let files_dir = dir.join(FILES);
    let mut m = Manifest { version: 1, created: now_ms(), rows: vec![], files: vec![] };
    m.rows = USER_ROWS.iter().filter(|r| paths.legacy_row(r).exists()).map(|r| r.to_string()).collect();
    for (rel, src) in legacy_files(paths)? {
        let (size, sha256) = hash_file(&src)?;
        let dst = rel_to_path(&files_dir, &rel);
        if let Some(d) = dst.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::copy(&src, &dst)?;
        m.files.push(FileEntry { path: rel, size, sha256 });
    }
    for f in &m.files {
        let got = hash_file(&rel_to_path(&files_dir, &f.path))?;
        if got != (f.size, f.sha256.clone()) {
            return Err(io::Error::other(format!("the backup copy of {} does not match the original", f.path)));
        }
    }
    store::write_json(&dir.join(MANIFEST), &m)?;
    Ok(m)
}

fn read_manifest(dir: &Path) -> io::Result<Manifest> {
    store::read_json(&dir.join(MANIFEST))?.ok_or_else(|| io::Error::other(format!("no {MANIFEST} in {}", dir.display())))
}

/// Move one row from `src` to `dst`, idempotent: done when `src` is gone and `dst` is there. An empty leftover `src` folder is
/// removed; two non-empty copies are an error (never merged or overwritten).
fn move_row(src: &Path, dst: &Path) -> io::Result<bool> {
    let (s, d) = (src.symlink_metadata().is_ok(), dst.symlink_metadata().is_ok());
    match (s, d) {
        (false, _) => Ok(false),
        (true, true) => {
            if src.is_dir() && std::fs::read_dir(src)?.next().is_none() {
                std::fs::remove_dir(src)?;
                Ok(false)
            } else {
                Err(io::Error::other(format!("both {} and {} exist; nothing was overwritten", src.display(), dst.display())))
            }
        }
        (true, false) => {
            if let Some(p) = dst.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::rename(src, dst)?;
            Ok(true)
        }
    }
}

/// Step 4/5: `users/owner/user.json` = the user sections of `os.json` + the owner's Files root.
fn write_user_json(paths: &SystemPaths) -> io::Result<()> {
    let os: serde_json::Value = store::read_json(&paths.os_json()).unwrap_or(None).unwrap_or(serde_json::Value::Null);
    let mut sections = serde_json::Map::new();
    for s in USER_SECTIONS {
        if let Some(v) = os.get(*s) {
            sections.insert(s.to_string(), v.clone());
        }
    }
    let root = os.get("fs").and_then(|f| f.get("root")).and_then(|r| r.as_str()).map(PathBuf::from).or_else(battalion_fs::default_root);
    let doc = serde_json::json!({"version": 1, "filesRoot": root, "sections": sections});
    store::write_json(&UserPaths::owner(paths.clone()).user_json(), &doc)
}

/// Step 6 (before the registry): every file of the manifest is at `users/owner/<path>` with its size and hash.
fn verify_moved(paths: &SystemPaths, m: &Manifest) -> io::Result<()> {
    let owner = paths.users_dir().join(crate::paths::OWNER_ID);
    for f in &m.files {
        let got = hash_file(&rel_to_path(&owner, &f.path)).map_err(|e| io::Error::other(format!("{}: {e}", f.path)))?;
        if got != (f.size, f.sha256.clone()) {
            return Err(io::Error::other(format!("{} changed while it was moved", f.path)));
        }
    }
    Ok(())
}

/// Rows from `users/owner/` back to their legacy places. Returns how many moved. A roll-back (`run` is `None`) skips a row whose
/// legacy place is still there: this run never moved it, so the `users/owner` copy is not this run's to move.
fn rows_back(paths: &SystemPaths, run: Option<&Run>) -> R<usize> {
    let mut n = 0;
    for row in USER_ROWS {
        let (src, dst) = (paths.owner_row(row), paths.legacy_row(row));
        match run {
            Some(r) => r.step(&format!("unmove:{row}"))?,
            None if dst.symlink_metadata().is_ok() => continue,
            None => {}
        }
        if move_row(&src, &dst)? {
            n += 1;
        }
    }
    Ok(n)
}

/// Remove `users/owner/user.json` and the folders the migration left empty (never a folder with something in it).
fn clear_owner_folder(paths: &SystemPaths) -> io::Result<()> {
    match std::fs::remove_file(UserPaths::owner(paths.clone()).user_json()) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let owner = paths.users_dir().join(crate::paths::OWNER_ID);
    for d in [owner.join("state"), owner, paths.users_dir()] {
        let _ = std::fs::remove_dir(d); // only succeeds when empty
    }
    Ok(())
}

fn remove_registry(paths: &SystemPaths) -> io::Result<()> {
    match std::fs::remove_file(paths.users_json()) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Steps 1-6. The caller holds `os.lock`.
pub fn migrate(paths: &SystemPaths, opts: &Opts) -> Outcome {
    match migrate_inner(paths, opts) {
        Ok(o) => o,
        Err(e) => Outcome::Failed { reason: e.to_string(), rolled_back: false },
    }
}

fn migrate_inner(paths: &SystemPaths, opts: &Opts) -> io::Result<Outcome> {
    let mut j = Journal::open(paths.journal())?;
    let (tx, backup_rel, backup_done) = match in_flight(&j)? {
        Some(p) if p.op == OP_REVERT => return Ok(revert_resume(paths, j, p, opts)),
        Some(p) => {
            let done = p.steps.iter().any(|s| s == "backup-verified");
            (p.tx, p.detail, done)
        }
        None => {
            if paths.users_migrated() {
                return Ok(Outcome::AlreadyDone);
            }
            // Step 1: space for the backup on the home's own volume (never another drive).
            let need = legacy_size(paths).map_err(|e| io::Error::other(format!("the data could not be read: {e}")))?;
            let need = need.saturating_mul(SPACE_FACTOR_TENTHS) / 10;
            if let Some(free) = (opts.free_space)(paths.root()) {
                if free < need {
                    return Ok(Outcome::Refused { reason: format!("not enough free space for the backup ({need} bytes needed, {free} free)") });
                }
            }
            let rel = format!("backup/user-migration-{}", now_ms());
            let tx = j.begin(JOURNAL_SUBJECT, OP_MIGRATE, &rel)?;
            (tx, rel, false)
        }
    };
    let backup_dir = rel_to_path(paths.root(), &backup_rel);
    let run = Run { paths, j, tx, opts };
    // Step 2. Before it is verified nothing has moved, so any stop here is a refusal (legacy mode).
    let manifest = if backup_done {
        read_manifest(&backup_dir)
    } else {
        match run.step("backup").and_then(|_| backup(paths, &backup_dir).map_err(Stop::from)).and_then(|m| run.step("backup-verified").map(|_| m)) {
            Ok(m) => Ok(m),
            Err(Stop::Crash) => return Ok(crashed()),
            Err(Stop::Err(e)) => {
                run.j.abort(tx, &format!("backup failed: {e}"))?;
                return Ok(Outcome::Refused { reason: format!("the backup failed: {e}") });
            }
        }
    };
    let manifest = match manifest {
        Ok(m) => m,
        Err(e) => {
            // The backup was verified but its manifest is gone: nothing can be checked, so put back what moved.
            return Ok(roll_back(&run, &format!("the backup manifest could not be read: {e}")));
        }
    };
    match finish_migrate(&run, &manifest, &backup_rel) {
        Ok(()) => Ok(Outcome::Migrated { backup: backup_dir, files: manifest.files.len(), bytes: manifest.files.iter().map(|f| f.size).sum() }),
        Err(Stop::Crash) => Ok(crashed()),
        Err(Stop::Err(e)) => Ok(roll_back(&run, &e)),
    }
}

/// What a simulated power cut returns: the journal keeps the action, the next start resumes it.
fn crashed() -> Outcome {
    Outcome::Failed { reason: "stopped at a crash point".into(), rolled_back: false }
}

fn finish_migrate(run: &Run, manifest: &Manifest, backup_rel: &str) -> R<()> {
    let paths = run.paths;
    // Step 3.
    for row in USER_ROWS {
        run.step(&format!("move:{row}"))?;
        move_row(&paths.legacy_row(row), &paths.owner_row(row))?;
    }
    // Steps 4, 5.
    run.step("settings")?;
    write_user_json(paths)?;
    // Step 6: verify, then the commit point.
    run.step("verify")?;
    verify_moved(paths, manifest).map_err(|e| Stop::Err(e.to_string()))?;
    run.step("registry")?;
    save_state(paths, STATE_MIGRATED, backup_rel)?;
    if !paths.users_migrated() {
        let mut users = userreg::Users::default();
        users.users[0].created = now_ms();
        userreg::save_users(paths, &users)?;
    }
    run.point("registry-written")?;
    run.j.commit(run.tx)?;
    Ok(())
}

/// An error after the backup: put every row back, drop `user.json`, abort the action. If that fails too, the action stays in
/// the journal so the next start tries again.
fn roll_back(run: &Run, reason: &str) -> Outcome {
    let paths = run.paths;
    let undo = rows_back(paths, None).map_err(|e| match e {
        Stop::Err(e) => e,
        Stop::Crash => String::new(),
    });
    let undo = undo.and_then(|_| clear_owner_folder(paths).map_err(|e| e.to_string())).and_then(|_| remove_registry(paths).map_err(|e| e.to_string()));
    match undo {
        Ok(()) => {
            let _ = run.j.abort(run.tx, reason);
            Outcome::Failed { reason: reason.to_string(), rolled_back: true }
        }
        Err(e) => Outcome::Failed { reason: format!("{reason}; putting the data back also failed: {e}"), rolled_back: false },
    }
}

/// Step 7. The caller holds `os.lock`. A migration still in flight is rolled back instead.
pub fn revert(paths: &SystemPaths, opts: &Opts) -> Outcome {
    let res = (|| -> io::Result<Outcome> {
        let mut j = Journal::open(paths.journal())?;
        if let Some(p) = in_flight(&j)? {
            if p.op == OP_REVERT {
                return Ok(revert_resume(paths, j, p, opts));
            }
            // A migration that never committed: put back what moved and close it.
            let run = Run { paths, j, tx: p.tx, opts };
            return Ok(match roll_back(&run, "reverted before it finished") {
                Outcome::Failed { rolled_back: true, .. } => {
                    save_state(paths, STATE_REVERTED, &p.detail)?;
                    Outcome::Reverted { backup: rel_to_path(paths.root(), &p.detail), rows: 0, changed_since_backup: 0 }
                }
                other => other,
            });
        }
        if !paths.users_migrated() {
            return Ok(Outcome::NotMigrated);
        }
        let backup = load_state(paths)?.map(|s| s.backup).unwrap_or_default();
        let tx = j.begin(JOURNAL_SUBJECT, OP_REVERT, &backup)?;
        Ok(revert_run(Run { paths, j, tx, opts }, &backup))
    })();
    res.unwrap_or_else(|e| Outcome::Failed { reason: e.to_string(), rolled_back: false })
}

fn revert_resume(paths: &SystemPaths, j: Journal, p: Pending, opts: &Opts) -> Outcome {
    revert_run(Run { paths, j, tx: p.tx, opts }, &p.detail)
}

fn revert_run(run: Run, backup_rel: &str) -> Outcome {
    let paths = run.paths;
    let res = (|| -> R<usize> {
        let n = rows_back(paths, Some(&run))?;
        run.step("unsettings")?;
        clear_owner_folder(paths)?;
        run.step("unregistry")?;
        save_state(paths, STATE_REVERTED, backup_rel)?;
        remove_registry(paths)?;
        run.j.commit(run.tx)?;
        Ok(n)
    })();
    let backup = rel_to_path(paths.root(), backup_rel);
    match res {
        Ok(rows) => {
            // Information only: files changed since the backup (the person used the OS after migrating) are kept as they are.
            let changed = if backup_rel.is_empty() { 0 } else { read_manifest(&backup).map(|m| changed_since(paths, &m)).unwrap_or(0) };
            Outcome::Reverted { backup, rows, changed_since_backup: changed }
        }
        Err(Stop::Crash) => crashed(),
        Err(Stop::Err(e)) => Outcome::Failed { reason: format!("the revert stopped (it resumes at the next start): {e}"), rolled_back: false },
    }
}

/// Files of the user rows that differ from the manifest (changed, missing or new).
fn changed_since(paths: &SystemPaths, m: &Manifest) -> usize {
    let Ok(now) = legacy_files(paths) else { return 0 };
    let mut known: std::collections::BTreeMap<&str, &FileEntry> = m.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut n = 0;
    for (rel, p) in &now {
        match known.remove(rel.as_str()) {
            Some(f) if hash_file(p).ok() == Some((f.size, f.sha256.clone())) => {}
            _ => n += 1,
        }
    }
    n + known.len()
}

/// Take `os.lock` for this process's lifetime (the running OS holds it, so `bos-app users migrate` refuses while it runs).
static HELD: std::sync::Mutex<Option<Lock>> = std::sync::Mutex::new(None);

/// The OS's start (desktop and phone), before any app starts and before the Armory's recovery: finish a migration or revert
/// in flight, else migrate once (unless the owner reverted). Returns the notice to show, if any.
pub fn at_start(paths: &SystemPaths) -> Option<String> {
    let lock = match Lock::acquire_within(&paths.os_lock(), std::time::Duration::from_millis(LOCK_WAIT_MS)) {
        Ok(l) => l,
        Err(e) => {
            crate::oslog::line(format!("users: migration skipped this start, os.lock: {e}"));
            return None;
        }
    };
    let out = start_with(paths, &Opts::default());
    *HELD.lock().unwrap_or_else(|p| p.into_inner()) = Some(lock);
    crate::oslog::line(format!("users: {}", out.to_json()));
    out.notice()
}

/// [`at_start`] without the lock (tests).
pub fn start_with(paths: &SystemPaths, opts: &Opts) -> Outcome {
    let flight = Journal::open(paths.journal()).and_then(|j| in_flight(&j));
    match flight {
        Ok(Some(_)) => return migrate(paths, opts), // resumes a migration, or finishes a revert
        Ok(None) => {}
        Err(e) => return Outcome::Failed { reason: e.to_string(), rolled_back: false },
    }
    if paths.users_migrated() {
        return Outcome::AlreadyDone;
    }
    if matches!(load_state(paths), Ok(Some(s)) if s.state == STATE_REVERTED) {
        return Outcome::RevertedEarlier;
    }
    migrate(paths, opts)
}

/// `bos-app users migrate [--revert]`: the same steps under `os.lock`, refused while the OS runs on this home.
pub fn cli(paths: &SystemPaths, revert_it: bool) -> Outcome {
    let _lock = match Lock::try_acquire(&paths.os_lock()) {
        Ok(l) => l,
        Err(LockError::Busy) => return Outcome::Busy,
        Err(LockError::Io(e)) => return Outcome::Failed { reason: e.to_string(), rolled_back: false },
    };
    if revert_it {
        revert(paths, &Opts::default())
    } else {
        migrate(paths, &Opts::default())
    }
}

/// Free bytes for this process on the volume of `dir`; `None` when it cannot be told (then the backup's own write errors stop
/// the migration).
pub fn free_space(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: a NUL-terminated wide string and three valid out pointers.
        let ok = unsafe { crate::win32::GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
        if ok != 0 { Some(avail) } else { None }
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}

#[cfg(test)]
mod tests;
