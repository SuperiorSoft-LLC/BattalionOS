// SPDX-License-Identifier: MPL-2.0
//! What both replicas share: folding one record file into its head (the scan rule) and trimming kept versions.

use super::{check_doc, content_hash, generation, Doc, Head, LinkState, Settings, Version};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// What a scan does with one record.
pub(super) enum Fold {
    /// The file matches its head.
    Same,
    /// A new local version (an edit, or a missing file with a live head = a tombstone).
    New(Doc),
    /// The file matches a kept version whose parent is the head: an apply that died between the record write and the
    /// heads write. The head moves to it, no new rev.
    Adopt(String),
    /// The file breaks a receive rule (not an object, its id field is not the file name, too large): left unversioned.
    Invalid(String),
}

/// The scan rule for one record: `file` is the record file (`None` when missing), `kept_child` finds a kept version of
/// this record whose parent is the given rev and whose content hash is the given hash.
pub(super) fn fold(id: &str, file: Option<&Value>, head: Option<&Head>, settings: &Settings, kept_child: &dyn Fn(&str, &str) -> Option<String>) -> Fold {
    let (deleted, hash) = match file {
        Some(v) => (false, content_hash(false, Some(v))),
        None => (true, content_hash(true, None)),
    };
    match head {
        None if deleted => return Fold::Same,
        Some(h) if h.deleted == deleted && h.hash == hash => return Fold::Same,
        _ => {}
    }
    if let Some(h) = head {
        if let Some(rev) = kept_child(&h.rev, &hash) {
            return Fold::Adopt(rev);
        }
    }
    let doc = Doc::new(id, head.map(|h| h.rev.as_str()), file.cloned());
    match check_doc(&doc, settings) {
        Ok(()) => Fold::New(doc),
        Err(why) => Fold::Invalid(why),
    }
}

/// The revs of one record that must never be trimmed: the head, every open conflict side on every link, and the last
/// version before a delete (the parent of every kept tombstone).
pub(super) fn protected(id: &str, head: Option<&Head>, versions: &BTreeMap<String, Version>, links: &mut dyn Iterator<Item = &LinkState>) -> BTreeSet<String> {
    let mut keep = BTreeSet::new();
    if let Some(h) = head {
        keep.insert(h.rev.clone());
        if h.deleted {
            if let Some(p) = &h.parent_rev {
                keep.insert(p.clone());
            }
        }
    }
    for v in versions.values() {
        if v.doc.deleted {
            if let Some(p) = &v.doc.parent_rev {
                keep.insert(p.clone());
            }
        }
    }
    for l in links {
        if let Some(c) = l.conflicts.get(id) {
            keep.insert(c.mine.clone());
            keep.insert(c.theirs.clone());
        }
    }
    keep
}

/// The revs to drop so at most `max` versions stay per record, the protected ones counted first and never dropped (so
/// more than `max` stay when more are protected); the newest unprotected fill the rest. `max` 0 = keep all.
pub(super) fn trim(versions: &BTreeMap<String, Version>, protected: &BTreeSet<String>, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    let mut free: Vec<&Version> = versions.values().filter(|v| !protected.contains(&v.doc.rev)).collect();
    free.sort_by(|a, b| (generation(&b.doc.rev), b.at, &b.doc.rev).cmp(&(generation(&a.doc.rev), a.at, &a.doc.rev)));
    let room = max.saturating_sub(versions.keys().filter(|r| protected.contains(*r)).count());
    free.into_iter().skip(room).map(|v| v.doc.rev.clone()).collect()
}
