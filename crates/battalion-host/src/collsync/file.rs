// SPDX-License-Identifier: MPL-2.0
//! The file replica (design section 3.1): the records are the crud layout `<files root>/Collections/<slug>/records/<id>.json`;
//! the bookkeeping is OS-private, under `<home>/sync/` and never under the Files root:
//!
//! - `collections/<slug>/heads.json`: `{id: {rev, parentRev, hash, deleted, at}}`
//! - `collections/<slug>/journal.jsonl`: `{seq, id, rev, deleted}`, one line per head change (the PC; off on a phone)
//! - `collections/<slug>/revs/<id>/<rev>.json`: every kept version (history, conflict sides, the version before a delete)
//! - `peers/<peer>/<slug>.json`: the link state (bases, cursor, conflicts)
//!
//! Every file is written atomically ([`Disk::write`]). An apply writes the version first, then the record, then
//! the heads: a crash between the record and the heads is found by the next scan (the file matches a kept child of the
//! head) and finished, with no new rev. A journal line torn by a crash is skipped on read.
//!
//! MOD-SYNC-2: the files are reached through a [`Disk`], so the same replica runs in the host (`file_std::StdDisk`, plain files)
//! and in the `sync.` wasm module (its disk is the host's `syncfs.*`, two roots and nothing else). This file names no host
//! module; the module build includes it by path.

use super::keep::{fold, protected, trim, Fold};
use super::{check_doc, content_hash, now_ms, safe_id, safe_slug, Doc, Head, LinkState, Origin, Replica, Result, Settings, SyncError, Version};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const RECORD_EXT: &str = ".json";

/// The two folders a replica's files live in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Root {
    /// The collection's records folder (`<files root>/Collections/<slug>/records`).
    Records,
    /// The OS bookkeeping (`<home>/sync`).
    Sync,
}

/// What a read found.
#[derive(Debug)]
pub enum Got {
    Missing,
    /// More bytes than the cap the reader gave (the size).
    TooLarge(u64),
    Bytes(Vec<u8>),
}

/// The files of a replica: `rel` is plain `/`-separated segments under `root`.
pub trait Disk {
    /// The file, unless it is larger than `cap` bytes.
    fn read(&self, root: Root, rel: &str, cap: u64) -> std::io::Result<Got>;
    /// Replace the file atomically (its folders are made).
    fn write(&self, root: Root, rel: &str, bytes: &[u8]) -> std::io::Result<()>;
    /// Append one line durably, closing a line torn by a crash first, so this one starts on its own line.
    fn append_line(&self, root: Root, rel: &str, line: &[u8]) -> std::io::Result<()>;
    /// Remove the file; a missing one is not an error.
    fn remove(&self, root: Root, rel: &str) -> std::io::Result<()>;
    /// `(name, is_file)` of each entry of a folder (`""` = the root); a missing folder is empty.
    fn list(&self, root: Root, rel: &str) -> std::io::Result<Vec<(String, bool)>>;
    fn exists(&self, root: Root, rel: &str) -> std::io::Result<bool>;
}

/// One journal line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalLine {
    pub seq: u64,
    pub id: String,
    pub rev: String,
    #[serde(default)]
    pub deleted: bool,
}

/// A replica on disk. Not shared between processes: one host owns a collection's bookkeeping.
#[derive(Debug)]
pub struct FileReplica<D: Disk> {
    disk: D,
    /// `collections/<slug>` under the sync root.
    dir: String,
    slug: String,
    settings: Settings,
    journal: bool,
    seq: u64,
    heads: BTreeMap<String, Head>,
    links: BTreeMap<String, LinkState>,
    /// Peers whose link file could not be named or read: never written over (their conflicts would be lost).
    poisoned: BTreeSet<String>,
    /// The record files a scan skipped, with why (not JSON, too large, its id field is not the file name).
    invalid: Vec<(String, String)>,
}

fn read_json<T: serde::de::DeserializeOwned, D: Disk>(disk: &D, root: Root, rel: &str) -> std::io::Result<Option<T>> {
    match disk.read(root, rel, u64::MAX)? {
        Got::Missing => Ok(None),
        Got::TooLarge(n) => Err(std::io::Error::other(format!("{rel}: {n} bytes"))),
        Got::Bytes(b) => serde_json::from_slice(&b).map(Some).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{rel}: {e}"))),
    }
}

