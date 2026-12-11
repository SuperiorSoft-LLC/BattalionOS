// SPDX-License-Identifier: MPL-2.0
//! MOD-SYNC-2: the host's [`Disk`] for a [`FileReplica`]: plain files, atomic writes through `store::write_atomic`. (The wasm
//! module's disk is `syncfs.*`; both run the same `file.rs`.)

use super::file::{Disk, FileReplica, Got, Root};
use super::{Result, Settings, SyncError};
use crate::store;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The two folders of a replica on this machine.
#[derive(Debug, Clone)]
pub struct StdDisk {
    records: PathBuf,
    sync: PathBuf,
}

impl StdDisk {
    fn path(&self, root: Root, rel: &str) -> PathBuf {
        let base = match root {
            Root::Records => &self.records,
            Root::Sync => &self.sync,
        };
        if rel.is_empty() {
            base.clone()
        } else {
            base.join(rel)
        }
    }
}

impl Disk for StdDisk {
    fn read(&self, root: Root, rel: &str, cap: u64) -> std::io::Result<Got> {
        let path = self.path(root, rel);
        match std::fs::metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Got::Missing),
            Err(e) => return Err(e),
            Ok(m) if m.len() > cap => return Ok(Got::TooLarge(m.len())),
            Ok(_) => {}
        }
        match std::fs::read(&path) {
            Ok(b) => Ok(Got::Bytes(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Got::Missing),
            Err(e) => Err(std::io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        }
    }

    fn write(&self, root: Root, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
        store::write_atomic(&self.path(root, rel), bytes)
    }

    fn append_line(&self, root: Root, rel: &str, line: &[u8]) -> std::io::Result<()> {
        let path = self.path(root, rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = std::fs::OpenOptions::new().create(true).read(true).append(true).open(&path)?;
        let len = f.metadata()?.len();
        let mut out = Vec::with_capacity(line.len() + 1);
        if len > 0 {
            // A line torn by a crash is closed first, so this one starts on its own line.
            let mut last = [0u8; 1];
            f.seek(SeekFrom::Start(len - 1))?;
            f.read_exact(&mut last)?;
            if last[0] != b'\n' {
                out.push(b'\n');
            }
        }
        out.extend_from_slice(line);
        f.write_all(&out)?;
        f.sync_all()
    }

    fn remove(&self, root: Root, rel: &str) -> std::io::Result<()> {
        match std::fs::remove_file(self.path(root, rel)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn list(&self, root: Root, rel: &str) -> std::io::Result<Vec<(String, bool)>> {
        let mut out = Vec::new();
        match std::fs::read_dir(self.path(root, rel)) {
            Ok(rd) => {
                for e in rd.flatten() {
                    out.push((e.file_name().to_string_lossy().to_string(), e.file_type().map(|t| t.is_file()).unwrap_or(false)));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(out)
    }

    fn exists(&self, root: Root, rel: &str) -> std::io::Result<bool> {
        Ok(self.path(root, rel).exists())
    }
}

impl FileReplica<StdDisk> {
    /// The replica of collection `slug`: records under `<files_root>/Collections/<slug>/records`, bookkeeping under
    /// `<home>/sync`. `journal` on for the device that serves the collection (the PC).
    pub fn for_collection(paths: &crate::paths::Paths, files_root: &Path, slug: &str, settings: Settings, journal: bool) -> Result<FileReplica<StdDisk>> {
        let sync = paths.root().join("sync");
        if sync.starts_with(files_root) {
            return Err(SyncError::Bad("the sync bookkeeping may not live under the Files root".into()));
        }
        FileReplica::open(&files_root.join("Collections").join(slug).join("records"), &sync, slug, settings, journal)
    }

    /// Open (or start) the replica: `records` is the records folder, `sync` the `<home>/sync` folder.
    pub fn open(records: &Path, sync: &Path, slug: &str, settings: Settings, journal: bool) -> Result<FileReplica<StdDisk>> {
        if sync.starts_with(records) {
            return Err(SyncError::Bad("the sync bookkeeping may not live in the records folder".into()));
        }
        FileReplica::with_disk(StdDisk { records: records.to_path_buf(), sync: sync.to_path_buf() }, slug, settings, journal)
    }
}
