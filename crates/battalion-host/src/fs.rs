// SPDX-License-Identifier: MPL-2.0
//! FS-API-1/2: the OS file API. The rules and the calls live in the `battalion-fs` crate (FS-REMOTE-1), so a file service can
//! use them without the whole host; this module re-exports it unchanged and ties it to the host's [`Paths`].

pub use battalion_fs::*;

use crate::paths::Paths;
use std::path::{Path, PathBuf};

impl OsPaths for Paths {
    fn os_json(&self) -> PathBuf {
        Paths::os_json(self)
    }
    fn os_home(&self) -> &Path {
        self.root()
    }
}
