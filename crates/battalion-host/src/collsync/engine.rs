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
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// What one round did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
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

/// Where a round is (MOD-SYNC-2). A round is a few resumable steps, each at most one call on the remote, so a module version can
/// be swapped between two of them and the next version continues from the [`Round`] journal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Nothing done yet: the next step scans this replica and reads the first page.
    #[default]
    Start,
    /// Reading the remote's change pages, one per step.
    Pull,
    /// The decision table over every record (local writes, no remote call).
    Decide,
    /// Handing this side of new conflicts to the remote.
    Keep,
    /// Pushing, one page of pushes per step.
    Push,
    /// Saving the cursor and the link.
    Finish,
}

/// The round journal: everything a round in flight knows that is not on disk yet. It is what the `sync.` module hands to the
/// next version in the middle of a round (and keeps as its slot state). The link changes of the round live here and reach the
/// disk only in [`Phase::Finish`], exactly like a round done in one go, so a journal that is dropped (an error, a stale one)
/// leaves the disk as a cut round leaves it: restartable.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Round {
    pub peer: String,
    pub phase: Phase,
    /// This replica's heads after the scan of the first step (the decision table works on these, as a one-go round does).
    pub heads: BTreeMap<String, super::Head>,
    /// The link to `peer` as this round changes it.
    pub link: LinkState,
    /// The remote's cursor after the last page read.
    pub cursor: Option<String>,
    /// This round reads the full list (no cursor, or the cursor was too old).
    pub full: bool,
    /// The remote's changes read so far.
    pub theirs: BTreeMap<String, Doc>,
    /// Pushes not sent yet (a page sent and answered is removed in the same step).
    pub pushes: Vec<Push>,
    /// This side of new conflicts, not handed to the remote yet.
    pub hand_over: Vec<Doc>,
    pub report: Report,
    /// Steps taken so far.
    pub steps: u32,
}

impl Round {
    pub fn new(peer: &str) -> Round {
        Round { peer: peer.to_string(), ..Round::default() }
    }
}

/// One round of two-way sync between `replica` (this device) and `remote`, for the link to `peer`: every step of a [`Round`]
/// in one go.
pub fn sync(replica: &mut dyn Replica, remote: &dyn Remote, peer: &str, settings: &Settings) -> Result<Report> {
    let mut round = Round::new(peer);
    loop {
        if let Some(report) = step(replica, remote, &mut round, settings)? {
            return Ok(report);
        }
    }
}

/// One step of `round` (MOD-SYNC-2): `Some(report)` when the round is done. An `Err` ends the round; the caller drops the
/// journal and the next round starts over from the disk (which is consistent at every step boundary).
pub fn step(replica: &mut dyn Replica, remote: &dyn Remote, round: &mut Round, settings: &Settings) -> Result<Option<Report>> {
    round.steps = round.steps.saturating_add(1);
    let peer = round.peer.clone();
    if round.phase == Phase::Start {
        if !settings.enabled {
            round.report.disabled = true;
            return Ok(Some(round.report.clone()));
        }
        if !safe_id(&peer) {
            return Err(SyncError::Bad(format!("peer id {peer:?} is not a safe name")));
        }
        round.heads = replica.scan()?.into_iter().map(|h| (h.id.clone(), h)).collect();
        round.link = replica.link(&peer).clone();
        round.cursor = round.link.cursor.clone();
        round.full = round.cursor.is_none();
        round.phase = Phase::Pull;
    }
    // A journal read back has lost each head's id (it is the map key, never written twice).
    for (id, h) in round.heads.iter_mut() {
        if h.id.is_empty() {
            h.id = id.clone();
        }
    }
    match round.phase {
        Phase::Start => unreachable!("handled above"),
        Phase::Pull => pull_page(remote, round, settings)?,
        Phase::Decide => decide(replica, round, &peer)?,
        Phase::Keep => {
            if !round.hand_over.is_empty() {
                remote.keep(&round.hand_over)?;
            }
            round.hand_over.clear();
            round.phase = if round.pushes.is_empty() { Phase::Finish } else { Phase::Push };
        }
        Phase::Push => push_page(remote, round, settings)?,
        Phase::Finish => {
            round.link.cursor = round.cursor.clone();
            round.link.last_sync = Some(now_ms());
            save_link(replica, &peer, &round.link);
            replica.commit()?;
            return Ok(Some(round.report.clone()));
        }
    }
    Ok(None)
}