fn write_json<T: Serialize, D: Disk>(disk: &D, root: Root, rel: &str, value: &T) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    disk.write(root, rel, &bytes)
}

impl<D: Disk> FileReplica<D> {
    /// Open (or start) the replica of collection `slug` on `disk`. `journal` on for the device that serves the collection (the PC).
    pub fn with_disk(disk: D, slug: &str, settings: Settings, journal: bool) -> Result<FileReplica<D>> {
        if !safe_slug(slug) {
            return Err(SyncError::Bad(format!("collection slug {slug:?} is not lower-case letters, digits and -")));
        }
        let dir = format!("collections/{slug}");
        let mut heads: BTreeMap<String, Head> = read_json(&disk, Root::Sync, &format!("{dir}/heads.json"))?.unwrap_or_default();
        for (id, h) in heads.iter_mut() {
            h.id = id.clone();
        }
        let mut links = BTreeMap::new();
        for (peer, _) in disk.list(Root::Sync, "peers")? {
            if !safe_id(&peer) {
                continue;
            }
            if let Some(l) = read_json::<LinkState, D>(&disk, Root::Sync, &format!("peers/{peer}/{slug}.json"))? {
                links.insert(peer, l);
            }
        }
        let mut r = FileReplica { disk, dir, slug: slug.to_string(), settings, journal, seq: 0, heads, links, poisoned: BTreeSet::new(), invalid: Vec::new() };
        if journal {
            r.seq = r.read_journal()?.last().map(|l| l.seq).unwrap_or(0);
        }
        Ok(r)
    }

    pub fn heads(&self) -> &BTreeMap<String, Head> {
        &self.heads
    }

    /// The disk this replica works on.
    pub fn disk(&self) -> &D {
        &self.disk
    }

    /// The record files the last scan skipped, with why.
    pub fn invalid(&self) -> &[(String, String)] {
        &self.invalid
    }

    /// The journal's last sequence number (0 when empty or off).
    pub fn seq(&self) -> u64 {
        self.seq
    }

    fn record_rel(&self, id: &str) -> String {
        format!("{id}{RECORD_EXT}")
    }

    fn rev_dir(&self, id: &str) -> String {
        format!("{}/revs/{id}", self.dir)
    }

    fn rev_rel(&self, id: &str, rev: &str) -> String {
        format!("{}/{rev}.json", self.rev_dir(id))
    }

    fn journal_rel(&self) -> String {
        format!("{}/journal.jsonl", self.dir)
    }

