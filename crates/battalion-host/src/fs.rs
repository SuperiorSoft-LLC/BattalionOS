// SPDX-License-Identifier: MPL-2.0
//! FS-API-1/2: the OS file API. The rules and the calls live in the `battalion-fs` crate (FS-REMOTE-1), so a file service can
//! use them without the whole host; this module re-exports it unchanged and ties it to the host's [`Paths`].

pub use battalion_fs::*;

use crate::paths::Paths;
use std::path::{Path, PathBuf};

/// UR-4: the Files root of the user `paths` is scoped to. The owner (and an unscoped home): `fs.root`, else the default
/// (`~/BattalionOS Files`), exactly as before. Any other user: `users/<uid>/Files` inside the home (owner question 3), made
/// when missing; the `fs` limits still come from the settings.
pub fn open_for(paths: &Paths) -> Result<Fs, FsError> {
    let uid = paths.user();
    if uid.is_owner() {
        return Fs::open(paths);
    }
    let dir = crate::paths::UserPaths::new(paths.system(), uid).files_dir();
    // FS-PRIVATE-1: `fs.private` names folders of the OS root, which is the owner's; this person's own Files has none.
    let settings = Settings { private: Vec::new(), private_error: None, ..Settings::load(paths) };
    Fs::with_root(&dir, None, settings)
}

impl OsPaths for Paths {
    fn os_json(&self) -> PathBuf {
        Paths::os_json(self)
    }
    fn os_home(&self) -> &Path {
        self.root()
    }
    fn user_json(&self) -> Option<PathBuf> {
        Some(Paths::user_json(self))
    }
}
