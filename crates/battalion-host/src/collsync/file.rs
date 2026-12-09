// SPDX-License-Identifier: MPL-2.0
//! The file replica (design section 3.1): the records are the crud layout `<files root>/Collections/<slug>/records/<id>.json`;
//! the bookkeeping is OS-private, under `<home>/sync/` and never under the Files root:
//!
//! - `collections/<slug>/heads.json`: `{id: {rev, parentRev, hash, deleted, at}}`
//! - `collections/<slug>/journal.jsonl`: `{seq, id, rev, deleted}`, one line per head change (the PC; off on a phone)
//! - `collections/<slug>/revs/<id>/<rev>.json`: every kept version (history, conflict sides, the version before a delete)
//! - `peers/<peer>/<slug>.json`: the link state (bases, cursor, conflicts)
//!
//! Every file is written atomically (`store::write_atomic`). An apply writes the version first, then the record, then
//! the heads: a crash between the record and the heads is found by the next scan (the file matches a kept child of the
//! head) and finished, with no new rev. A journal line torn by a crash is skipped on read.

use super::keep::{fold, protected, trim, Fold};
use super::{check_doc, content_hash, now_ms, safe_id, safe_slug, Doc, Head, LinkState, Origin, Replica, Result, Settings, SyncError, Version};
use crate::store;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const RECORD_EXT: &str = ".json";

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
pub struct FileReplica {
    records: PathBuf,
    dir: PathBuf,
    peers: PathBuf,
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

impl FileReplica {
    /// The replica of collection `slug`: records under `<files_root>/Collections/<slug>/records`, bookkeeping under
    /// `<home>/sync`. `journal` on for the device that serves the collection (the PC).
    pub fn for_collection(paths: &crate::paths::Paths, files_root: &Path, slug: &str, settings: Settings, journal: bool) -> Result<FileReplica> {
        let sync = paths.root().join("sync");
        if sync.starts_with(files_root) {
            return Err(SyncError::Bad("the sync bookkeeping may not live under the Files root".into()));
        }
        FileReplica::open(&files_root.join("Collections").join(slug).join("records"), &sync, slug, settings, journal)
    }

    /// Open (or start) the replica: `records` is the records folder, `sync` the `<home>/sync` folder.
    pub fn open(records: &Path, sync: &Path, slug: &str, settings: Settings, journal: bool) -> Result<FileReplica> {
        if !safe_slug(slug) {
            return Err(SyncError::Bad(format!("collection slug {slug:?} is not lower-case letters, digits and -")));
        }
        if sync.starts_with(records) {
            return Err(SyncError::Bad("the sync bookkeeping may not live in the records folder".into()));
        }
        let dir = sync.join("collections").join(slug);
        let peers = sync.join("peers");
        let mut heads: BTreeMap<String, Head> = store::read_json(&dir.join("heads.json"))?.unwrap_or_default();
        for (id, h) in heads.iter_mut() {
            h.id = id.clone();
        }
        let mut links = BTreeMap::new();
        if let Ok(rd) = std::fs::read_dir(&peers) {
            for e in rd.flatten() {
                let peer = e.file_name().to_string_lossy().to_string();
                if !safe_id(&peer) {
                    continue;
                }
                if let Some(l) = store::read_json::<LinkState>(&e.path().join(format!("{slug}.json")))? {
                    links.insert(peer, l);
                }
            }
        }
        let mut r = FileReplica {
            records: records.to_path_buf(),
            dir,
            peers,
            slug: slug.to_string(),
            settings,
            journal,
            seq: 0,
            heads,
            links,
            poisoned: BTreeSet::new(),
            invalid: Vec::new(),
        };
        if journal {
            r.seq = r.read_journal()?.last().map(|l| l.seq).unwrap_or(0);
        }
        Ok(r)
    }

    pub fn heads(&self) -> &BTreeMap<String, Head> {
        &self.heads
    }

    /// The record files the last scan skipped, with why.
    pub fn invalid(&self) -> &[(String, String)] {
        &self.invalid
    }

    /// The journal's last sequence number (0 when empty or off).
    pub fn seq(&self) -> u64 {
        self.seq
    }

    fn record_path(&self, id: &str) -> PathBuf {
        self.records.join(format!("{id}{RECORD_EXT}"))
    }

    fn rev_dir(&self, id: &str) -> PathBuf {
        self.dir.join("revs").join(id)
    }