    /// The record file of `id`: `Ok(None)` when missing, `Err(why)` when it cannot be taken (unreadable, too large, not JSON).
    fn read_record(&self, id: &str) -> std::result::Result<Option<Value>, String> {
        let bytes = match self.disk.read(Root::Records, &self.record_rel(id), self.settings.max_record_bytes.saturating_mul(4)) {
            Err(e) => return Err(e.to_string()),
            Ok(Got::Missing) => return Ok(None),
            Ok(Got::TooLarge(n)) => return Err(format!("{n} bytes, more than sync.maxRecordBytes")),
            Ok(Got::Bytes(b)) => b,
        };
        serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("not JSON: {e}"))
    }

    /// Every version of `id` kept in `revs/`.
    pub fn versions(&self, id: &str) -> Result<BTreeMap<String, Version>> {
        let mut out = BTreeMap::new();
        let dir = self.rev_dir(id);
        for (name, _) in self.disk.list(Root::Sync, &dir)? {
            let Some(rev) = name.strip_suffix(".json") else { continue };
            if rev.starts_with('.') {
                continue;
            }
            if let Some(v) = read_json::<Version, D>(&self.disk, Root::Sync, &format!("{dir}/{name}"))? {
                out.insert(rev.to_string(), v);
            }
        }
        Ok(out)
    }

    fn store_version(&self, doc: &Doc, origin: Origin) -> Result<()> {
        let rel = self.rev_rel(&doc.id, &doc.rev);
        if self.disk.exists(Root::Sync, &rel)? {
            return Ok(());
        }
        write_json(&self.disk, Root::Sync, &rel, &Version { doc: doc.clone(), origin, at: now_ms() })?;
        Ok(())
    }

    fn write_heads(&self) -> Result<()> {
        write_json(&self.disk, Root::Sync, &format!("{}/heads.json", self.dir), &self.heads)?;
        Ok(())
    }

    fn trim(&self, id: &str) -> Result<()> {
        if self.settings.max_revisions == 0 {
            return Ok(());
        }
        let versions = self.versions(id)?;
        let keep = protected(id, self.heads.get(id), &versions, &mut self.links.values());
        for rev in trim(&versions, &keep, self.settings.max_revisions) {
            self.disk.remove(Root::Sync, &self.rev_rel(id, &rev))?;
        }
        Ok(())
    }

    fn set_head(&mut self, doc: &Doc) -> Result<()> {
        self.heads.insert(doc.id.clone(), doc.head(now_ms()));
        self.write_heads()?;
        if self.journal {
            self.append_journal(doc)?;
        }
        Ok(())
    }

    fn append_journal(&mut self, doc: &Doc) -> Result<()> {
        let entry = JournalLine { seq: self.seq + 1, id: doc.id.clone(), rev: doc.rev.clone(), deleted: doc.deleted };
        let mut line = serde_json::to_vec(&entry).map_err(std::io::Error::other)?;
        line.push(b'\n');
        self.disk.append_line(Root::Sync, &self.journal_rel(), &line)?;
        self.seq += 1;
        self.compact_journal()
    }

    /// Past `journal_keep` lines (plus a tenth, so it is not rewritten on every change) keep only the newest.
    fn compact_journal(&self) -> Result<()> {
        let keep = self.settings.journal_keep.max(1);
        let lines = self.read_journal()?;
        if lines.len() <= keep + keep / 10 {
            return Ok(());
        }
        let mut out = String::new();
        for l in &lines[lines.len() - keep..] {
            out.push_str(&serde_json::to_string(l).map_err(std::io::Error::other)?);
            out.push('\n');
        }
        self.disk.write(Root::Sync, &self.journal_rel(), out.as_bytes())?;
        Ok(())
    }

    /// Every readable journal line, oldest first (a torn line is skipped).
    pub fn read_journal(&self) -> Result<Vec<JournalLine>> {
        let bytes = match self.disk.read(Root::Sync, &self.journal_rel(), u64::MAX)? {
            Got::Missing => return Ok(Vec::new()),
            Got::TooLarge(n) => return Err(std::io::Error::other(format!("journal: {n} bytes")).into()),
            Got::Bytes(b) => b,
        };
        let text = String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        Ok(text.lines().filter_map(|l| serde_json::from_str::<JournalLine>(l).ok()).collect())
    }

    /// The journal after `after`, at most `limit` lines: `Ok(None)` when `after` is older than the kept journal (the
    /// caller answers `reset`). The PC routes (COLL-SYNC-4) page `changes` from it.
    pub fn journal_since(&self, after: u64, limit: usize) -> Result<Option<Vec<JournalLine>>> {
        let lines = self.read_journal()?;
        if let Some(first) = lines.first() {
            if after + 1 < first.seq {
                return Ok(None);
            }
        }
        if after > self.seq {
            return Ok(None);
        }
        Ok(Some(lines.into_iter().filter(|l| l.seq > after).take(limit.max(1)).collect()))
    }

    /// The ids that have a record file now.
    fn record_ids(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for (name, is_file) in self.disk.list(Root::Records, "")? {
            if let Some(id) = name.strip_suffix(RECORD_EXT) {
                if safe_id(id) && is_file {
                    out.push(id.to_string());
                }
            }
        }
        Ok(out)
    }
}

