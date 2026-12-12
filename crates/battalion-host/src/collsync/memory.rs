// SPDX-License-Identifier: MPL-2.0
//! The memory implementations: [`MemReplica`] (this device) and [`MemRemote`] (the PC as the remote: a revision check and
//! a change journal). Tests run the whole decision table on them.

use super::keep::{fold, protected, trim, Fold};
use super::{check_doc, now_ms, Changes, Doc, Head, LinkState, Origin, Push, PushResult, PushState, Remote, Replica, Result, Settings, SyncError, Version};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// A replica in memory. `records` stands for the record files: a test edits it the way an app edits the folder.
#[derive(Debug, Default)]
pub struct MemReplica {
    pub records: BTreeMap<String, Value>,
    heads: BTreeMap<String, Head>,
    revs: BTreeMap<String, BTreeMap<String, Version>>,
    links: BTreeMap<String, LinkState>,
    settings: Settings,
}

impl MemReplica {
    pub fn new(settings: Settings) -> MemReplica {
        MemReplica { settings, ..MemReplica::default() }
    }

    pub fn heads(&self) -> &BTreeMap<String, Head> {
        &self.heads
    }

    /// Every kept version of `id`, the head included.
    pub fn versions(&self, id: &str) -> Vec<Version> {
        self.revs.get(id).map(|m| m.values().cloned().collect()).unwrap_or_default()
    }

    fn store(&mut self, doc: Doc, origin: Origin) {
        let at = now_ms();
        self.revs.entry(doc.id.clone()).or_default().entry(doc.rev.clone()).or_insert(Version { doc, origin, at });
    }

    fn trim(&mut self, id: &str) {
        let Some(versions) = self.revs.get(id) else { return };
        let keep = protected(id, self.heads.get(id), versions, &mut self.links.values());
        for rev in trim(versions, &keep, self.settings.max_revisions) {
            if let Some(m) = self.revs.get_mut(id) {
                m.remove(&rev);
            }
        }
    }
}

impl Replica for MemReplica {
    fn scan(&mut self) -> Result<Vec<Head>> {
        let mut ids: Vec<String> = self.records.keys().chain(self.heads.keys()).cloned().collect();
        ids.sort();
        ids.dedup();
        for id in ids {
            let revs = self.revs.get(&id);
            let kept_child = |parent: &str, hash: &str| {
                revs.and_then(|m| m.values().find(|v| v.doc.parent_rev.as_deref() == Some(parent) && v.doc.hash() == hash)).map(|v| v.doc.rev.clone())
            };
            match fold(&id, self.records.get(&id), self.heads.get(&id), &self.settings, &kept_child) {
                Fold::Same | Fold::Invalid(_) => {}
                Fold::Adopt(rev) => {
                    let doc = self.revs[&id][&rev].doc.clone();
                    self.heads.insert(id.clone(), doc.head(now_ms()));
                }
                Fold::New(doc) => {
                    self.heads.insert(id.clone(), doc.head(now_ms()));
                    self.store(doc, Origin::Local);
                    self.trim(&id);
                }
            }
        }
        Ok(self.heads.iter().map(|(id, h)| Head { id: id.clone(), ..h.clone() }).collect())
    }

    fn read(&self, id: &str) -> Result<Option<Doc>> {
        match self.heads.get(id) {
            Some(h) => self.version(id, &h.rev),
            None => Ok(None),
        }
    }

    fn apply(&mut self, doc: Doc, origin: Origin) -> Result<()> {
        check_doc(&doc, &self.settings).map_err(SyncError::Bad)?;
        let file = self.records.get(&doc.id);
        let in_step = match self.heads.get(&doc.id) {
            Some(h) if h.deleted => file.is_none(),
            Some(h) => file.is_some_and(|v| super::content_hash(false, Some(v)) == h.hash),
            None => file.is_none(),
        };
        if !in_step {
            return Err(SyncError::Moved(doc.id));
        }
        if !self.heads.contains_key(&doc.id) && self.heads.len() >= self.settings.max_records_per_collection {
            return Err(SyncError::Bad(format!("collection is full (sync.maxRecordsPerCollection {})", self.settings.max_records_per_collection)));
        }
        let id = doc.id.clone();
        match &doc.values {
            Some(v) => self.records.insert(id.clone(), v.clone()),
            None => self.records.remove(&id),
        };
        self.heads.insert(id.clone(), doc.head(now_ms()));
        self.store(doc, origin);
        self.trim(&id);
        Ok(())
    }

    fn keep(&mut self, doc: Doc) -> Result<()> {
        check_doc(&doc, &self.settings).map_err(SyncError::Bad)?;
        let id = doc.id.clone();
        self.store(doc, Origin::Remote);
        self.trim(&id);
        Ok(())
    }

    fn link(&mut self, peer: &str) -> &mut LinkState {
        self.links.entry(peer.to_string()).or_default()
    }

    fn version(&self, id: &str, rev: &str) -> Result<Option<Doc>> {
        Ok(self.revs.get(id).and_then(|m| m.get(rev)).map(|v| v.doc.clone()))
    }
}

#[derive(Debug, Default)]
struct RemoteState {
    heads: BTreeMap<String, Doc>,
    /// Every version the remote holds per record (accepted pushes, its own edits, kept conflict sides).
    kept: BTreeMap<String, BTreeMap<String, Doc>>,
    /// `(seq, id)`, one line per head change; the oldest lines are trimmed past `journal_keep`.
    journal: Vec<(u64, String)>,
    seq: u64,
}

