// SPDX-License-Identifier: MPL-2.0
//! The host's collection sync engine, the SAME source files (included by path), built for wasm32: the types, the stepped round,
//! revisions, the trimming rule, the file replica over a `Disk`, and (for the canary only) the in-memory doubles. Nothing here
//! is a copy, so the module and the compiled-in engine cannot drift apart.
#![allow(dead_code, unused_imports)]

#[path = "../../../../crates/battalion-host/src/collsync/types.rs"]
mod types;
#[path = "../../../../crates/battalion-host/src/collsync/engine.rs"]
mod engine;
#[path = "../../../../crates/battalion-host/src/collsync/rev.rs"]
mod rev;
#[path = "../../../../crates/battalion-host/src/collsync/keep.rs"]
mod keep;
#[path = "../../../../crates/battalion-host/src/collsync/file.rs"]
mod file;
#[path = "../../../../crates/battalion-host/src/collsync/memory.rs"]
mod memory;
#[path = "../../../../crates/battalion-host/src/collsync/canary.rs"]
mod canary;

pub use canary::dry_round;
pub use engine::{step, sync, Phase, Report, Round};
pub use file::{Disk, FileReplica, Got, Root};
pub use memory::{MemRemote, MemReplica};
pub use rev::{check_doc, content_hash, generation, make_rev, now_ms, safe_id, safe_slug, set_now_ms};
pub use types::*;
