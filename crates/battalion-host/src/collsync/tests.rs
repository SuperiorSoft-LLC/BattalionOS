// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-3 tests: every row of the decision table on the memory implementations, the file replica's atomicity,
//! the trimming invariants, convergence, conflicts and their picks, deletes and Restore, the receive checks.

use super::*;
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::BTreeMap;

const PC: &str = "pc-1";

fn rec(id: &str, title: &str) -> Value {
    json!({ "id": id, "title": title, "updatedAt": format!("2026-12-09T10:00:{:02}Z", now_ms() % 60) })
}

fn title(v: &Value) -> &str {
    v["title"].as_str().unwrap_or("")
}

fn phone() -> MemReplica {
    MemReplica::new(Settings::default())
}

fn pc() -> MemRemote {
    MemRemote::new(Settings::default())
}

/// One record created on the phone and synced: both sides agree, base recorded.
fn synced_one(id: &str) -> (MemReplica, MemRemote) {
    let (mut p, r) = (phone(), pc());
    p.records.insert(id.into(), rec(id, "first"));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pushed, 1);
    (p, r)
}

fn base(p: &mut MemReplica, id: &str) -> Option<String> {
    p.link(PC).bases.get(id).cloned()
}

// ---- revisions -------------------------------------------------------------------------------------------------------

#[test]
fn rev_is_deterministic_ignores_updated_at_and_counts_generations() {
    let a = json!({"id": "x", "b": 1, "a": {"z": 1, "y": [1, {"q": 2, "p": 3}]}, "updatedAt": "1"});
    let b = json!({"a": {"y": [1, {"p": 3, "q": 2}], "z": 1}, "updatedAt": "2", "id": "x", "b": 1});
    assert_eq!(canonical_json(&versioned_values(Some(&a))), canonical_json(&versioned_values(Some(&b))));
    let r1 = make_rev(None, false, Some(&a));
    assert_eq!(r1, make_rev(None, false, Some(&b)), "the same record, keys in another order and another updatedAt");
    assert!(r1.starts_with("1-") && r1.len() == 2 + 16, "{r1}");
    let r2 = make_rev(Some(&r1), false, Some(&a));
    assert!(r2.starts_with("2-"));
    assert_ne!(r2, r1, "parentRev is part of the rev");
    let t = make_rev(Some(&r2), true, None);
    assert!(t.starts_with("3-"));
    assert_eq!(generation(&t), Some(3));
    assert_eq!(generation("0-0123456789abcdef"), None);
    assert_eq!(generation("1-0123"), None);
    assert_eq!(content_hash(false, Some(&a)), content_hash(false, Some(&b)));
    assert_ne!(content_hash(false, Some(&a)), content_hash(true, None));
}

#[test]
fn receive_checks_section_3_6() {
    let s = Settings { max_record_bytes: 64, ..Settings::default() };
    let ok = Doc::new("a", None, Some(json!({"id": "a"})));
    assert!(check_doc(&ok, &s).is_ok());
    // not an object
    let mut d = ok.clone();
    d.values = Some(json!([1]));
    d.rev = make_rev(None, false, d.values.as_ref());
    assert!(check_doc(&d, &s).unwrap_err().contains("not a JSON object"));
    // id field is not the file name
    let d = Doc::new("a", None, Some(json!({"id": "b"})));
    assert!(check_doc(&d, &s).unwrap_err().contains("file name"));
    let d = Doc::new("a", None, Some(json!({"title": "no id"})));
    assert!(check_doc(&d, &s).is_err());
    // too large
    let d = Doc::new("a", None, Some(json!({"id": "a", "body": "x".repeat(100)})));
    assert!(check_doc(&d, &s).unwrap_err().contains("maxRecordBytes"));
    // unsafe ids
    for bad in ["../a", ".a", "a/b", "", "a b"] {
        let d = Doc::new(bad, None, Some(json!({"id": bad})));
        assert!(check_doc(&d, &s).is_err(), "{bad:?}");
    }
    // a rev that does not match the content
    let mut d = ok.clone();
    d.values = Some(json!({"id": "a", "x": 1}));
    assert!(check_doc(&d, &s).unwrap_err().contains("does not match"));
    // a tombstone carries no values
    let mut t = Doc::new("a", Some(&ok.rev), None);
    assert!(check_doc(&t, &s).is_ok());
    t.values = Some(json!({"id": "a"}));
    assert!(check_doc(&t, &s).is_err());
    // no crud field rules: any object with a matching id passes
    let d = Doc::new("a", None, Some(json!({"id": "a", "start": "not a date", "x": null})));
    assert!(check_doc(&d, &s).is_ok());
}

