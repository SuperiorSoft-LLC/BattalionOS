// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-8: the one-time migration of an app's own store into the shared collections (docs/collection-sync/DESIGN.md,
//! section 6). Before an app's page opens, the host reads the app-store keys `crud/<slug>/<id>` directly (`appstore.rs`,
//! not through the page), and for each record:
//!
//! - no file `records/<id>.json` yet: write it as a new local rev, so it syncs like any edit;
//! - a file with the same content (the same hash): skip;
//! - a file with different content: the file stays the head, and the app-store copy is kept as a version that needs a pick.
//!
//! It deletes nothing: the app-store keys stay. The counts are recorded in `<home>/sync/migrations.json`, and a collection
//! that has a record there is never migrated again for that app. A failed run records nothing, so the next start retries
//! it; a retry is safe because every step checks the content first (a record moved by the failed run counts as "same").
//! Shared by the desktop and the phone host (no UI here): the caller shows [`notice`].

use super::rev::{now_ms, safe_id};
use super::{Conflict, Doc, FileReplica, Origin, Replica, Settings, SyncError};
use crate::appstore::AppStore;
use crate::paths::Paths;
use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The file, under `<home>/sync`, that records what each migration moved.
pub const MIGRATIONS: &str = "migrations.json";

/// COLL-SYNC-9: the link name under which a migration's "needs a pick" records are open conflicts (the kept app-store copy is
/// "theirs"), so the pick sheet and `collsync::resolve` work on them as on any conflict. Not a paired device.
pub const MIGRATION_PEER: &str = "migration";

/// The app-store key prefix of one collection: `crud/<slug>/`.
pub fn key_prefix(slug: &str) -> String {
    format!("crud/{slug}/")
}

/// What one migration did, kept in `migrations.json` (its counts are the notice's counts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Done {
    /// When it ran (ms since the epoch).
    pub at: u64,
    /// New local records written (N in the notice).
    pub moved: usize,
    /// The records whose app-store copy differs from the file: kept as a version that needs a pick (M in the notice).
    pub need_pick: Vec<String>,
    /// Records already in the collection with the same content.
    pub same: usize,
    /// Keys the migration cannot take (an unsafe id, a record the collection refuses).
    pub skipped: usize,
}

/// One collection migrated by this run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub app: String,
    pub slug: String,
    /// The collection's title, as the app declares it.
    pub title: String,
    pub done: Done,
}

/// The result of one [`migrate_app`] call: what ran, and the collections that failed (they run again next time).
#[derive(Debug, Default)]
pub struct Run {
    pub outcomes: Vec<Outcome>,
    pub errors: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    schema: u32,
    /// App id -> collection slug -> what the migration did.
    done: BTreeMap<String, BTreeMap<String, Done>>,
}

/// The notice for one migration: "Moved N <title> from this device into your shared <title>. M need a pick.".
/// `None` when N is 0 (no notice).
pub fn notice(o: &Outcome) -> Option<String> {
    if o.done.moved == 0 {
        return None;
    }
    Some(format!(
        "Moved {} {} from this device into your shared {}. {} need a pick.",
        o.done.moved,
        o.title,
        o.title,
        o.done.need_pick.len()
    ))
}

/// The migration record of `app`'s `slug`, if it has run on this device.
pub fn done(paths: &Paths, app: &str, slug: &str) -> Result<Option<Done>, String> {
    Ok(load(paths)?.done.get(app).and_then(|m| m.get(slug)).cloned())
}

/// Migrate every collection in `declared` (slug, title pairs of one installed app) that has not run on this device yet.
/// `files_root` is the Files root (the collections live under it); the bookkeeping lives under `<home>/sync`.
pub fn migrate_app(paths: &Paths, files_root: &Path, app: &str, declared: &[(String, String)]) -> Run {
    let mut run = Run::default();
    for (slug, title) in declared {
        match done(paths, app, slug) {
            Ok(Some(_)) => continue,
            Ok(None) => {}
            Err(e) => {
                run.errors.push(format!("{app}/{slug}: {e}"));
                continue;
            }
        }
        match migrate_one(paths, files_root, app, slug).and_then(|d| record(paths, app, slug, d.clone()).map(|_| d)) {
            Ok(d) => run.outcomes.push(Outcome { app: app.to_string(), slug: slug.clone(), title: title.clone(), done: d }),
            Err(e) => run.errors.push(format!("{app}/{slug}: {e}")),
        }
    }
    run
}