/// The PC as a remote, in memory: heads with a revision check on push, and a change journal read by cursor.
#[derive(Debug, Default)]
pub struct MemRemote {
    state: RefCell<RemoteState>,
    settings: Settings,
}

impl MemRemote {
    pub fn new(settings: Settings) -> MemRemote {
        MemRemote { state: RefCell::default(), settings }
    }

    pub fn head(&self, id: &str) -> Option<Doc> {
        self.state.borrow().heads.get(id).cloned()
    }

    pub fn heads(&self) -> BTreeMap<String, Doc> {
        self.state.borrow().heads.clone()
    }

    pub fn kept(&self, id: &str, rev: &str) -> Option<Doc> {
        self.state.borrow().kept.get(id).and_then(|m| m.get(rev)).cloned()
    }

    /// An edit made on the remote device itself: a new head whose parent is the current one.
    pub fn edit(&self, id: &str, values: Option<Value>) -> Doc {
        let parent = self.head(id).map(|d| d.rev);
        let doc = Doc::new(id, parent.as_deref(), values);
        self.set_head(doc.clone());
        doc
    }

    fn set_head(&self, doc: Doc) {
        let mut s = self.state.borrow_mut();
        s.seq += 1;
        let seq = s.seq;
        s.journal.push((seq, doc.id.clone()));
        let over = s.journal.len().saturating_sub(self.settings.journal_keep.max(1));
        s.journal.drain(..over);
        s.kept.entry(doc.id.clone()).or_default().insert(doc.rev.clone(), doc.clone());
        s.heads.insert(doc.id.clone(), doc);
    }
}

impl Remote for MemRemote {
    fn changes(&self, cursor: Option<&str>, limit: u32) -> Result<Changes> {
        let s = self.state.borrow();
        let first = s.journal.first().map(|(q, _)| *q).unwrap_or(s.seq + 1);
        let trimmed = first > 1;
        let from = match cursor {
            None => 0,
            Some(c) => match c.parse::<u64>() {
                Ok(c) if c <= s.seq && !(trimmed && c + 1 < first) => c,
                _ => return Ok(Changes { reset: true, ..Changes::default() }),
            },
        };
        if from == 0 && trimmed {
            // No cursor and a trimmed journal: the full head list (the reset path).
            return Ok(Changes { items: s.heads.values().cloned().collect(), cursor: Some(s.seq.to_string()), more: false, reset: false });
        }
        let mut last: BTreeMap<&str, u64> = BTreeMap::new();
        for (q, id) in s.journal.iter().filter(|(q, _)| *q > from) {
            last.insert(id, *q);
        }
        let mut order: Vec<(u64, &str)> = last.into_iter().map(|(id, q)| (q, id)).collect();
        order.sort();
        let take = (limit.max(1) as usize).min(order.len());
        let items = order[..take].iter().filter_map(|(_, id)| s.heads.get(*id).cloned()).collect();
        let cursor = if take == 0 { from } else { order[take - 1].0 };
        Ok(Changes { items, cursor: Some(cursor.to_string()), more: take < order.len(), reset: false })
    }

    fn push(&self, items: &[Push]) -> Result<Vec<PushResult>> {
        let mut out = Vec::with_capacity(items.len());
        for p in items {
            out.push(self.push_one(p));
        }
        Ok(out)
    }

    fn keep(&self, docs: &[Doc]) -> Result<()> {
        for d in docs {
            check_doc(d, &self.settings).map_err(SyncError::Bad)?;
        }
        let mut s = self.state.borrow_mut();
        for d in docs {
            s.kept.entry(d.id.clone()).or_default().entry(d.rev.clone()).or_insert_with(|| d.clone());
        }
        Ok(())
    }
}

impl MemRemote {
    fn push_one(&self, p: &Push) -> PushResult {
        let id = p.doc.id.clone();
        let refused = |reason: String| PushResult { id: id.clone(), state: PushState::Refused, head: None, reason: Some(reason) };
        if let Err(why) = check_doc(&p.doc, &self.settings) {
            return refused(why);
        }
        let (head, count) = {
            let s = self.state.borrow();
            (s.heads.get(&id).map(|d| d.rev.clone()), s.heads.len())
        };
        // Idempotent by (id, rev): a rev the remote already took (its head or an ancestor) is accepted, nothing written.
        if self.is_ancestor(&id, &p.doc.rev) {
            return PushResult { id, state: PushState::Accepted, head, reason: None };
        }
        if head != p.expect {
            return PushResult { id, state: PushState::Conflict, head, reason: None };
        }
        if head.is_none() && count >= self.settings.max_records_per_collection {
            return refused(format!("collection is full (sync.maxRecordsPerCollection {})", self.settings.max_records_per_collection));
        }
        self.set_head(p.doc.clone());
        PushResult { id, state: PushState::Accepted, head: Some(p.doc.rev.clone()), reason: None }
    }

    /// `rev` is the head or one of its ancestors (a version the remote once took as its head).
    fn is_ancestor(&self, id: &str, rev: &str) -> bool {
        let s = self.state.borrow();
        let Some(kept) = s.kept.get(id) else { return false };
        let mut cur = s.heads.get(id).map(|d| d.rev.clone());
        let mut steps = 0usize;
        while let Some(r) = cur {
            if r == rev {
                return true;
            }
            steps += 1;
            if steps > kept.len() {
                return false;
            }
            cur = kept.get(&r).and_then(|d| d.parent_rev.clone());
        }
        false
    }
}