#[test]
fn settings_defaults_and_os_json() {
    let s = Settings::default();
    assert!(s.enabled);
    assert_eq!((s.max_record_bytes, s.max_records_per_collection, s.page_size), (256 * 1024, 20_000, 200));
    assert_eq!((s.journal_keep, s.scan_debounce_ms, s.max_revisions), (10_000, 2_000, 20));
    let dir = tempfile::tempdir().unwrap();
    let paths = crate::paths::Paths::new(dir.path());
    std::fs::create_dir_all(paths.os_json().parent().unwrap()).unwrap();
    std::fs::write(paths.os_json(), r#"{"sync":{"enabled":false,"maxRevisions":5}}"#).unwrap();
    let s = Settings::load(&paths);
    assert!(!s.enabled);
    assert_eq!(s.max_revisions, 5);
    assert_eq!(s.page_size, 200);
}

#[test]
fn the_off_switch_runs_nothing() {
    let (mut p, r) = (phone(), pc());
    p.records.insert("a".into(), rec("a", "x"));
    let rep = sync(&mut p, &r, PC, &Settings { enabled: false, ..Settings::default() }).unwrap();
    assert!(rep.disabled);
    assert!(r.heads().is_empty());
}

// ---- the decision table ------------------------------------------------------------------------------------------------

#[test]
fn row_l_equals_r_records_the_base() {
    let (mut p, r) = synced_one("a");
    let head = p.heads()["a"].rev.clone();
    assert_eq!(r.head("a").unwrap().rev, head);
    assert_eq!(base(&mut p, "a").as_deref(), Some(head.as_str()));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!((rep.pushed, rep.pulled, rep.converged, rep.conflicts.len()), (0, 0, 0, 0));
    assert_eq!(base(&mut p, "a").as_deref(), Some(head.as_str()));
}

#[test]
fn row_only_l_changed_pushes_with_expect_base() {
    let (mut p, r) = synced_one("a");
    let b = base(&mut p, "a").unwrap();
    p.records.insert("a".into(), rec("a", "edited here"));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pushed, 1);
    let head = r.head("a").unwrap();
    assert_eq!(head.parent_rev.as_deref(), Some(b.as_str()));
    assert_eq!(title(head.values.as_ref().unwrap()), "edited here");
    assert_eq!(base(&mut p, "a"), Some(head.rev));
}

/// A remote that makes its own edit of `id` just before it takes the first push (it moved between the read and the push).
struct Racing<'a> {
    inner: &'a MemRemote,
    id: &'static str,
    done: Cell<bool>,
}

impl Remote for Racing<'_> {
    fn changes(&self, cursor: Option<&str>, limit: u32) -> Result<Changes> {
        self.inner.changes(cursor, limit)
    }
    fn push(&self, items: &[Push]) -> Result<Vec<PushResult>> {
        if !self.done.replace(true) {
            self.inner.edit(self.id, Some(rec(self.id, "moved on the pc")));
        }
        self.inner.push(items)
    }
    fn keep(&self, docs: &[Doc]) -> Result<()> {
        self.inner.keep(docs)
    }
}

#[test]
fn row_only_l_changed_refused_when_the_remote_moved_then_conflict_next_round() {
    let (mut p, r) = synced_one("a");
    p.records.insert("a".into(), rec("a", "edited here"));
    let racing = Racing { inner: &r, id: "a", done: Cell::new(false) };
    let rep = sync(&mut p, &racing, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pushed, 0);
    assert_eq!(rep.push_conflicts, vec!["a".to_string()]);
    assert_eq!(title(r.head("a").unwrap().values.as_ref().unwrap()), "moved on the pc", "the push wrote nothing");
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.conflicts, vec!["a".to_string()]);
}

#[test]
fn row_only_r_changed_pulls() {
    let (mut p, r) = synced_one("a");
    let d = r.edit("a", Some(rec("a", "edited on the pc")));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pulled, 1);
    assert_eq!(title(&p.records["a"]), "edited on the pc");
    assert_eq!(p.heads()["a"].rev, d.rev);
    assert_eq!(base(&mut p, "a"), Some(d.rev));
}

#[test]
fn row_both_changed_same_content_converges() {
    let (mut p, r) = synced_one("a");
    // The same edit on both sides, saved at different times (updatedAt differs).
    let mut mine = rec("a", "same edit");
    mine["updatedAt"] = json!("2026-12-09T11:00:00Z");
    let mut theirs = rec("a", "same edit");
    theirs["updatedAt"] = json!("2026-12-09T11:05:00Z");
    p.records.insert("a".into(), mine);
    let d = r.edit("a", Some(theirs));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    // Same parent, same content: the same rev on both devices, so L == R.
    assert_eq!(p.heads()["a"].rev, d.rev);
    assert!(rep.conflicts.is_empty());
    assert_eq!(base(&mut p, "a"), Some(d.rev.clone()));

    // Same content from different parents (each side edited twice): content hashes match, converge on R.
    p.records.insert("a".into(), rec("a", "step 1"));
    p.scan().unwrap();
    p.records.insert("a".into(), rec("a", "final"));
    r.edit("a", Some(rec("a", "final")));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.converged, 1);
    assert!(rep.conflicts.is_empty());
    assert_eq!(p.heads()["a"].rev, r.head("a").unwrap().rev);
}

