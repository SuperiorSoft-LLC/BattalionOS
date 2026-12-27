// SPDX-License-Identifier: MPL-2.0
//! TEST-HYGIENE-1: a test's scratch folder. Shared by the crate's unit tests (`#[cfg(test)] mod test_dir`) and its
//! integration tests (`tests/common` includes this file by path).
//!
//! The folder lives under the environment's temp dir (`TMP`/`TEMP` on Windows, `TMPDIR` elsewhere, read by
//! `std::env::temp_dir`), carries a random suffix (two runs never share one), and is removed when the guard is dropped,
//! also when the test panics. Never build a temp path by hand in a test: about 15,700 `bos-*` folders once filled C:.
#![allow(dead_code)]

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often a drop tries to remove the folder: a worker a test just killed can keep its DLL locked for seconds on Windows
/// (seen: over 2 s for the supervisor's demo app under a full parallel run). 100 tries x 100 ms = up to 10 s, spent only
/// when the first try fails.
const REMOVE_TRIES: u32 = 100;
/// The pause between two tries.
const REMOVE_PAUSE: Duration = Duration::from_millis(100);

/// A temp folder removed on drop. Derefs to `Path`, so `dir.join(..)` and `&dir` (as `&Path`) work as with a `PathBuf`.
pub struct TestDir(PathBuf);

impl TestDir {
    /// A new empty folder named `<prefix>-<random>` in the environment's temp dir.
    pub fn new(prefix: &str) -> TestDir {
        let dir = tempfile::Builder::new().prefix(&format!("{prefix}-")).tempdir().expect("create a test temp dir under TMP/TEMP");
        TestDir(dir.keep())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        for i in 0..REMOVE_TRIES {
            match std::fs::remove_dir_all(&self.0) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(e) if i + 1 == REMOVE_TRIES => eprintln!("TestDir: could not remove {}: {e}", self.0.display()),
                Err(_) => std::thread::sleep(REMOVE_PAUSE),
            }
        }
    }
}

impl Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

/// So a `TestDir` goes straight into `Command::arg` / `Command::env`, as a `PathBuf` does (and, through std's blanket
/// `From<&T: AsRef<OsStr>>`, `&dir` converts into a `PathBuf`).
impl AsRef<std::ffi::OsStr> for TestDir {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.0.as_os_str()
    }
}
