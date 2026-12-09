// SPDX-License-Identifier: MPL-2.0
//! One sync round (design section 3.3), conflict picks and Restore (section 3.4).
//!
//! Per record, with L = this replica's head, R = the remote's head and B = the base (the last rev both agreed on for
//! this link):
//!
//! | Case | Action |
//! |---|---|
//! | L == R | record B |
//! | only L changed (R == B) | push L with `expect: B` (refused if the remote moved: a conflict next round) |
//! | only R changed (L == B) | pull R (a tombstone R on a live, unchanged L moves L's file to `revs/`) |
//! | both changed, same content hash | converge on R, record B |
//! | both changed, different (an edit against a delete included) | conflict: both sides kept on both devices |
//! | L only, no base | push (create) |
//! | R only, no base | pull (create here) |
//! | the remote lists nothing on a full read, bases exist | a reset remote: bases dropped, full push, nothing deleted here |
//!
//! A record absent from an incremental page did not change on the remote since the cursor: its R is its base (or the
//! open conflict's remote side).

use super::{check_doc, now_ms, safe_id, Conflict, Doc, LinkState, Origin, Push, PushState, Remote, Replica, Result, Settings, SyncError};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// What one round did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub pulled: usize,
    pub pushed: usize,
    pub converged: usize,
    /// Records that got a new conflict this round.
    pub conflicts: Vec<String>,
    /// Records the other device resolved first (its pick was taken here).
    pub resolved_there: Vec<String>,
    /// `(id, reason)`: items one side refused (a receive rule).
    pub refused: Vec<(String, String)>,
    /// Records whose file changed during the round: left for the next one.
    pub moved: Vec<String>,
    /// Pushes the remote answered with a newer head: a conflict next round.
    pub push_conflicts: Vec<String>,
    /// The cursor was too old: the round read the full list.
    pub reset: bool,
    /// The remote held none of the records we had synced: every live record was pushed again.
    pub full_push: bool,
    /// `sync.enabled` is off: nothing ran.
    pub disabled: bool,
}

/// One side of a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    This,
    Other,
}

/// A conflict pick (design section 3.4).
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    /// Keep this device's version.
    This,
    /// Keep the other device's version.
    Other,
    /// Keep this version under the id, and the other as a new record with a new id.
    Both,
    /// Per field: a field not named keeps this device's value; `Other` takes the other's (removed when it has none).
    Fields(BTreeMap<String, Side>),
}