#[test]
fn row_both_changed_different_is_a_conflict_that_keeps_both_sides_on_both_devices() {
    let (mut p, r) = synced_one("a");
    p.records.insert("a".into(), rec("a", "phone version"));
    let theirs = r.edit("a", Some(rec("a", "pc version")));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.conflicts, vec!["a".to_string()]);
    let mine = p.heads()["a"].rev.clone();
    // Nothing overwritten: each device keeps its own head.
    assert_eq!(title(&p.records["a"]), "phone version");
    assert_eq!(r.head("a").unwrap().rev, theirs.rev);
    // Both sides kept on both devices.
    assert_eq!(p.version("a", &theirs.rev).unwrap().unwrap(), theirs);
    assert!(r.kept("a", &mine).is_some(), "the phone handed its side to the pc");
    let c = p.link(PC).conflicts["a"].clone();
    assert_eq!((c.mine.as_str(), c.theirs.as_str()), (mine.as_str(), theirs.rev.as_str()));
    // A further round changes nothing until a pick.
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!((rep.pushed, rep.pulled, rep.conflicts.len()), (0, 0, 0));
    assert_eq!(title(&p.records["a"]), "phone version");
}

#[test]
fn row_l_only_no_base_pushes_a_create() {
    let (mut p, r) = (phone(), pc());
    p.records.insert("a".into(), rec("a", "new"));
    p.records.insert("b".into(), rec("b", "new"));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pushed, 2);
    assert_eq!(r.heads().len(), 2);
    assert!(r.head("a").unwrap().parent_rev.is_none());
}

#[test]
fn row_r_only_no_base_pulls_a_create() {
    let (mut p, r) = (phone(), pc());
    let d = r.edit("a", Some(rec("a", "from the pc")));
    r.edit("gone", Some(rec("gone", "x")));
    let t = r.edit("gone", None);
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pulled, 1);
    assert_eq!(title(&p.records["a"]), "from the pc");
    assert_eq!(p.heads()["a"].rev, d.rev);
    // A tombstone of a record this device never had creates nothing, only the base.
    assert!(!p.records.contains_key("gone") && !p.heads().contains_key("gone"));
    assert_eq!(base(&mut p, "gone"), Some(t.rev));
}

#[test]
fn row_l_live_unchanged_r_tombstone_applies_the_delete_and_keeps_the_last_version() {
    let (mut p, r) = synced_one("a");
    let last = p.read("a").unwrap().unwrap();
    let t = r.edit("a", None);
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pulled, 1);
    assert!(!p.records.contains_key("a"), "the record is gone for apps");
    let h = &p.heads()["a"];
    assert!(h.deleted);
    assert_eq!(h.rev, t.rev);
    assert_eq!(p.version("a", &last.rev).unwrap().unwrap(), last, "the last version is kept in revs");
    assert_eq!(deleted(&mut p).unwrap(), vec![last]);
}

#[test]
fn row_l_changed_r_tombstone_is_a_conflict() {
    let (mut p, r) = synced_one("a");
    p.records.insert("a".into(), rec("a", "edited here"));
    let t = r.edit("a", None);
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.conflicts, vec!["a".to_string()]);
    assert_eq!(title(&p.records["a"]), "edited here", "an edit is never lost to a delete");
    assert_eq!(p.link(PC).conflicts["a"].theirs, t.rev);
    // The reverse: deleted here, changed there.
    let (mut p, r) = synced_one("b");
    p.records.remove("b");
    r.edit("b", Some(rec("b", "edited on the pc")));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.conflicts, vec!["b".to_string()]);
}

#[test]
fn row_empty_remote_is_a_full_push_and_deletes_nothing_here() {
    let (mut p, _old) = synced_one("a");
    p.records.insert("b".into(), rec("b", "second"));
    sync(&mut p, &_old, PC, &Settings::default()).unwrap();
    _old.edit("a", Some(rec("a", "bump")));
    _old.edit("a", Some(rec("a", "bump 2")));
    sync(&mut p, &_old, PC, &Settings::default()).unwrap();
    assert!(p.link(PC).cursor.is_some());
    // The PC was reset: an empty collection whose journal is behind our cursor.
    let fresh = pc();
    let rep = sync(&mut p, &fresh, PC, &Settings::default()).unwrap();
    assert!(rep.reset && rep.full_push, "{rep:?}");
    assert_eq!(rep.pushed, 2);
    assert_eq!(p.records.len(), 2, "nothing deleted on the phone");
    assert_eq!(fresh.heads().len(), 2);
    assert_eq!(fresh.head("a").unwrap().rev, p.heads()["a"].rev);
}

#[test]
fn a_local_delete_travels_as_a_tombstone() {
    let (mut p, r) = synced_one("a");
    p.records.remove("a");
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pushed, 1);
    assert!(r.head("a").unwrap().deleted);
}

#[test]
fn pull_pages_and_a_stale_cursor_resets() {
    let s = Settings { page_size: 2, journal_keep: 3, ..Settings::default() };
    let (mut p, r) = (MemReplica::new(s.clone()), MemRemote::new(s.clone()));
    for i in 0..5 {
        r.edit(&format!("r{i}"), Some(rec(&format!("r{i}"), "x")));
    }
    let rep = sync(&mut p, &r, PC, &s).unwrap();
    assert_eq!(rep.pulled, 5, "five records over three pages");
    for i in 0..5 {
        r.edit(&format!("r{i}"), Some(rec(&format!("r{i}"), "y")));
    }
    // The journal kept 3 lines: our cursor is older than that.
    let rep = sync(&mut p, &r, PC, &s).unwrap();
    assert!(rep.reset);
    assert_eq!(rep.pulled, 5);
    assert!(p.records.values().all(|v| title(v) == "y"));
}

