// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-4: the PC side of a collection, served to paired phones (design section 4). The PC is the [`super::Remote`]
//! of the phone's engine: this module answers `changes`, `heads`, `push`, `keep` and `resolve` from the PC's
//! [`FileReplica`] (journal on). Every call first scans the folder, so an edit an app, an agent or the person made on the
//! PC is versioned before it is served. No network here: `armory::pcrepo` maps the routes onto these calls.
//!
//! The change cursor is opaque to the phone. `<seq>` reads the journal after that sequence number. A read with no cursor
//! pages the full head list by id (`h<seq>:<lastId>` between pages) and ends on `<seq>`, the journal position taken at
//! its first page, so a change made while the pages were read comes in the next round. A cursor the journal no longer
//! covers (or one this PC never gave) answers `reset`.
//!
//! One host owns a collection's bookkeeping: [`with`] holds a per-collection lock for the whole call, so the server's
//! connection threads and the journal watcher never write the same files at once.

use super::{check_doc, now_ms, safe_id, Changes, Conflict, Doc, FileReplica, Push, PushResult, PushState, Replica, Result, Settings, SyncError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// One entry of the head list (`GET .../heads`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadItem {
    pub id: String,
    pub rev: String,
    #[serde(default)]
    pub deleted: bool,
}

/// One page of the head list: `after` is the id to ask after for the next page, `None` on the last one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadsPage {
    pub heads: Vec<HeadItem>,
    pub after: Option<String>,
}

/// What `POST .../resolve` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved {
    /// The pick is the PC's head now: the conflict is closed for that phone.
    Resolved,
    /// No open conflict for that record on that link (resolved already: the first pick wins).
    NotInConflict,
    /// The pick has not reached the PC yet: push it first.
    Waiting,
}

impl Resolved {
    pub fn word(&self) -> &'static str {
        match self {
            Resolved::Resolved => "resolved",
            Resolved::NotInConflict => "not-in-conflict",
            Resolved::Waiting => "waiting",
        }
    }
}

/// The PC's served copy of one collection.
pub struct Served {
    replica: FileReplica,
    settings: Settings,
}