fn apply_or_note(replica: &mut dyn Replica, doc: Doc, origin: Origin, report: &mut Report) -> Result<bool> {
    let id = doc.id.clone();
    match replica.apply(doc, origin) {
        Ok(()) => Ok(true),
        Err(SyncError::Moved(_)) => {
            report.moved.push(id);
            Ok(false)
        }
        Err(SyncError::Bad(why)) => {
            report.refused.push((id, why));
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

fn save_link(replica: &mut dyn Replica, peer: &str, link: &LinkState) {
    *replica.link(peer) = link.clone();
}

/// One round of two-way sync between `replica` (this device) and `remote`, for the link to `peer`.
pub fn sync(replica: &mut dyn Replica, remote: &dyn Remote, peer: &str, settings: &Settings) -> Result<Report> {
    let mut report = Report::default();
    if !settings.enabled {
        report.disabled = true;
        return Ok(report);
    }
    if !safe_id(peer) {
        return Err(SyncError::Bad(format!("peer id {peer:?} is not a safe name")));
    }
    let heads: BTreeMap<String, super::Head> = replica.scan()?.into_iter().map(|h| (h.id.clone(), h)).collect();
    let mut link = replica.link(peer).clone();

    // Pull: the remote's changes since the cursor, in pages; a stale cursor falls back to the full list once.
    let mut cursor = link.cursor.clone();
    let mut full = cursor.is_none();
    let mut theirs: BTreeMap<String, Doc> = BTreeMap::new();
    loop {
        let page = remote.changes(cursor.as_deref(), settings.page_size)?;
        if page.reset {
            if full {
                return Err(SyncError::Remote("reset answered to a read with no cursor".into()));
            }
            report.reset = true;
            full = true;
            cursor = None;
            theirs.clear();
            continue;
        }
        for d in page.items {
            match check_doc(&d, settings) {
                Ok(()) => {
                    theirs.insert(d.id.clone(), d);
                }
                Err(why) => report.refused.push((d.id.clone(), why)),
            }
        }
        let stuck = page.cursor == cursor;
        cursor = page.cursor;
        if !page.more || stuck {
            break;
        }
    }
    if full {
        // A full read: a base for a record the remote no longer lists is void (a reset remote: push it again).
        let gone: Vec<String> = link.bases.keys().filter(|id| !theirs.contains_key(*id)).cloned().collect();
        if !gone.is_empty() && theirs.is_empty() {
            report.full_push = true;
        }
        for id in gone {
            link.bases.remove(&id);
        }
    }

    let ids: BTreeSet<String> = heads.keys().chain(theirs.keys()).cloned().collect();
    let mut pushes: Vec<Push> = Vec::new();
    let mut hand_over: Vec<Doc> = Vec::new();
    for id in ids {
        let l = heads.get(&id);
        let r = theirs.get(&id);
        let base = link.bases.get(&id).cloned();

        if let Some(c) = link.conflicts.get(&id).cloned() {
            let Some(r) = r.filter(|r| r.rev != c.theirs) else { continue };
            let l_unchanged = l.is_some_and(|l| l.rev == c.mine);
            if l_unchanged && r.parent_rev.as_deref() == Some(c.theirs.as_str()) {
                // The other device picked first: its pick is a new rev on its side. First pick wins.
                if apply_or_note(replica, r.clone(), Origin::Remote, &mut report)? {
                    link.conflicts.remove(&id);
                    link.bases.insert(id.clone(), r.rev.clone());
                    report.resolved_there.push(id.clone());
                    report.pulled += 1;
                    save_link(replica, peer, &link);
                }
            } else {
                // The other side moved again without a pick: keep its new version, the conflict stays open.
                link.conflicts.insert(id.clone(), Conflict { theirs: r.rev.clone(), ..c });
                save_link(replica, peer, &link);
                replica.keep(r.clone())?;
            }
            continue;
        }

        let r_rev: Option<String> = match r {
            Some(r) => Some(r.rev.clone()),
            None if !full => base.clone(),
            None => None,
        };
        let l_rev = l.map(|h| h.rev.clone());
        if let Some(p) = link.picked.get(&id).cloned() {
            if l_rev.as_deref() != Some(p.as_str()) {
                // Edited again after the pick: an ordinary edit from here on.
                link.picked.remove(&id);
            } else if let Some(r) = r.filter(|r| r.rev != p && r.parent_rev.is_some() && r.parent_rev == base) {
                // The other device's pick reached the remote first: it wins, ours stays in revs/.
                if apply_or_note(replica, r.clone(), Origin::Remote, &mut report)? {
                    link.picked.remove(&id);
                    link.bases.insert(id.clone(), r.rev.clone());
                    report.resolved_there.push(id.clone());
                    report.pulled += 1;
                }
                continue;
            }
        }
        if l_rev.is_some() && l_rev == r_rev {
            link.picked.remove(&id);
            link.bases.insert(id.clone(), r_rev.unwrap_or_default());
            continue;
        }
        match (l, r) {
            (None, None) => {}
            (None, Some(r)) => {
                if r.deleted {
                    link.bases.insert(id.clone(), r.rev.clone());
                } else if apply_or_note(replica, r.clone(), Origin::Remote, &mut report)? {
                    link.bases.insert(id.clone(), r.rev.clone());
                    report.pulled += 1;
                }
            }
            (Some(l), _) if r_rev.is_none() || r_rev == base => {
                // Only L changed (or the remote never had it): push. A tombstone the remote never had stays here.
                if l.deleted && r_rev.is_none() {
                    continue;
                }
                if let Some(doc) = replica.read(&id)? {
                    pushes.push(Push { doc, expect: r_rev });
                }
            }
            (Some(l), Some(r)) if base.as_deref() == Some(l.rev.as_str()) => {
                // Only R changed: pull (a tombstone moves the file to revs/).
                if apply_or_note(replica, r.clone(), Origin::Remote, &mut report)? {
                    link.bases.insert(id.clone(), r.rev.clone());
                    report.pulled += 1;
                }
            }
            (Some(l), Some(r)) => {
                if l.hash == r.hash() {
                    // The same edit on both sides: converge on R.
                    if apply_or_note(replica, r.clone(), Origin::Remote, &mut report)? {
                        link.bases.insert(id.clone(), r.rev.clone());
                        report.converged += 1;
                    }
                } else {
                    // Both changed (an edit against a delete included): keep both, wait for a pick.
                    link.conflicts.insert(id.clone(), Conflict { mine: l.rev.clone(), theirs: r.rev.clone(), at: now_ms() });
                    save_link(replica, peer, &link);
                    replica.keep(r.clone())?;
                    if let Some(mine) = replica.read(&id)? {
                        hand_over.push(mine);
                    }
                    report.conflicts.push(id.clone());
                }
            }
            (Some(_), None) => {}
        }
    }
    if !hand_over.is_empty() {
        remote.keep(&hand_over)?;
    }

    for chunk in pushes.chunks(settings.page_size.max(1) as usize) {
        let results = remote.push(chunk)?;
        for p in chunk {
            let Some(res) = results.iter().find(|x| x.id == p.doc.id) else {
                report.refused.push((p.doc.id.clone(), "the remote did not answer this item".into()));
                continue;
            };
            match res.state {
                PushState::Accepted => {
                    link.picked.remove(&p.doc.id);
                    link.bases.insert(p.doc.id.clone(), p.doc.rev.clone());
                    report.pushed += 1;
                }
                PushState::Conflict => report.push_conflicts.push(p.doc.id.clone()),
                PushState::Refused => report.refused.push((p.doc.id.clone(), res.reason.clone().unwrap_or_default())),
            }
        }
    }

    link.cursor = cursor;
    link.last_sync = Some(now_ms());
    save_link(replica, peer, &link);
    replica.commit()?;
    Ok(report)
}

fn fresh_id(replica: &dyn Replica, id: &str) -> Result<String> {
    const TRIES: usize = 8;
    const ID_MAX: usize = 200;
    for _ in 0..TRIES {
        let mut b = [0u8; 4];
        getrandom::getrandom(&mut b).map_err(|e| SyncError::Bad(format!("no randomness for a new id: {e}")))?;
        let suffix: String = b.iter().map(|x| format!("{x:02x}")).collect();
        let keep = ID_MAX.saturating_sub(suffix.len() + 1).min(id.len());
        let new = format!("{}-{suffix}", &id[..keep]);
        if safe_id(&new) && replica.read(&new)?.is_none() {
            return Ok(new);
        }
    }
    Err(SyncError::Bad(format!("no free id for a copy of {id}")))
}

fn with_id(values: Option<Value>, id: &str) -> Value {
    let mut m = match values {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    m.insert("id".into(), Value::String(id.to_string()));
    Value::Object(m)
}

/// Resolve the open conflict of `id` on the link to `peer`. The result is a new rev whose parent is this device's head,
/// pushed by the next round like any edit (its base is the other side, so the remote takes it unless it moved again).
/// Answers the new record's id for [`Pick::Both`]. [`SyncError::NotInConflict`] when the conflict is no longer open:
/// the first pick wins.
pub fn resolve(replica: &mut dyn Replica, peer: &str, id: &str, pick: Pick) -> Result<Option<String>> {
    let c = replica.link(peer).conflicts.get(id).cloned().ok_or_else(|| SyncError::NotInConflict(id.to_string()))?;
    let head = replica.read(id)?.ok_or_else(|| SyncError::Bad(format!("record {id} has no head")))?;
    let other = replica.version(id, &c.theirs)?.ok_or_else(|| SyncError::Bad(format!("record {id}: the other side {} is not kept", c.theirs)))?;
    let mut copy = None;
    let values = match &pick {
        Pick::This | Pick::Both => head.values.clone(),
        Pick::Other => other.values.clone(),
        Pick::Fields(fields) => {
            let mut v = with_id(head.values.clone(), id);
            let theirs = other.values.as_ref().and_then(Value::as_object);
            if let Some(m) = v.as_object_mut() {
                for (k, side) in fields {
                    if *side == Side::Other && k != "id" {
                        match theirs.and_then(|t| t.get(k)) {
                            Some(x) => m.insert(k.clone(), x.clone()),
                            None => m.remove(k),
                        };
                    }
                }
            }
            Some(v)
        }
    };
    let doc = Doc::new(id, Some(&head.rev), values);
    replica.apply(doc, Origin::Merge)?;
    if pick == Pick::Both && other.values.is_some() {
        let new_id = fresh_id(replica, id)?;
        let doc = Doc::new(&new_id, None, Some(with_id(other.values.clone(), &new_id)));
        replica.apply(doc, Origin::Merge)?;
        copy = Some(new_id);
    }
    let picked = replica.read(id)?.map(|d| d.rev).unwrap_or_default();
    let link = replica.link(peer);
    link.conflicts.remove(id);
    link.bases.insert(id.to_string(), c.theirs);
    link.picked.insert(id.to_string(), picked);
    replica.commit()?;
    Ok(copy)
}

/// Restore a deleted record: a new rev (child of the tombstone) with the last version before the delete.
pub fn restore(replica: &mut dyn Replica, id: &str) -> Result<Doc> {
    let head = replica.read(id)?.ok_or_else(|| SyncError::Bad(format!("record {id} is unknown")))?;
    if !head.deleted {
        return Err(SyncError::Bad(format!("record {id} is not deleted")));
    }
    let last = head
        .parent_rev
        .as_deref()
        .map(|p| replica.version(id, p))
        .transpose()?
        .flatten()
        .filter(|d| !d.deleted)
        .ok_or_else(|| SyncError::Bad(format!("record {id}: the version before the delete is not kept")))?;
    let doc = Doc::new(id, Some(&head.rev), last.values);
    replica.apply(doc.clone(), Origin::Restore)?;
    replica.commit()?;
    Ok(doc)
}

/// The deleted records of a replica with their last version before the delete (the list Restore works from).
pub fn deleted(replica: &mut dyn Replica) -> Result<Vec<Doc>> {
    let mut out = Vec::new();
    for h in replica.scan()?.into_iter().filter(|h| h.deleted) {
        if let Some(p) = &h.parent_rev {
            if let Some(d) = replica.version(&h.id, p)?.filter(|d| !d.deleted) {
                out.push(d);
            }
        }
    }
    Ok(out)
}
