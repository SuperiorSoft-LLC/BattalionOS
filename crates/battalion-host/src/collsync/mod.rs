// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-3: the collection sync engine (docs/collection-sync/DESIGN.md, sections 3.1-3.6). A pure library: no network,
//! no UI, no app named. It keeps a **replica** of a collection (`Collections/<slug>/records/<id>.json`, the crud layout)
//! versioned with revisions, and moves changes between this device's replica and a remote one, the BLOG-SYNC-1 way:
//! revisions `<gen>-<hash16>`, a per-record decision table, tombstones for deletes, bases kept per link, and conflicts
//! that keep both sides and wait for a pick.
//!
//! - [`Replica`]: this device (the record files + the OS bookkeeping). `MemReplica` for tests (test builds only), [`FileReplica`] on disk.
//! - [`Remote`]: the other device. `MemRemote` for tests (test builds only); the HTTP one is `armory::pcsync::HttpRemote` (COLL-SYNC-5), the PC
//!   routes COLL-SYNC-4.
//! - [`sync`]: one round of the decision table. [`resolve`] a conflict, [`restore`] a deleted record.
//!
//! The bookkeeping lives under `<home>/sync/` (never under the Files root):
//! `collections/<slug>/{heads.json, journal.jsonl, revs/<id>/<rev>.json}` and `peers/<peer>/<slug>.json`.

mod engine;
mod file;
mod keep;
// AUDIT-FIX-1 (CODE-AUDIT-1 finding 8): the in-memory test doubles are compiled into test builds only, never a release.
#[cfg(test)]
mod memory;
mod migrate;
mod rev;
pub mod module;
pub mod serve;
pub mod synclog;
#[cfg(test)]
mod tests;

pub use engine::{deleted, resolve, restore, sync, Pick, Report, Side};
pub use file::{FileReplica, JournalLine};
#[cfg(test)]
pub use memory::{MemRemote, MemReplica};
pub use migrate::{done as migration_done, migrate_app, notice as migration_notice, Done as MigrationDone, Outcome as MigrationOutcome, Run as MigrationRun, MIGRATIONS, MIGRATION_PEER};
pub use rev::{canonical_json, check_doc, content_hash, generation, make_rev, now_ms, safe_id, safe_slug, versioned_values};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The sync limits (`sync` in os.json, design section 3.5). Every default is the cheap choice.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// The off switch: `false` and no round runs (the share switch of section 5 is a separate, later gate).
    pub enabled: bool,
    /// The largest record a replica keeps or takes, in bytes of its JSON.
    pub max_record_bytes: u64,
    /// The most records one collection holds; a new record past it is refused.
    pub max_records_per_collection: usize,
    /// How many changes one `changes` page asks for.
    pub page_size: u32,
    /// The journal lines kept (PC side); a cursor older than that answers `reset`.
    pub journal_keep: usize,
    /// The debounce of the folder watch that runs a scan (used by the scheduler, COLL-SYNC-5).
    pub scan_debounce_ms: u64,
    /// The versions kept per record, the head included. A protected version (a head, an open conflict side, the last
    /// version before a delete) is never trimmed, even past this. 0 = keep all.
    pub max_revisions: usize,
    /// COLL-SYNC-5 (phone): after a round that could not reach the PC (or the PC failed), the next automatic round waits this
    /// long, doubling per failure up to `retry_max_ms`. "Sync now" does not wait.
    pub retry_base_ms: u64,
    /// COLL-SYNC-5 (phone): the longest wait between automatic rounds after failures.
    pub retry_max_ms: u64,
    /// SYNC-LIVE-1: the lines kept in `logs/sync.log` (the activity list of Settings > Sync).
    pub log_lines: usize,
    /// MOD-SYNC-1: a swap of the `sync.` module happens only at a round boundary. This is the longest the swap waits for a round
    /// in flight to finish, and the longest a new round waits (queued) for that swap; past it the swap fails and the old version
    /// keeps serving, or the queued call answers `busy`. The larger of this and `modules.drainMs` / `modules.swapWaitMs` applies.
    pub swap_wait_ms: u64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            enabled: true,
            max_record_bytes: 256 * 1024,
            max_records_per_collection: 20_000,
            page_size: 200,
            journal_keep: 10_000,
            scan_debounce_ms: 2_000,
            max_revisions: 20,
            retry_base_ms: 30_000,
            retry_max_ms: 15 * 60_000,
            log_lines: 200,
            swap_wait_ms: 120_000,
        }
    }
}

impl Settings {
    pub fn load(paths: &crate::paths::Paths) -> Settings {
        battalion_app_api::settings::section(&paths.os_json(), "sync")
    }
}