fn locks() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> {
    static L: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Run `f` on collection `slug` (records under `<files_root>/Collections/<slug>/records`, bookkeeping under
/// `<home>/sync`), scanned first, holding the collection's lock.
pub fn with<T>(paths: &crate::paths::Paths, files_root: &Path, slug: &str, settings: &Settings, f: impl FnOnce(&mut Served) -> Result<T>) -> Result<T> {
    let key = paths.root().join("sync").join("collections").join(slug);
    let lock = locks().lock().unwrap_or_else(|p| p.into_inner()).entry(key).or_default().clone();
    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
    let replica = FileReplica::for_collection(paths, files_root, slug, settings.clone(), true)?;
    let mut s = Served::new(replica, settings.clone())?;
    f(&mut s)
}

fn parse_full(c: &str) -> Option<(u64, String)> {
    let rest = c.strip_prefix('h')?;
    let (seq, after) = rest.split_once(':')?;
    let seq = seq.parse().ok()?;
    if !after.is_empty() && !safe_id(after) {
        return None;
    }
    Some((seq, after.to_string()))
}

impl Served {
    /// Serve `replica` (opened with its journal on); scans it once.
    pub fn new(mut replica: FileReplica, settings: Settings) -> Result<Served> {
        replica.scan()?;
        Ok(Served { replica, settings })
    }

    pub fn replica(&mut self) -> &mut FileReplica {
        &mut self.replica
    }

    /// The live records (tombstones left out).
    pub fn count(&self) -> usize {
        self.replica.heads().values().filter(|h| !h.deleted).count()
    }

    /// The journal's last sequence number.
    pub fn seq(&self) -> u64 {
        self.replica.seq()
    }

    fn head_doc(&self, id: &str) -> Result<Option<Doc>> {
        self.replica.read(id)
    }

    fn reset() -> Changes {
        Changes { reset: true, ..Changes::default() }
    }

    /// One page of changes after `cursor` (module note), at most `limit` records.
    pub fn changes(&self, cursor: Option<&str>, limit: u32) -> Result<Changes> {
        let limit = (limit.max(1)).min(self.settings.page_size.max(1)) as usize;
        let seq = self.replica.seq();
        let (snap, after) = match cursor.filter(|c| !c.is_empty()) {
            None => (seq, String::new()),
            Some(c) if c.starts_with('h') => match parse_full(c) {
                Some((s, a)) if s <= seq => (s, a),
                _ => return Ok(Self::reset()),
            },
            Some(c) => {
                let Ok(from) = c.parse::<u64>() else { return Ok(Self::reset()) };
                return self.journal_page(from, limit);
            }
        };
        // The full list by id, after `after`.
        let heads = self.replica.heads();
        let mut items = Vec::new();
        let mut rest = heads.range::<str, _>((std::ops::Bound::Excluded(after.as_str()), std::ops::Bound::Unbounded));
        if after.is_empty() {
            rest = heads.range::<str, _>(..);
        }
        let mut last = None;
        let mut more = false;
        for (id, _) in rest {
            if items.len() == limit {
                more = true;
                break;
            }
            if let Some(d) = self.head_doc(id)? {
                items.push(d);
            }
            last = Some(id.clone());
        }
        let cursor = match (more, last) {
            (true, Some(l)) => format!("h{snap}:{l}"),
            _ => snap.to_string(),
        };
        Ok(Changes { items, cursor: Some(cursor), more, reset: false })
    }

    fn journal_page(&self, from: u64, limit: usize) -> Result<Changes> {
        let Some(lines) = self.replica.journal_since(from, usize::MAX)? else { return Ok(Self::reset()) };
        // The newest line of each record decides its order; the item is its head now.
        let mut last: BTreeMap<String, u64> = BTreeMap::new();
        for l in &lines {
            last.insert(l.id.clone(), l.seq);
        }
        let mut order: Vec<(u64, String)> = last.into_iter().map(|(id, q)| (q, id)).collect();
        order.sort();
        let take = limit.min(order.len());
        let mut items = Vec::with_capacity(take);
        for (_, id) in &order[..take] {
            if let Some(d) = self.head_doc(id)? {
                items.push(d);
            }
        }
        let cursor = if take == 0 { from } else { order[take - 1].0 };
        Ok(Changes { items, cursor: Some(cursor.to_string()), more: take < order.len(), reset: false })
    }

    /// One page of the head list, ids after `after` (the reset path).
    pub fn heads(&self, after: Option<&str>, limit: u32) -> HeadsPage {
        let limit = (limit.max(1)).min(self.settings.page_size.max(1)) as usize;
        let after = after.unwrap_or("");
        let mut heads = Vec::new();
        let mut more = false;
        for (id, h) in self.replica.heads().iter().filter(|(id, _)| after.is_empty() || id.as_str() > after) {
            if heads.len() == limit {
                more = true;
                break;
            }
            heads.push(HeadItem { id: id.clone(), rev: h.rev.clone(), deleted: h.deleted });
        }
        let after = if more { heads.last().map(|h| h.id.clone()) } else { None };
        HeadsPage { heads, after }
    }

    /// `rev` is the head of `id` or one of its kept ancestors (a version the PC once took): a repeated push.
    fn taken(&self, id: &str, rev: &str) -> bool {
        let Some(h) = self.replica.heads().get(id) else { return false };
        let versions = self.replica.versions(id).unwrap_or_default();
        let mut cur = Some(h.rev.clone());
        let mut steps = 0usize;
        while let Some(r) = cur {
            if r == rev {
                return true;
            }
            steps += 1;
            if steps > versions.len() {
                return false;
            }
            cur = versions.get(&r).and_then(|v| v.doc.parent_rev.clone());
        }
        false
    }

    fn head_rev(&self, id: &str) -> Option<String> {
        self.replica.heads().get(id).map(|h| h.rev.clone())
    }

    /// Each pushed item answered on its own: accepted (written as the PC's head), conflict (the PC's head is not
    /// `expect`; nothing written) or refused (a receive rule; the reason says which). Idempotent by `(id, rev)`.
    pub fn push(&mut self, items: &[Push]) -> Result<Vec<PushResult>> {
        let mut out = Vec::with_capacity(items.len());
        for p in items {
            let id = p.doc.id.clone();
            let refused = |reason: String| PushResult { id: id.clone(), state: PushState::Refused, head: None, reason: Some(reason) };
            if let Err(why) = check_doc(&p.doc, &self.settings) {
                out.push(refused(why));
                continue;
            }
            if self.taken(&id, &p.doc.rev) {
                out.push(PushResult { id: id.clone(), state: PushState::Accepted, head: self.head_rev(&id), reason: None });
                continue;
            }
            let head = self.head_rev(&id);
            if head != p.expect {
                out.push(PushResult { id: id.clone(), state: PushState::Conflict, head, reason: None });
                continue;
            }
            match self.replica.apply(p.doc.clone(), super::Origin::Remote) {
                Ok(()) => out.push(PushResult { id: id.clone(), state: PushState::Accepted, head: Some(p.doc.rev.clone()), reason: None }),
                Err(SyncError::Moved(_)) => {
                    // Edited on the PC since the scan: fold that edit in; the phone sees a conflict next round.
                    self.replica.scan()?;
                    out.push(PushResult { id: id.clone(), state: PushState::Conflict, head: self.head_rev(&id), reason: None });
                }
                Err(SyncError::Bad(why)) => out.push(refused(why)),
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// The phone hands over its side of a conflict: each version is kept, and the record is marked "needs a pick" on the
    /// PC's link to `peer` too. A version that fails the receive rules is skipped. How many were kept.
    pub fn keep(&mut self, peer: &str, docs: &[Doc]) -> Result<usize> {
        if !safe_id(peer) {
            return Err(SyncError::Bad(format!("peer id {peer:?} is not a safe name")));
        }
        let mut kept = 0;
        for d in docs {
            if check_doc(d, &self.settings).is_err() {
                continue;
            }
            self.replica.keep(d.clone())?;
            kept += 1;
            if let Some(mine) = self.head_rev(&d.id).filter(|h| *h != d.rev) {
                self.replica.link(peer).conflicts.insert(d.id.clone(), Conflict { mine, theirs: d.rev.clone(), at: now_ms() });
            }
        }
        self.replica.commit()?;
        Ok(kept)
    }

    /// A pick made on phone `peer` for record `id`, its result `rev` (pushed before): the PC's link closes the conflict.
    pub fn resolve(&mut self, peer: &str, id: &str, rev: &str) -> Result<Resolved> {
        if !safe_id(peer) || !safe_id(id) {
            return Err(SyncError::Bad("a peer or record id is not a safe name".into()));
        }
        if !self.replica.link(peer).conflicts.contains_key(id) {
            return Ok(Resolved::NotInConflict);
        }
        if self.head_rev(id).as_deref() != Some(rev) {
            return Ok(Resolved::Waiting);
        }
        let link = self.replica.link(peer);
        link.conflicts.remove(id);
        link.bases.insert(id.to_string(), rev.to_string());
        self.replica.commit()?;
        Ok(Resolved::Resolved)
    }

    /// The open conflicts on the PC's link to `peer` (record id -> the two revs).
    pub fn conflicts(&mut self, peer: &str) -> BTreeMap<String, Conflict> {
        self.replica.link(peer).conflicts.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collsync::{sync, MemReplica, Remote};
    use serde_json::{json, Value};
    use std::cell::RefCell;

    fn rec(id: &str, title: &str) -> Value {
        json!({"id": id, "title": title})
    }

    struct Pc<'a> {
        served: RefCell<&'a mut Served>,
        peer: String,
    }

    impl Remote for Pc<'_> {
        fn changes(&self, cursor: Option<&str>, limit: u32) -> Result<Changes> {
            self.served.borrow().changes(cursor, limit)
        }
        fn push(&self, items: &[Push]) -> Result<Vec<PushResult>> {
            self.served.borrow_mut().push(items)
        }
        fn keep(&self, docs: &[Doc]) -> Result<()> {
            self.served.borrow_mut().keep(&self.peer, docs).map(|_| ())
        }
    }

    fn world() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let records = t.path().join("files/Collections/things/records");
        std::fs::create_dir_all(&records).unwrap();
        let bk = t.path().join("home/sync");
        (t, records, bk)
    }

    fn open(records: &Path, bk: &Path, settings: &Settings) -> Served {
        Served::new(FileReplica::open(records, bk, "things", settings.clone(), true).unwrap(), settings.clone()).unwrap()
    }

    fn write(records: &Path, id: &str, title: &str) {
        std::fs::write(records.join(format!("{id}.json")), rec(id, title).to_string()).unwrap();
    }

    #[test]
    fn full_list_pages_by_id_then_the_journal_and_a_stale_cursor_resets() {
        let (_t, records, bk) = world();
        let settings = Settings { page_size: 2, journal_keep: 3, ..Settings::default() };
        for (i, id) in ["a", "b", "c", "d", "e"].iter().enumerate() {
            write(&records, id, &format!("t{i}"));
        }
        let s = open(&records, &bk, &settings);
        assert_eq!(s.count(), 5);
        let p1 = s.changes(None, 50).unwrap();
        assert_eq!((p1.items.len(), p1.more, p1.reset), (2, true, false), "the page size caps the limit");
        assert!(p1.cursor.as_deref().unwrap().starts_with('h'));
        let p2 = s.changes(p1.cursor.as_deref(), 2).unwrap();
        assert_eq!(p2.items.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["c", "d"]);
        let p3 = s.changes(p2.cursor.as_deref(), 2).unwrap();
        assert_eq!((p3.items.len(), p3.more), (1, false));
        let end = p3.cursor.clone().unwrap();
        assert_eq!(end, s.seq().to_string(), "the full list ends on the journal position");
        // Nothing changed: an empty page with the same cursor.
        let none = s.changes(Some(&end), 2).unwrap();
        assert!(none.items.is_empty() && !none.more && none.cursor.as_deref() == Some(end.as_str()));
        drop(s);
        // One edit on the PC: the journal page carries just that record.
        write(&records, "b", "edited");
        let s = open(&records, &bk, &settings);
        let j = s.changes(Some(&end), 2).unwrap();
        assert_eq!(j.items.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["b"]);
        assert_eq!(j.items[0].values.as_ref().unwrap()["title"], "edited");
        // The journal kept 3 (+10%) lines: cursor 1 is older than it; a cursor from the future and junk reset too.
        assert!(s.changes(Some("1"), 2).unwrap().reset);
        assert!(s.changes(Some("999"), 2).unwrap().reset);
        assert!(s.changes(Some("h999:a"), 2).unwrap().reset);
        assert!(s.changes(Some("junk"), 2).unwrap().reset);
        // The head list, paged by id.
        let h1 = s.heads(None, 9);
        assert_eq!((h1.heads.len(), h1.after.as_deref()), (2, Some("b")), "the page size caps it");
        let h2 = s.heads(Some("c"), 2);
        assert_eq!((h2.heads.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), h2.after), (vec!["d", "e"], None));
    }

    #[test]
    fn push_accepts_refuses_and_answers_conflict_each_on_its_own_and_is_idempotent() {
        let (_t, records, bk) = world();
        let settings = Settings::default();
        write(&records, "a", "pc");
        let mut s = open(&records, &bk, &settings);
        let head_a = s.head_rev("a").unwrap();
        let create = Doc::new("n", None, Some(rec("n", "new")));
        let edit = Doc::new("a", Some(&head_a), Some(rec("a", "phone")));
        let stale = Doc::new("a", Some("1-0000000000000000"), Some(rec("a", "stale")));
        let mut bad = Doc::new("x", None, Some(rec("x", "x")));
        bad.rev = "1-ffffffffffffffff".into();
        let items = vec![
            Push { doc: create.clone(), expect: None },
            Push { doc: edit.clone(), expect: Some(head_a.clone()) },
            Push { doc: stale, expect: Some("1-0000000000000000".into()) },
            Push { doc: bad, expect: None },
        ];
        let r = s.push(&items).unwrap();
        assert_eq!(r.iter().map(|x| x.state).collect::<Vec<_>>(), [PushState::Accepted, PushState::Accepted, PushState::Conflict, PushState::Refused]);
        assert_eq!(r[2].head.as_deref(), Some(edit.rev.as_str()), "a conflict names the PC's head");
        assert!(r[3].reason.as_deref().unwrap().contains("does not match"));
        assert_eq!(std::fs::read_to_string(records.join("n.json")).map(|t| t.contains("new")).unwrap(), true);
        assert!(std::fs::read_to_string(records.join("a.json")).unwrap().contains("phone"));
        // The same push again: accepted, nothing written twice (the old edit's rev is an ancestor of the head now).
        let again = s.push(&items[..2]).unwrap();
        assert!(again.iter().all(|x| x.state == PushState::Accepted));
        let seq = s.seq();
        let _ = s.push(&items[..2]).unwrap();
        assert_eq!(s.seq(), seq);
    }

    #[test]
    fn a_pc_edit_after_the_scan_turns_a_push_into_a_conflict_and_keeps_the_pc_edit() {
        let (_t, records, bk) = world();
        let settings = Settings::default();
        write(&records, "a", "one");
        let mut s = open(&records, &bk, &settings);
        let head = s.head_rev("a").unwrap();
        write(&records, "a", "pc edit");
        let r = s.push(&[Push { doc: Doc::new("a", Some(&head), Some(rec("a", "phone"))), expect: Some(head.clone()) }]).unwrap();
        assert_eq!(r[0].state, PushState::Conflict);
        assert_ne!(r[0].head.as_deref(), Some(head.as_str()));
        assert!(std::fs::read_to_string(records.join("a.json")).unwrap().contains("pc edit"));
    }

    #[test]
    fn the_phone_engine_syncs_against_the_pc_both_ways_with_a_conflict_kept_on_both_and_resolved() {
        let (_t, records, bk) = world();
        let settings = Settings::default();
        write(&records, "a", "pc");
        let mut phone = MemReplica::new(settings.clone());
        let mut s = open(&records, &bk, &settings);
        {
            let pc = Pc { served: RefCell::new(&mut s), peer: "phone1".into() };
            phone.records.insert("p".into(), rec("p", "from phone"));
            let r = sync(&mut phone, &pc, "pc1", &settings).unwrap();
            assert_eq!((r.pulled, r.pushed), (1, 1));
        }
        assert!(records.join("p.json").is_file(), "the phone's record is a file on the PC");
        drop(s);
        // Both edit "a": a conflict, the phone's side kept on the PC and marked on its link.
        write(&records, "a", "pc again");
        phone.records.insert("a".into(), rec("a", "phone again"));
        let mut s = open(&records, &bk, &settings);
        let pc = Pc { served: RefCell::new(&mut s), peer: "phone1".into() };
        let r = sync(&mut phone, &pc, "pc1", &settings).unwrap();
        assert_eq!(r.conflicts, ["a"]);
        let conflicts = pc.served.borrow_mut().conflicts("phone1");
        let c = conflicts.get("a").expect("marked on the PC's link too");
        assert!(pc.served.borrow_mut().replica().version("a", &c.theirs).unwrap().is_some(), "the phone's side is kept on the PC");
        assert_eq!(pc.served.borrow_mut().resolve("phone1", "a", "1-0000000000000000").unwrap(), Resolved::Waiting);
        // The phone picks its own version; the next round pushes it; resolve closes it on the PC.
        crate::collsync::resolve(&mut phone, "pc1", "a", crate::collsync::Pick::This).unwrap();
        let r = sync(&mut phone, &pc, "pc1", &settings).unwrap();
        assert_eq!(r.pushed, 1);
        let picked = phone.read("a").unwrap().unwrap().rev;
        assert_eq!(pc.served.borrow_mut().resolve("phone1", "a", &picked).unwrap(), Resolved::Resolved);
        assert_eq!(pc.served.borrow_mut().resolve("phone1", "a", &picked).unwrap(), Resolved::NotInConflict);
        assert!(std::fs::read_to_string(records.join("a.json")).unwrap().contains("phone again"));
    }
}
