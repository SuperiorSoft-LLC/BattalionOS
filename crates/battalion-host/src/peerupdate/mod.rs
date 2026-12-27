// SPDX-License-Identifier: MPL-2.0
//! PEER-UPDATE-1 (docs/pairing.md section 14): update BattalionOS on a paired computer from this one, and install or update an app
//! there, started by the owner of this one.
//!
//! - **near** ([`near`]): the computer the person sits at. It finds the newest version its OWN update sources have for the other
//!   computer's platform, downloads and checks it, sends it over the pairing link in pieces and reports the progress.
//! - **far** ([`far`]): the computer being updated. It serves four calls of its `update` capability (its own grant: turned off there,
//!   every call answers `permission`). It takes a signed package and nothing else: no path, command or file name crosses the link,
//!   the package must verify with a key the far computer already trusts, be for its platform and be newer than what runs there.
//! - **applying the OS** is not done by the running server: on an `install.sh` server the program belongs to root and the server does
//!   not. The far side leaves the checked package and a request in its staging folder; the host's apply step
//!   (`bos-server update-apply`, battalion-server `osapply.rs`) checks it again, backs the data up, switches, health-checks and
//!   puts program and data back when the new version is not healthy. Its result is read from [`ApplySeam::state_file`].

pub mod far;
pub mod near;

use crate::armory::osupdate::OsFeed;
use crate::armory::sent::SentSigs;
use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The capability: let the paired computer update this one.
pub const UPDATE: &str = "update";
pub const PREFIX: &str = "os_peerupdate_";
/// `{apps?: [id]}` -> what runs here, whether it can be updated this way, and the last update's outcome.
pub const STATE: &str = "os_peerupdate_state";
/// [`Begin`] -> `{id, have}`: the bytes already here (an interrupted transfer goes on from there).
pub const BEGIN: &str = "os_peerupdate_begin";
/// `{id, offset, data}` (base64) -> `{have}`.
pub const CHUNK: &str = "os_peerupdate_chunk";
/// `{id}` -> checks the package and starts applying it.
pub const APPLY: &str = "os_peerupdate_apply";

/// Both sides' memory, one per host.
#[derive(Default)]
pub struct Table {
    pub far: far::Table,
    pub near: near::Table,
}

/// What a package is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum What {
    Os,
    App { app: String },
}

impl What {
    pub fn app(&self) -> Option<&str> {
        match self {
            What::Os => None,
            What::App { app } => Some(app),
        }
    }
}

/// The arguments of [`BEGIN`]. The transfer's id is the package's sha256, so the same package always goes on where it stopped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Begin {
    pub what: What,
    pub version: String,
    pub platform: String,
    pub size: u64,
    pub sha256: String,
    pub sigs: SentSigs,
}

/// What an update did, as the far side tells it (written by the apply step for the OS, kept in memory for an app).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Run {
    /// The package's sha256 (the transfer's id).
    pub id: String,
    pub version: String,
    /// The version that ran before.
    pub from: String,
    pub phase: Phase,
    /// One plain sentence.
    pub text: String,
    /// The new version did not work and the old one runs again.
    pub rolled_back: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Asked for, not picked up yet.
    #[default]
    Waiting,
    Checking,
    BackingUp,
    Starting,
    Restoring,
    Done,
    Failed,
}

impl Phase {
    pub fn ended(self) -> bool {
        matches!(self, Phase::Done | Phase::Failed)
    }
}

/// What a host knows about its own OS package (`ShellHooks::os_packages`).
#[derive(Debug, Clone)]
pub struct OsPackages {
    /// The version that runs.
    pub version: String,
    /// The OS feed and key this build reads, for its own platform.
    pub feed: OsFeed,
    pub prerelease_list: Option<String>,
    /// How an update is applied here; `None`: this host does not take one from a paired computer.
    pub apply: Option<ApplySeam>,
    /// Why not, when `apply` is `None`: `installer` (run the server installer once), `image` (a container image), `self` (it has
    /// its own updater).
    pub how: &'static str,
}

/// Where the running server and the apply step meet.
#[derive(Debug, Clone)]
pub struct ApplySeam {
    /// The apply step's [`Run`], readable by the server, written only by the step.
    pub state_file: PathBuf,
}

/// `<home>/staging/peer-update`: the package being received and the request to apply it.
pub fn dir(paths: &Paths) -> PathBuf {
    paths.staging().join("peer-update")
}
pub const PACKAGE_FILE: &str = "package";
pub const INCOMING_FILE: &str = "incoming.json";
/// Its presence starts the apply step.
pub const REQUEST_FILE: &str = "request.json";

/// The sha256 (hex) of a file, streamed.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(crate::armory::hex(&h.finalize()))
}

/// A version that is a plain file name and parses (`0.2.23`, `0.2.23-dev.4`).
pub fn valid_version(v: &str) -> bool {
    v.len() <= 64 && !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)) && battalion_app_api::Version::parse(v).is_some()
}

/// Is `new` newer than `current` (the OS's one version order)?
pub fn newer(new: &str, current: &str) -> bool {
    crate::armory::net::os_newer(new, current).unwrap_or(false)
}