fn migrate_one(paths: &Paths, files_root: &Path, app: &str, slug: &str) -> Result<Done, String> {
    let store = AppStore::open(paths, app).map_err(|e| e.to_string())?;
    let prefix = key_prefix(slug);
    let keys = store.list(Some(&prefix)).map_err(|e| e.to_string())?;
    let mut replica = FileReplica::for_collection(paths, files_root, slug, Settings::load(paths), false).map_err(|e| e.to_string())?;
    // Fold in the record files that already exist, so every record has its head before it is compared.
    replica.scan().map_err(|e| e.to_string())?;
    let mut done = Done { at: now_ms(), ..Done::default() };
    for key in keys {
        let Some(id) = key.strip_prefix(&prefix) else {
            done.skipped += 1;
            continue;
        };
        if !safe_id(id) {
            done.skipped += 1;
            continue;
        }
        let value = store.get(&key).map_err(|e| e.to_string())?;
        if value.is_null() {
            done.skipped += 1;
            continue;
        }
        let incoming = Doc::new(id, None, Some(value));
        match replica.read(id).map_err(|e| e.to_string())? {
            None => match replica.apply(incoming, Origin::Local) {
                Ok(()) => done.moved += 1,
                Err(SyncError::Bad(_)) => done.skipped += 1,
                Err(e) => return Err(e.to_string()),
            },
            Some(head) if !head.deleted && head.hash() == incoming.hash() => done.same += 1,
            Some(head) => match replica.keep(incoming.clone()) {
                Ok(()) => {
                    replica.link(MIGRATION_PEER).conflicts.insert(id.to_string(), Conflict { mine: head.rev.clone(), theirs: incoming.rev.clone(), at: now_ms() });
                    done.need_pick.push(id.to_string());
                }
                Err(SyncError::Bad(_)) => done.skipped += 1,
                Err(e) => return Err(e.to_string()),
            },
        }
    }
    replica.commit().map_err(|e| e.to_string())?;
    Ok(done)
}

fn migrations_path(paths: &Paths) -> PathBuf {
    paths.root().join("sync").join(MIGRATIONS)
}

fn load(paths: &Paths) -> Result<File, String> {
    Ok(store::read_json::<File>(&migrations_path(paths)).map_err(|e| e.to_string())?.unwrap_or_default())
}