impl<D: Disk> Replica for FileReplica<D> {
    fn scan(&mut self) -> Result<Vec<Head>> {
        self.invalid.clear();
        let mut ids: Vec<String> = self.record_ids()?;
        ids.extend(self.heads.keys().cloned());
        ids.sort();
        ids.dedup();
        for id in ids {
            let file = match self.read_record(&id) {
                Ok(f) => f,
                Err(why) => {
                    // Never a tombstone for a file that is there but unreadable.
                    self.invalid.push((id, why));
                    continue;
                }
            };
            let versions = std::cell::OnceCell::new();
            let kept_child = |parent: &str, hash: &str| {
                let v = versions.get_or_init(|| self.versions(&id).unwrap_or_default());
                v.values().find(|v: &&Version| v.doc.parent_rev.as_deref() == Some(parent) && v.doc.hash() == hash).map(|v| v.doc.rev.clone())
            };
            match fold(&id, file.as_ref(), self.heads.get(&id), &self.settings, &kept_child) {
                Fold::Same => {}
                Fold::Invalid(why) => self.invalid.push((id, why)),
                Fold::Adopt(rev) => {
                    let doc = versions.get().and_then(|v| v.get(&rev)).map(|v| v.doc.clone()).ok_or_else(|| SyncError::Bad(format!("record {id}: version {rev} vanished")))?;
                    self.set_head(&doc)?;
                }
                Fold::New(doc) => {
                    self.store_version(&doc, Origin::Local)?;
                    self.set_head(&doc)?;
                    self.trim(&id)?;
                }
            }
        }
        Ok(self.heads.values().cloned().collect())
    }

    fn read(&self, id: &str) -> Result<Option<Doc>> {
        match self.heads.get(id) {
            Some(h) => self.version(id, &h.rev),
            None => Ok(None),
        }
    }

    fn apply(&mut self, doc: Doc, origin: Origin) -> Result<()> {
        check_doc(&doc, &self.settings).map_err(SyncError::Bad)?;
        let file = self.read_record(&doc.id).map_err(|_| SyncError::Moved(doc.id.clone()))?;
        let in_step = match self.heads.get(&doc.id) {
            Some(h) if h.deleted => file.is_none(),
            Some(h) => file.as_ref().is_some_and(|v| content_hash(false, Some(v)) == h.hash),
            None => file.is_none(),
        };
        if !in_step {
            return Err(SyncError::Moved(doc.id));
        }
        if !self.heads.contains_key(&doc.id) && self.heads.len() >= self.settings.max_records_per_collection {
            return Err(SyncError::Bad(format!("collection is full (sync.maxRecordsPerCollection {})", self.settings.max_records_per_collection)));
        }
        // Version first, then the record, then the heads (see the module note on a crash in between).
        self.store_version(&doc, origin)?;
        let rel = self.record_rel(&doc.id);
        match &doc.values {
            Some(v) => {
                let mut bytes = serde_json::to_vec_pretty(v).map_err(std::io::Error::other)?;
                bytes.push(b'\n');
                self.disk.write(Root::Records, &rel, &bytes)?;
            }
            None => self.disk.remove(Root::Records, &rel)?,
        }
        self.set_head(&doc)?;
        self.trim(&doc.id)?;
        Ok(())
    }

    fn keep(&mut self, doc: Doc) -> Result<()> {
        check_doc(&doc, &self.settings).map_err(SyncError::Bad)?;
        self.store_version(&doc, Origin::Remote)?;
        self.trim(&doc.id)
    }

    fn link(&mut self, peer: &str) -> &mut LinkState {
        if !safe_id(peer) {
            self.poisoned.insert(peer.to_string());
        }
        self.links.entry(peer.to_string()).or_default()
    }

    fn version(&self, id: &str, rev: &str) -> Result<Option<Doc>> {
        if !safe_id(id) || super::generation(rev).is_none() {
            return Ok(None);
        }
        Ok(read_json::<Version, D>(&self.disk, Root::Sync, &self.rev_rel(id, rev))?.map(|v| v.doc))
    }

    fn commit(&mut self) -> Result<()> {
        if let Some(p) = self.poisoned.iter().next() {
            return Err(SyncError::Bad(format!("peer id {p:?} is not a safe name")));
        }
        for (peer, link) in &self.links {
            write_json(&self.disk, Root::Sync, &format!("peers/{peer}/{}.json", self.slug), link)?;
        }
        Ok(())
    }
}
