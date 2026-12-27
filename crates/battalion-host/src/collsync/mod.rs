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

#[cfg(test)]
pub mod canary;
mod engine;
mod file;
mod file_std;
mod keep;
// AUDIT-FIX-1 (CODE-AUDIT-1 finding 8): the in-memory test doubles are compiled into test builds only, never a release.
#[cfg(test)]
mod memory;
mod migrate;
mod rev;
mod types;
pub mod module;
pub mod serve;
pub mod synclog;
#[cfg(test)]
mod tests;

pub use engine::{deleted, resolve, restore, step, sync, Phase, Pick, Report, Round, Side};
pub use file::{Disk, FileReplica as DiskReplica, Got, JournalLine, Root};
pub use file_std::StdDisk;
/// The replica on this machine's files (the generic one runs on any [`Disk`], e.g. the wasm module's `syncfs.*`).
pub type FileReplica = DiskReplica<StdDisk>;
#[cfg(test)]
pub use memory::{MemRemote, MemReplica};
pub use migrate::{done as migration_done, migrate_app, notice as migration_notice, Done as MigrationDone, Outcome as MigrationOutcome, Run as MigrationRun, MIGRATIONS, MIGRATION_PEER};
pub use rev::{canonical_json, check_doc, content_hash, generation, make_rev, now_ms, safe_id, safe_slug, versioned_values};

pub use types::*;

/// `sync` in os.json (read by the host and passed to a module, so a swap never resets it).
impl Settings {
    pub fn load(paths: &crate::paths::Paths) -> Settings {
        battalion_app_api::settings::section_for(&paths.os_json(), Some(&paths.user_json()), "sync")
    }
}