fn record(paths: &Paths, app: &str, slug: &str, done: Done) -> Result<(), String> {
    let mut file = load(paths)?;
    file.schema = 1;
    file.done.entry(app.to_string()).or_default().insert(slug.to_string(), done);
    store::write_json(&migrations_path(paths), &file).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn setup() -> (tempfile::TempDir, Paths, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("home"));
        let files = dir.path().join("files");
        std::fs::create_dir_all(&files).unwrap();
        (dir, paths, files)
    }

    fn put(paths: &Paths, app: &str, key: &str, value: Value) {
        AppStore::open(paths, app).unwrap().set(key, value).unwrap();
    }

    fn keys_and_values(paths: &Paths, app: &str) -> Vec<(String, Value)> {
        let s = AppStore::open(paths, app).unwrap();
        s.list(None).unwrap().into_iter().map(|k| {
            let v = s.get(&k).unwrap();
            (k, v)
        }).collect()
    }

    fn declared() -> Vec<(String, String)> {
        vec![("notes".to_string(), "Notes".to_string())]
    }

    #[test]
    fn empty_store_moves_nothing_and_says_nothing() {
        let (_d, paths, files) = setup();
        let run = migrate_app(&paths, &files, "notes-app", &declared());
        assert!(run.errors.is_empty(), "{:?}", run.errors);
        assert_eq!(run.outcomes.len(), 1);
        assert_eq!(run.outcomes[0].done.moved, 0);
        assert_eq!(notice(&run.outcomes[0]), None, "no notice when N is 0");
        assert!(done(&paths, "notes-app", "notes").unwrap().is_some(), "an empty run is still recorded");
    }

    #[test]
    fn new_same_and_different_records_are_counted_and_the_notice_says_so() {
        let (_d, paths, files) = setup();
        let app = "notes-app";
        put(&paths, app, "crud/notes/a", json!({"id": "a", "title": "new one"}));
        put(&paths, app, "crud/notes/b", json!({"id": "b", "title": "same"}));
        put(&paths, app, "crud/notes/c", json!({"id": "c", "title": "app copy"}));
        // The folder already holds b (same content) and c (other content) before the migration runs.
        let records = files.join("Collections").join("notes").join("records");
        std::fs::create_dir_all(&records).unwrap();
        std::fs::write(records.join("b.json"), serde_json::to_vec_pretty(&json!({"id": "b", "title": "same"})).unwrap()).unwrap();
        std::fs::write(records.join("c.json"), serde_json::to_vec_pretty(&json!({"id": "c", "title": "folder copy"})).unwrap()).unwrap();

        let before = keys_and_values(&paths, app);
        let run = migrate_app(&paths, &files, app, &declared());
        assert!(run.errors.is_empty(), "{:?}", run.errors);
        let o = &run.outcomes[0];
        assert_eq!(o.done.moved, 1, "only a is new");
        assert_eq!(o.done.same, 1, "b has the same content");
        assert_eq!(o.done.need_pick, vec!["c".to_string()], "c differs");
        assert_eq!(notice(o).as_deref(), Some("Moved 1 Notes from this device into your shared Notes. 1 need a pick."));

        // The folder: a is written as a new record, c keeps the folder copy as head.
        assert_eq!(std::fs::read_to_string(records.join("a.json")).map(|s| s.contains("new one")).unwrap(), true);
        let c: Value = serde_json::from_str(&std::fs::read_to_string(records.join("c.json")).unwrap()).unwrap();
        assert_eq!(c["title"], "folder copy", "the file stays the head");

        // Delete nothing: the store keys and values are exactly as before.
        assert_eq!(keys_and_values(&paths, app), before);

        // COLL-SYNC-9: the record that needs a pick is an open conflict on the migration link; picking the app copy writes it.
        let mut r = FileReplica::for_collection(&paths, &files, "notes", Settings::load(&paths), false).unwrap();
        assert_eq!(r.link(MIGRATION_PEER).conflicts.keys().cloned().collect::<Vec<_>>(), vec!["c".to_string()]);
        super::super::resolve(&mut r, MIGRATION_PEER, "c", super::super::Pick::Other).unwrap();
        assert!(r.link(MIGRATION_PEER).conflicts.is_empty(), "the pick closes it");
        let c: Value = serde_json::from_str(&std::fs::read_to_string(records.join("c.json")).unwrap()).unwrap();
        assert_eq!(c["title"], "app copy", "the app-store copy was picked");
    }

    #[test]
    fn it_runs_once_per_app_and_collection() {
        let (_d, paths, files) = setup();
        let app = "notes-app";
        put(&paths, app, "crud/notes/a", json!({"id": "a", "title": "first"}));
        let first = migrate_app(&paths, &files, app, &declared());
        assert_eq!(first.outcomes[0].done.moved, 1);

        // A record added to the app store after the migration is not picked up by a second run.
        put(&paths, app, "crud/notes/z", json!({"id": "z", "title": "later"}));
        let second = migrate_app(&paths, &files, app, &declared());
        assert!(second.outcomes.is_empty(), "a second run does nothing");
        assert!(second.errors.is_empty());
        assert!(!files.join("Collections/notes/records/z.json").exists(), "the later record was not migrated");
        assert!(files.join("Collections/notes/records/a.json").exists());
    }

    #[test]
    fn a_record_that_the_store_holds_under_an_unsafe_id_is_skipped_not_written() {
        let (_d, paths, files) = setup();
        let app = "notes-app";
        put(&paths, app, "crud/notes/..bad", json!({"id": "..bad", "title": "x"}));
        put(&paths, app, "crud/notes/ok", json!({"id": "ok", "title": "fine"}));
        let run = migrate_app(&paths, &files, app, &declared());
        assert!(run.errors.is_empty(), "{:?}", run.errors);
        assert_eq!(run.outcomes[0].done.moved, 1);
        assert_eq!(run.outcomes[0].done.skipped, 1);
        assert!(!files.join("Collections/notes/records/..bad.json").exists());
    }
}