#[test]
fn push_answers_each_item_and_is_idempotent() {
    let r = MemRemote::new(Settings { max_record_bytes: 80, ..Settings::default() });
    let good = Doc::new("a", None, Some(json!({"id": "a"})));
    let big = Doc::new("b", None, Some(json!({"id": "b", "body": "x".repeat(200)})));
    let res = r.push(&[Push { doc: big, expect: None }, Push { doc: good.clone(), expect: None }]).unwrap();
    assert_eq!(res[0].state, PushState::Refused);
    assert!(res[0].reason.as_deref().unwrap().contains("maxRecordBytes"));
    assert_eq!(res[1].state, PushState::Accepted, "one bad record never blocks the rest");
    let seq = r.changes(None, 100).unwrap().cursor;
    // The same (id, rev) again: accepted, nothing written.
    let res = r.push(&[Push { doc: good.clone(), expect: None }]).unwrap();
    assert_eq!(res[0].state, PushState::Accepted);
    assert_eq!(r.changes(None, 100).unwrap().cursor, seq);
    // Even after the head moved on, an older accepted rev is still accepted (a retry of a lost answer).
    let next = Doc::new("a", Some(&good.rev), Some(json!({"id": "a", "n": 2})));
    assert_eq!(r.push(&[Push { doc: next.clone(), expect: Some(good.rev.clone()) }]).unwrap()[0].state, PushState::Accepted);
    assert_eq!(r.push(&[Push { doc: good.clone(), expect: None }]).unwrap()[0].state, PushState::Accepted);
    assert_eq!(r.head("a").unwrap().rev, next.rev);
    // A wrong expect is a conflict with the head named.
    let other = Doc::new("a", Some(&good.rev), Some(json!({"id": "a", "n": 3})));
    let res = r.push(&[Push { doc: other, expect: Some(good.rev.clone()) }]).unwrap();
    assert_eq!((res[0].state, res[0].head.clone()), (PushState::Conflict, Some(next.rev)));
}

#[test]
fn engine_reports_per_item_refusals() {
    let (mut p, r) = (phone(), MemRemote::new(Settings { max_record_bytes: 100, ..Settings::default() }));
    p.records.insert("small".into(), rec("small", "x"));
    let mut big = rec("big", "x");
    big["body"] = json!("y".repeat(300));
    p.records.insert("big".into(), big);
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pushed, 1);
    assert_eq!(rep.refused.len(), 1);
    assert_eq!(rep.refused[0].0, "big");
    assert!(r.head("small").is_some() && r.head("big").is_none());
}

// ---- convergence -------------------------------------------------------------------------------------------------------

#[test]
fn two_phones_converge_through_the_pc_on_the_same_edit() {
    let r = pc();
    let (mut a, mut b) = (phone(), phone());
    a.records.insert("e".into(), rec("e", "start"));
    sync(&mut a, &r, "pc", &Settings::default()).unwrap();
    sync(&mut b, &r, "pc", &Settings::default()).unwrap();
    assert_eq!(b.heads()["e"].rev, a.heads()["e"].rev);
    // Both phones make the same edit offline, at different times.
    let mut ea = rec("e", "moved to 3pm");
    ea["updatedAt"] = json!("1");
    let mut eb = rec("e", "moved to 3pm");
    eb["updatedAt"] = json!("2");
    a.records.insert("e".into(), ea);
    b.records.insert("e".into(), eb);
    let ra = sync(&mut a, &r, "pc", &Settings::default()).unwrap();
    let rb = sync(&mut b, &r, "pc", &Settings::default()).unwrap();
    assert!(ra.conflicts.is_empty() && rb.conflicts.is_empty() && rb.push_conflicts.is_empty(), "{ra:?} {rb:?}");
    sync(&mut a, &r, "pc", &Settings::default()).unwrap();
    let rev = r.head("e").unwrap().rev;
    assert_eq!(a.heads()["e"].rev, rev);
    assert_eq!(b.heads()["e"].rev, rev);
}

// ---- conflict picks ----------------------------------------------------------------------------------------------------

fn conflicted() -> (MemReplica, MemRemote, Doc) {
    let (mut p, r) = synced_one("a");
    let mut mine = rec("a", "phone version");
    mine["phoneOnly"] = json!(1);
    mine["color"] = json!("red");
    p.records.insert("a".into(), mine);
    let mut theirs = rec("a", "pc version");
    theirs["color"] = json!("blue");
    let d = r.edit("a", Some(theirs));
    assert_eq!(sync(&mut p, &r, PC, &Settings::default()).unwrap().conflicts.len(), 1);
    (p, r, d)
}