    fn rev_path(&self, id: &str, rev: &str) -> PathBuf {
        self.rev_dir(id).join(format!("{rev}.json"))
    }

    fn journal_path(&self) -> PathBuf {
        self.dir.join("journal.jsonl")
    }

    /// The record file of `id`: `Ok(None)` when missing, `Err(why)` when it cannot be taken (unreadable, too large, not JSON).
    fn read_record(&self, id: &str) -> std::result::Result<Option<Value>, String> {
        let path = self.record_path(id);
        match std::fs::metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
            Ok(m) if m.len() > self.settings.max_record_bytes.saturating_mul(4) => {
                return Err(format!("{} bytes, more than sync.maxRecordBytes", m.len()));
            }
            Ok(_) => {}
        }
        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("not JSON: {e}"))
    }

    /// Every version of `id` kept in `revs/`.
    pub fn versions(&self, id: &str) -> Result<BTreeMap<String, Version>> {
        let mut out = BTreeMap::new();
        let Ok(rd) = std::fs::read_dir(self.rev_dir(id)) else { return Ok(out) };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(rev) = name.strip_suffix(".json") else { continue };
            if rev.starts_with('.') {
                continue;
            }
            if let Some(v) = store::read_json::<Version>(&e.path())? {
                out.insert(rev.to_string(), v);
            }
        }
        Ok(out)
    }

    fn store_version(&self, doc: &Doc, origin: Origin) -> Result<()> {
        let path = self.rev_path(&doc.id, &doc.rev);
        if path.exists() {
            return Ok(());
        }
        store::write_json(&path, &Version { doc: doc.clone(), origin, at: now_ms() })?;
        Ok(())
    }

    fn write_heads(&self) -> Result<()> {
        store::write_json(&self.dir.join("heads.json"), &self.heads)?;
        Ok(())
    }

    fn trim(&self, id: &str) -> Result<()> {
        if self.settings.max_revisions == 0 {
            return Ok(());
        }
        let versions = self.versions(id)?;
        let keep = protected(id, self.heads.get(id), &versions, &mut self.links.values());
        for rev in trim(&versions, &keep, self.settings.max_revisions) {
            match std::fs::remove_file(self.rev_path(id, &rev)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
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
        let path = self.journal_path();
        std::fs::create_dir_all(&self.dir)?;
        let mut f = std::fs::OpenOptions::new().create(true).read(true).append(true).open(&path)?;
        let len = f.metadata()?.len();
        let mut line = String::new();
        if len > 0 {
            // A line torn by a crash is closed first, so this one starts on its own line.
            let mut last = [0u8; 1];
            f.seek(SeekFrom::Start(len - 1))?;
            f.read_exact(&mut last)?;
            if last[0] != b'\n' {
                line.push('\n');
            }
        }
        self.seq += 1;
        let entry = JournalLine { seq: self.seq, id: doc.id.clone(), rev: doc.rev.clone(), deleted: doc.deleted };
        line.push_str(&serde_json::to_string(&entry).map_err(std::io::Error::other)?);
        line.push('\n');
        f.write_all(line.as_bytes())?;
        f.sync_all()?;
        drop(f);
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
        store::write_atomic(&self.journal_path(), out.as_bytes())?;
        Ok(())
    }

    /// Every readable journal line, oldest first (a torn line is skipped).
    pub fn read_journal(&self) -> Result<Vec<JournalLine>> {
        let text = match std::fs::read_to_string(self.journal_path()) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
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
        match std::fs::read_dir(&self.records) {
            Ok(rd) => {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    if let Some(id) = name.strip_suffix(RECORD_EXT) {
                        if safe_id(id) && e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                            out.push(id.to_string());
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(out)
    }
}

impl Replica for FileReplica {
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
        let path = self.record_path(&doc.id);
        match &doc.values {
            Some(v) => {
                let mut bytes = serde_json::to_vec_pretty(v).map_err(std::io::Error::other)?;
                bytes.push(b'\n');
                store::write_atomic(&path, &bytes)?;
            }
            None => match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            },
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
        Ok(store::read_json::<Version>(&self.rev_path(id, rev))?.map(|v| v.doc))
    }

    fn commit(&mut self) -> Result<()> {
        if let Some(p) = self.poisoned.iter().next() {
            return Err(SyncError::Bad(format!("peer id {p:?} is not a safe name")));
        }
        for (peer, link) in &self.links {
            store::write_json(&self.peers.join(peer).join(format!("{}.json", self.slug)), link)?;
        }
        Ok(())
    }
}