/// A refused or failed sync step.
#[derive(Debug)]
pub enum SyncError {
    /// A name, record or argument that breaks a rule (the message says which).
    Bad(String),
    /// The record file changed since the last scan; the step is left for the next round so the edit is not lost.
    Moved(String),
    /// A pick on a record that has no open conflict (first pick wins: the other device already resolved it).
    NotInConflict(String),
    /// A remote that could not be reached or answered nonsense.
    Remote(String),
    Io(std::io::Error),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::Bad(m) => write!(f, "{m}"),
            SyncError::Moved(id) => write!(f, "record {id} changed since the last scan"),
            SyncError::NotInConflict(id) => write!(f, "record {id} has no open conflict"),
            SyncError::Remote(m) => write!(f, "remote: {m}"),
            SyncError::Io(e) => write!(f, "sync bookkeeping could not be read or written: {e}"),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<std::io::Error> for SyncError {
    fn from(e: std::io::Error) -> SyncError {
        SyncError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, SyncError>;

/// One version of one record as the sync moves it. `values` is the whole record file (`null` for a tombstone).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Doc {
    pub id: String,
    pub rev: String,
    #[serde(default)]
    pub parent_rev: Option<String>,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub values: Option<Value>,
}

impl Doc {
    /// A new version of `id` whose parent is `parent` (a tombstone when `values` is `None`), its rev computed.
    pub fn new(id: &str, parent: Option<&str>, values: Option<Value>) -> Doc {
        let deleted = values.is_none();
        let rev = make_rev(parent, deleted, values.as_ref());
        Doc { id: id.to_string(), rev, parent_rev: parent.map(str::to_string), deleted, values }
    }

    /// The content hash of this version (what decides "same edit": the record without `updatedAt`, and `deleted`).
    pub fn hash(&self) -> String {
        content_hash(self.deleted, self.values.as_ref())
    }

    pub fn head(&self, at: u64) -> Head {
        Head { id: self.id.clone(), rev: self.rev.clone(), parent_rev: self.parent_rev.clone(), hash: self.hash(), deleted: self.deleted, at }
    }
}

/// The current version of one record on a replica (`heads.json`: `{id: {rev, parentRev, hash, deleted, at}}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Head {
    #[serde(default, skip_serializing)]
    pub id: String,
    pub rev: String,
    #[serde(default)]
    pub parent_rev: Option<String>,
    pub hash: String,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub at: u64,
}

/// Where a version came from (kept with every version in `revs/`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Found by a scan: an edit in the folder (an app, an agent, the person in Files).
    Local,
    /// Taken from the remote (a pull, a converge, the other side of a conflict).
    Remote,
    /// Made by a conflict pick.
    Merge,
    /// Made by Restore of a deleted record.
    Restore,
}

/// One kept version (`revs/<id>/<rev>.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    #[serde(flatten)]
    pub doc: Doc,
    pub origin: Origin,
    #[serde(default)]
    pub at: u64,
}

/// One open conflict on one link: this device's head rev and the other side's rev (both kept on both devices).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub mine: String,
    pub theirs: String,
    #[serde(default)]
    pub at: u64,
}

/// The state of one link (`peers/<peer>/<slug>.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LinkState {
    /// Per record, the last rev both devices agreed on.
    pub bases: BTreeMap<String, String>,
    /// The remote's change cursor after the last pull.
    pub cursor: Option<String>,
    pub last_sync: Option<u64>,
    /// Records that need a pick.
    pub conflicts: BTreeMap<String, Conflict>,
    /// Picks made here that the remote has not taken yet: id -> the rev of the pick. When the other device's pick
    /// reaches the remote first, it wins and this one stays in `revs/` (first pick wins).
    pub picked: BTreeMap<String, String>,
}

/// One page of the remote's changes: the current version of every record that changed after `cursor`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Changes {
    pub items: Vec<Doc>,
    pub cursor: Option<String>,
    /// More pages follow.
    pub more: bool,
    /// The cursor asked for is older than the kept journal: start again from no cursor.
    pub reset: bool,
}

/// One pushed change: the version and the rev the pusher believes the remote holds (`None` = a create).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Push {
    #[serde(flatten)]
    pub doc: Doc,
    #[serde(default)]
    pub expect: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PushState {
    Accepted,
    /// The remote's head is not `expect`: nothing written; it is a conflict next round.
    Conflict,
    /// The item broke a receive rule (section 3.6); `reason` says which.
    Refused,
}

/// The answer to one pushed item (each item is answered on its own: one bad record never blocks the rest).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushResult {
    pub id: String,
    pub state: PushState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// This device: the record files and the OS bookkeeping (design section 3.3). `version` and `commit` are the two
/// additions to the design's five calls: a pick reads a kept version, and a file replica writes its link state once a
/// round is done.
pub trait Replica {
    /// The heads after folding in local edits (a changed file is a new local rev, a missing file a tombstone rev).
    fn scan(&mut self) -> Result<Vec<Head>>;
    /// The head version of `id` (a tombstone for a deleted record), `None` when the replica never had it.
    fn read(&self, id: &str) -> Result<Option<Doc>>;
    /// Make `doc` the head: an atomic record write, or the file removed for a tombstone. Every version is kept in
    /// `revs/`. [`SyncError::Moved`] when the record file changed since the last scan (nothing is written).
    fn apply(&mut self, doc: Doc, origin: Origin) -> Result<()>;
    /// Keep a version that is not the head (a conflict's other side).
    fn keep(&mut self, doc: Doc) -> Result<()>;
    /// The bases, cursor and conflicts for one peer.
    fn link(&mut self, peer: &str) -> &mut LinkState;
    /// A kept version of `id` (the head included).
    fn version(&self, id: &str, rev: &str) -> Result<Option<Doc>>;
    /// Write the link state changed through [`Replica::link`].
    fn commit(&mut self) -> Result<()> {
        Ok(())
    }
}

/// The other device (over `/v1/collections`, design section 4).
pub trait Remote {
    fn changes(&self, cursor: Option<&str>, limit: u32) -> Result<Changes>;
    fn push(&self, items: &[Push]) -> Result<Vec<PushResult>>;
    /// Hand the remote a conflict side, so both devices keep both versions.
    fn keep(&self, docs: &[Doc]) -> Result<()>;
}