#[test]
fn pick_this_keeps_mine_and_pushes_it() {
    let (mut p, r, theirs) = conflicted();
    let mine = p.heads()["a"].rev.clone();
    assert_eq!(resolve(&mut p, PC, "a", Pick::This).unwrap(), None);
    assert!(p.link(PC).conflicts.is_empty());
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pushed, 1);
    let head = r.head("a").unwrap();
    assert_eq!(title(head.values.as_ref().unwrap()), "phone version");
    assert_eq!(head.parent_rev.as_deref(), Some(mine.as_str()), "the pick is a child of this device's head");
    assert!(r.kept("a", &theirs.rev).is_some(), "the losing side stays kept");
    // First pick wins: a second pick is refused.
    assert!(matches!(resolve(&mut p, PC, "a", Pick::Other), Err(SyncError::NotInConflict(_))));
}

#[test]
fn pick_other_takes_the_pc_version() {
    let (mut p, r, _) = conflicted();
    resolve(&mut p, PC, "a", Pick::Other).unwrap();
    assert_eq!(title(&p.records["a"]), "pc version");
    sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(title(r.head("a").unwrap().values.as_ref().unwrap()), "pc version");
    assert_eq!(r.head("a").unwrap().rev, p.heads()["a"].rev);
}

#[test]
fn pick_both_makes_a_new_record_for_the_other_side() {
    let (mut p, r, _) = conflicted();
    let new_id = resolve(&mut p, PC, "a", Pick::Both).unwrap().unwrap();
    assert!(new_id.starts_with("a-") && safe_id(&new_id));
    assert_eq!(title(&p.records["a"]), "phone version");
    assert_eq!(title(&p.records[&new_id]), "pc version");
    assert_eq!(p.records[&new_id]["id"], json!(new_id));
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pushed, 2);
    assert_eq!(title(r.head(&new_id).unwrap().values.as_ref().unwrap()), "pc version");
}

#[test]
fn pick_per_field() {
    let (mut p, r, _) = conflicted();
    let fields = [("color".to_string(), Side::Other), ("phoneOnly".to_string(), Side::Other), ("title".to_string(), Side::This)].into_iter().collect();
    resolve(&mut p, PC, "a", Pick::Fields(fields)).unwrap();
    let v = &p.records["a"];
    assert_eq!((title(v), v["color"].as_str()), ("phone version", Some("blue")));
    assert!(v.get("phoneOnly").is_none(), "the other side has no such field");
    sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(r.head("a").unwrap().values.as_ref().unwrap()["color"], json!("blue"));
}

#[test]
fn a_pick_made_on_the_other_device_first_wins() {
    // The PC picks first (its pick is a new rev on its head) before this phone picks.
    let (mut p, r, theirs) = conflicted();
    let pick = Doc::new("a", Some(&theirs.rev), Some(rec("a", "picked on the pc")));
    r.push(&[Push { doc: pick.clone(), expect: Some(theirs.rev.clone()) }]).unwrap();
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.resolved_there, vec!["a".to_string()]);
    assert!(p.link(PC).conflicts.is_empty());
    assert_eq!(title(&p.records["a"]), "picked on the pc");
    assert!(matches!(resolve(&mut p, PC, "a", Pick::This), Err(SyncError::NotInConflict(_))));

    // Both pick, the PC's reaches the hub first: the phone's pick loses and stays in revs.
    let (mut p, r, theirs) = conflicted();
    resolve(&mut p, PC, "a", Pick::This).unwrap();
    let mine = p.heads()["a"].rev.clone();
    let pick = Doc::new("a", Some(&theirs.rev), Some(rec("a", "picked on the pc")));
    r.push(&[Push { doc: pick.clone(), expect: Some(theirs.rev.clone()) }]).unwrap();
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.resolved_there, vec!["a".to_string()], "{rep:?}");
    assert!(rep.conflicts.is_empty());
    assert_eq!(p.heads()["a"].rev, pick.rev);
    assert!(p.version("a", &mine).unwrap().is_some());
}

// ---- deletes and Restore ---------------------------------------------------------------------------------------------

#[test]
fn restore_makes_a_new_rev_with_the_last_values() {
    let (mut p, r) = synced_one("a");
    let last = p.read("a").unwrap().unwrap();
    r.edit("a", None);
    sync(&mut p, &r, PC, &Settings::default()).unwrap();
    let t = p.heads()["a"].rev.clone();
    let doc = restore(&mut p, "a").unwrap();
    assert_eq!(doc.parent_rev.as_deref(), Some(t.as_str()));
    assert_eq!(doc.values, last.values);
    assert_eq!(p.records["a"], last.values.clone().unwrap());
    let rep = sync(&mut p, &r, PC, &Settings::default()).unwrap();
    assert_eq!(rep.pushed, 1);
    assert!(!r.head("a").unwrap().deleted);
    assert!(restore(&mut p, "a").is_err(), "not deleted any more");
}

// ---- trimming ------------------------------------------------------------------------------------------------------------