/// Pull: one page of the remote's changes since the cursor; a stale cursor falls back to the full list once.
fn pull_page(remote: &dyn Remote, round: &mut Round, settings: &Settings) -> Result<()> {
    let page = remote.changes(round.cursor.as_deref(), settings.page_size)?;
    if page.reset {
        if round.full {
            return Err(SyncError::Remote("reset answered to a read with no cursor".into()));
        }
        round.report.reset = true;
        round.full = true;
        round.cursor = None;
        round.theirs.clear();
        return Ok(());
    }
    for d in page.items {
        match check_doc(&d, settings) {
            Ok(()) => {
                round.theirs.insert(d.id.clone(), d);
            }
            Err(why) => round.report.refused.push((d.id.clone(), why)),
        }
    }
    let stuck = page.cursor == round.cursor;
    round.cursor = page.cursor;
    if !page.more || stuck {
        round.phase = Phase::Decide;
    }
    Ok(())
}

/// The decision table over every record (module note). Local writes only; the pushes and the conflict sides to hand over are
/// left in the journal for the next steps.
fn decide(replica: &mut dyn Replica, round: &mut Round, peer: &str) -> Result<()> {
    let heads = std::mem::take(&mut round.heads);
    let theirs = std::mem::take(&mut round.theirs);
    let full = round.full;
    let report = &mut round.report;
    let link = &mut round.link;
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
                if apply_or_note(replica, r.clone(), Origin::Remote, report)? {
                    link.conflicts.remove(&id);
                    link.bases.insert(id.clone(), r.rev.clone());
                    report.resolved_there.push(id.clone());
                    report.pulled += 1;
                    save_link(replica, peer, link);
                }
            } else {
                // The other side moved again without a pick: keep its new version, the conflict stays open.
                link.conflicts.insert(id.clone(), Conflict { theirs: r.rev.clone(), ..c });
                save_link(replica, peer, link);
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
                if apply_or_note(replica, r.clone(), Origin::Remote, report)? {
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
                } else if apply_or_note(replica, r.clone(), Origin::Remote, report)? {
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
                if apply_or_note(replica, r.clone(), Origin::Remote, report)? {
                    link.bases.insert(id.clone(), r.rev.clone());
                    report.pulled += 1;
                }
            }
            (Some(l), Some(r)) => {
                if l.hash == r.hash() {
                    // The same edit on both sides: converge on R.
                    if apply_or_note(replica, r.clone(), Origin::Remote, report)? {
                        link.bases.insert(id.clone(), r.rev.clone());
                        report.converged += 1;
                    }
                } else {
                    // Both changed (an edit against a delete included): keep both, wait for a pick.
                    link.conflicts.insert(id.clone(), Conflict { mine: l.rev.clone(), theirs: r.rev.clone(), at: now_ms() });
                    save_link(replica, peer, link);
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
    round.pushes = pushes;
    round.hand_over = hand_over;
    round.phase = if !round.hand_over.is_empty() {
        Phase::Keep
    } else if !round.pushes.is_empty() {
        Phase::Push
    } else {
        Phase::Finish
    };
    Ok(())
}

/// Push: one page of the pushes; the answers update the journal's link in the same step, so a page is never sent twice by a
/// resumed round (and one sent again after a lost answer is accepted as the same rev, nothing written).
fn push_page(remote: &dyn Remote, round: &mut Round, settings: &Settings) -> Result<()> {
    let n = (settings.page_size.max(1) as usize).min(round.pushes.len());
    let chunk: Vec<Push> = round.pushes[..n].to_vec();
    if !chunk.is_empty() {
        let results = remote.push(&chunk)?;
        for p in &chunk {
            let Some(res) = results.iter().find(|x| x.id == p.doc.id) else {
                round.report.refused.push((p.doc.id.clone(), "the remote did not answer this item".into()));
                continue;
            };
            match res.state {
                PushState::Accepted => {
                    round.link.picked.remove(&p.doc.id);
                    round.link.bases.insert(p.doc.id.clone(), p.doc.rev.clone());
                    round.report.pushed += 1;
                }
                PushState::Conflict => round.report.push_conflicts.push(p.doc.id.clone()),
                PushState::Refused => round.report.refused.push((p.doc.id.clone(), res.reason.clone().unwrap_or_default())),
            }
        }
    }
    round.pushes.drain(..n);
    if round.pushes.is_empty() {
        round.phase = Phase::Finish;
    }
    Ok(())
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