#[test]
fn trimming_keeps_at_most_max_revisions_and_never_a_protected_version() {
    let s = Settings { max_revisions: 3, ..Settings::default() };
    let (mut p, r) = (MemReplica::new(s.clone()), MemRemote::new(s.clone()));
    for i in 0..10 {
        p.records.insert("a".into(), rec("a", &format!("v{i}")));
        p.scan().unwrap();
    }
    let vs = p.versions("a");
    assert_eq!(vs.len(), 3, "the head and the two newest before it");
    assert!(vs.iter().any(|v| v.doc.rev == p.heads()["a"].rev), "the head is never trimmed");
    assert!(vs.iter().any(|v| title(v.doc.values.as_ref().unwrap()) == "v7"));

    // An open conflict side survives many later edits.
    sync(&mut p, &r, PC, &s).unwrap();
    p.records.insert("a".into(), rec("a", "mine"));
    r.edit("a", Some(rec("a", "theirs")));
    sync(&mut p, &r, PC, &s).unwrap();
    let c = p.link(PC).conflicts["a"].clone();
    for i in 0..10 {
        p.records.insert("a".into(), rec("a", &format!("after {i}")));
        p.scan().unwrap();
    }
    let revs: Vec<String> = p.versions("a").into_iter().map(|v| v.doc.rev).collect();
    assert!(revs.contains(&c.mine) && revs.contains(&c.theirs), "conflict sides kept: {revs:?}");
    assert!(revs.len() <= 3 + 2);

    // The last version before a delete survives too.
    let (mut p, _r) = (MemReplica::new(s.clone()), ());
    p.records.insert("d".into(), rec("d", "keep me"));
    p.scan().unwrap();
    let last = p.heads()["d"].rev.clone();
    p.records.remove("d");
    p.scan().unwrap();
    for i in 0..6 {
        // other records churn; this one's versions must stay
        p.records.insert("x".into(), rec("x", &format!("{i}")));
        p.scan().unwrap();
    }
    assert!(p.version("d", &last).unwrap().is_some());
    assert!(restore(&mut p, "d").is_ok());

    // 0 keeps everything.
    let mut p = MemReplica::new(Settings { max_revisions: 0, ..Settings::default() });
    for i in 0..30 {
        p.records.insert("a".into(), rec("a", &format!("v{i}")));
        p.scan().unwrap();
    }
    assert_eq!(p.versions("a").len(), 30);
}

// ---- the file replica ---------------------------------------------------------------------------------------------------

struct Disk {
    _dir: tempfile::TempDir,
    records: std::path::PathBuf,
    sync: std::path::PathBuf,
}

fn disk() -> Disk {
    let dir = tempfile::tempdir().unwrap();
    let records = dir.path().join("files").join("Collections").join("events").join("records");
    let sync = dir.path().join("home").join("sync");
    Disk { records, sync, _dir: dir }
}

fn open(d: &Disk, journal: bool) -> FileReplica {
    FileReplica::open(&d.records, &d.sync, "events", Settings::default(), journal).unwrap()
}

fn write_record(d: &Disk, id: &str, v: &Value) {
    std::fs::create_dir_all(&d.records).unwrap();
    std::fs::write(d.records.join(format!("{id}.json")), serde_json::to_vec_pretty(v).unwrap()).unwrap();
}

fn temp_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(temp_files(&p));
            } else if p.to_string_lossy().ends_with(".tmp") {
                out.push(p);
            }
        }
    }
    out
}

#[test]
fn file_replica_syncs_and_persists_its_bookkeeping_outside_the_records() {
    let d = disk();
    let r = pc();
    let mut f = open(&d, false);
    write_record(&d, "a", &rec("a", "on disk"));
    r.edit("b", Some(rec("b", "from the pc")));
    let rep = sync(&mut f, &r, PC, &Settings::default()).unwrap();
    assert_eq!((rep.pushed, rep.pulled), (1, 1));
    let b: Value = serde_json::from_slice(&std::fs::read(d.records.join("b.json")).unwrap()).unwrap();
    assert_eq!(title(&b), "from the pc");
    // The bookkeeping layout of section 3.1, nothing extra in the records folder.
    let coll = d.sync.join("collections").join("events");
    assert!(coll.join("heads.json").is_file());
    assert!(coll.join("revs").join("a").join(format!("{}.json", f.heads()["a"].rev)).is_file());
    assert!(d.sync.join("peers").join(PC).join("events.json").is_file());
    let names: Vec<String> = std::fs::read_dir(&d.records).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(temp_files(d._dir.path()).is_empty(), "no temp file left behind");
    // A reopen sees the same state: a second round is a no-op.
    let mut f = open(&d, false);
    assert_eq!(f.link(PC).bases.len(), 2);
    let rep = sync(&mut f, &r, PC, &Settings::default()).unwrap();
    assert_eq!((rep.pushed, rep.pulled), (0, 0));
}

#[test]
fn file_replica_finishes_an_apply_cut_between_the_record_and_the_heads() {
    let d = disk();
    let mut f = open(&d, false);
    write_record(&d, "a", &rec("a", "v1"));
    f.scan().unwrap();
    let heads_before = std::fs::read(d.sync.join("collections/events/heads.json")).unwrap();
    let h1 = f.heads()["a"].rev.clone();
    let next = Doc::new("a", Some(&h1), Some(rec("a", "v2 from the pc")));
    f.apply(next.clone(), Origin::Remote).unwrap();
    // The power cut: heads.json never got the new head.
    std::fs::write(d.sync.join("collections/events/heads.json"), heads_before).unwrap();
    let mut f = open(&d, false);
    assert_eq!(f.heads()["a"].rev, h1);
    let n = f.versions("a").unwrap().len();
    f.scan().unwrap();
    assert_eq!(f.heads()["a"].rev, next.rev, "the scan finishes the apply, no new local rev");
    assert_eq!(f.versions("a").unwrap().len(), n);

    // The same for a tombstone.
    let heads_before = std::fs::read(d.sync.join("collections/events/heads.json")).unwrap();
    let t = Doc::new("a", Some(&next.rev), None);
    f.apply(t.clone(), Origin::Remote).unwrap();
    assert!(!d.records.join("a.json").exists());
    std::fs::write(d.sync.join("collections/events/heads.json"), heads_before).unwrap();
    let mut f = open(&d, false);
    f.scan().unwrap();
    assert_eq!(f.heads()["a"].rev, t.rev);
}

#[test]
fn file_replica_refuses_an_apply_over_an_unscanned_edit_and_never_tombstones_a_broken_file() {
    let d = disk();
    let mut f = open(&d, false);
    write_record(&d, "a", &rec("a", "v1"));
    f.scan().unwrap();
    let h1 = f.heads()["a"].rev.clone();
    write_record(&d, "a", &rec("a", "edited after the scan"));
    let next = Doc::new("a", Some(&h1), Some(rec("a", "from the pc")));
    assert!(matches!(f.apply(next, Origin::Remote), Err(SyncError::Moved(_))));
    let on_disk: Value = serde_json::from_slice(&std::fs::read(d.records.join("a.json")).unwrap()).unwrap();
    assert_eq!(title(&on_disk), "edited after the scan", "the edit was not overwritten");

    // A file that is not JSON (half written by an app) is left alone, never a delete.
    std::fs::write(d.records.join("a.json"), b"{\"id\": \"a\", \"tit").unwrap();
    f.scan().unwrap();
    assert!(!f.heads()["a"].deleted);
    assert_eq!(f.invalid().len(), 1);
    // A record whose id field is not its file name is not versioned.
    write_record(&d, "b", &json!({"id": "other", "title": "x"}));
    f.scan().unwrap();
    assert!(!f.heads().contains_key("b"));
    // Temp files and odd names in the folder are not records.
    std::fs::write(d.records.join(".a.json.123.0.tmp"), b"{}").unwrap();
    std::fs::write(d.records.join("notes.txt"), b"x").unwrap();
    f.scan().unwrap();
    assert_eq!(f.heads().len(), 1);
}

#[test]
fn file_replica_journal_survives_a_torn_line_and_trims() {
    let d = disk();
    let s = Settings { journal_keep: 10, ..Settings::default() };
    let mut f = FileReplica::open(&d.records, &d.sync, "events", s.clone(), true).unwrap();
    write_record(&d, "a", &rec("a", "v1"));
    f.scan().unwrap();
    assert_eq!(f.seq(), 1);
    // A crash tore the last line.
    let jp = d.sync.join("collections/events/journal.jsonl");
    let mut j = std::fs::read(&jp).unwrap();
    j.extend_from_slice(b"{\"seq\":2,\"id\":\"a\",\"re");
    std::fs::write(&jp, j).unwrap();
    let mut f = FileReplica::open(&d.records, &d.sync, "events", s.clone(), true).unwrap();
    assert_eq!(f.seq(), 1);
    write_record(&d, "a", &rec("a", "v2"));
    f.scan().unwrap();
    let lines = f.read_journal().unwrap();
    assert_eq!(lines.iter().map(|l| l.seq).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(lines[1].rev, f.heads()["a"].rev);
    for i in 0..20 {
        write_record(&d, "a", &rec("a", &format!("v{i}x")));
        f.scan().unwrap();
    }
    let lines = f.read_journal().unwrap();
    assert!(lines.len() <= 11, "{}", lines.len());
    assert_eq!(lines.last().unwrap().seq, f.seq());
    assert!(f.journal_since(0, 100).unwrap().is_none(), "a cursor older than the kept journal is a reset");
    assert_eq!(f.journal_since(f.seq() - 1, 100).unwrap().unwrap().len(), 1);
    // The phone side keeps no journal.
    let d2 = disk();
    let mut p = open(&d2, false);
    write_record(&d2, "a", &rec("a", "x"));
    p.scan().unwrap();
    assert!(!d2.sync.join("collections/events/journal.jsonl").exists());
}

#[test]
fn file_replica_refuses_corrupt_bookkeeping_and_bad_places() {
    let d = disk();
    std::fs::create_dir_all(d.sync.join("collections/events")).unwrap();
    std::fs::write(d.sync.join("collections/events/heads.json"), b"{not json").unwrap();
    assert!(FileReplica::open(&d.records, &d.sync, "events", Settings::default(), false).is_err(), "never silently empty");
    let d = disk();
    assert!(FileReplica::open(&d.records, &d.records.join("sync"), "events", Settings::default(), false).is_err());
    assert!(FileReplica::open(&d.records, &d.sync, "Events", Settings::default(), false).is_err());
    assert!(FileReplica::open(&d.records, &d.sync, "../x", Settings::default(), false).is_err());
    let paths = crate::paths::Paths::new(d._dir.path().join("files").join("home"));
    assert!(FileReplica::for_collection(&paths, &d._dir.path().join("files"), "events", Settings::default(), false).is_err());
    let paths = crate::paths::Paths::new(d._dir.path().join("home"));
    let f = FileReplica::for_collection(&paths, &d._dir.path().join("files"), "events", Settings::default(), false).unwrap();
    assert!(f.heads().is_empty());
    // An unsafe peer id is never written.
    let mut f = open(&d, false);
    f.link("../evil");
    assert!(f.commit().is_err());
}

#[test]
fn file_replica_trims_on_disk_and_keeps_the_version_before_a_delete() {
    let d = disk();
    let s = Settings { max_revisions: 2, ..Settings::default() };
    let mut f = FileReplica::open(&d.records, &d.sync, "events", s, false).unwrap();
    for i in 0..6 {
        write_record(&d, "a", &rec("a", &format!("v{i}")));
        f.scan().unwrap();
    }
    assert_eq!(f.versions("a").unwrap().len(), 2);
    let last = f.heads()["a"].rev.clone();
    std::fs::remove_file(d.records.join("a.json")).unwrap();
    f.scan().unwrap();
    assert!(f.heads()["a"].deleted);
    assert!(f.version("a", &last).unwrap().is_some());
    let back = restore(&mut f, "a").unwrap();
    let on_disk: Value = serde_json::from_slice(&std::fs::read(d.records.join("a.json")).unwrap()).unwrap();
    assert_eq!(Some(on_disk), back.values);
}

// ---- MOD-SYNC-2 -------------------------------------------------------------------------------------------------------

/// The canary a wasm version must pass is what the compiled-in engine computes for the scratch collection.
#[test]
fn the_canary_dry_round_is_what_the_compiled_in_engine_computes() {
    let got = canary::dry_round(&module::canary_script(), &Settings::default()).unwrap();
    println!("CANARY {got}");
    assert_eq!(got, module::canary_expected());
    // and it covers the decision table: pushes, pulls, a converge, a conflict, then a quiet round
    let rounds = got["rounds"].as_array().unwrap();
    assert_eq!((rounds[0]["pushed"].as_u64(), rounds[0]["pulled"].as_u64()), (Some(3), Some(2)));
    assert_eq!((rounds[1]["pushed"].as_u64(), rounds[1]["pulled"].as_u64(), rounds[1]["converged"].as_u64()), (Some(2), Some(2), Some(1)));
    assert_eq!(rounds[1]["conflicts"], json!(["b"]));
    assert_eq!((rounds[2]["pushed"].as_u64(), rounds[2]["pulled"].as_u64()), (Some(0), Some(0)));
    assert_eq!(got["conflicts"], json!(["b"]));
}

/// A round taken step by step, with the journal written out and read back between every two steps (what a swap does), ends
/// exactly where the round in one go ends.
#[test]
fn a_round_resumed_from_its_journal_at_every_step_ends_like_one_in_one_go() {
    let script_round = |stepped: bool| {
        let (mut p, r) = (phone(), pc());
        for id in ["a", "b", "c"] {
            p.records.insert(id.into(), json!({"id": id, "title": id}));
        }
        r.edit("d", Some(json!({"id": "d", "title": "d"})));
        let s = Settings { page_size: 1, ..Settings::default() };
        let report = if stepped {
            let mut round = Round::new(PC);
            let mut steps = 0;
            loop {
                let text = serde_json::to_string(&round).unwrap();
                round = serde_json::from_str(&text).unwrap();
                steps += 1;
                if let Some(rep) = step(&mut p, &r, &mut round, &s).unwrap() {
                    assert!(steps > 4, "a page of one makes many steps: {steps}");
                    break rep;
                }
            }
        } else {
            sync(&mut p, &r, PC, &s).unwrap()
        };
        let heads: BTreeMap<String, String> = r.heads().into_iter().map(|(k, d)| (k, d.rev)).collect();
        (report, heads, p.link(PC).bases.clone(), p.link(PC).cursor.clone())
    };
    let (a, b) = (script_round(false), script_round(true));
    assert_eq!(a, b);
    assert_eq!((a.0.pushed, a.0.pulled), (3, 1), "nothing sent twice, nothing lost");
}

/// The record-id rule the wasm module spells out is the host's rule.
#[test]
fn the_wasm_record_id_rule_is_the_host_rule() {
    let long = "x".repeat(201);
    for id in ["a", "A-b_c.d", "", ".x", "x.tmp", "x/y", "x\\y", "..", "é", "a b", long.as_str(), &long[..200], "x.TMP", "-", "_"] {
        assert_eq!(rev::safe_id_rule(id), safe_id(id), "{id:?}");
    }
}
