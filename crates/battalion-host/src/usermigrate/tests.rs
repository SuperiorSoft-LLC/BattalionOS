// SPDX-License-Identifier: MPL-2.0
//! UR-2 migration tests, on temp homes only (never a real home).

use super::*;
use crate::journal::Journal;
use std::collections::BTreeMap;

fn plenty(_: &Path) -> Option<u64> {
    Some(u64::MAX)
}
fn none_free(_: &Path) -> Option<u64> {
    Some(0)
}
fn opts() -> Opts {
    Opts { free_space: plenty, crash_at: None }
}
fn crash(at: &str) -> Opts {
    Opts { free_space: plenty, crash_at: Some(at.to_string()) }
}

fn put(home: &Path, rel: &str, bytes: &[u8]) {
    let p = rel_to_path(home, rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// A home with every user row, some system files and an `os.json` with user and system sections.
fn populated() -> (tempfile::TempDir, SystemPaths) {
    let t = tempfile::tempdir().unwrap();
    let p = SystemPaths::new(t.path().join("home"));
    p.ensure().unwrap();
    let h = p.root().to_path_buf();
    put(&h, "data/my-app/state.json", b"{\"n\":1}");
    put(&h, "data/_tools/git/cfg", b"tool");
    put(&h, "webview/my-app/Local Storage/leveldb/000003.log", &[0u8, 1, 2, 255]);
    put(&h, "webview-os/EBWebView/Default/Cookies", b"cookies");
    put(&h, "ui-ports/my-app", b"49152");
    put(&h, "run/my-app/token", b"secret-token");
    put(&h, "state/windows/my-app.json", b"{\"x\":10}");
    put(&h, "state/module-grants.json", b"{}"); // system: stays
    put(&h, "vault/keys.bin", &[9u8; 4096]);
    put(&h, "sync/client.json", b"{}");
    put(&h, "ssh/my-app/known_hosts", b"host key");
    put(&h, "inbox/r1.json", b"{}");
    put(&h, "keys/local-repo.key", b"machine key"); // system: stays
    put(&h, "apps/my-app/current.json", b"{}");
    put(&h, "os.json", br#"{"windows":{"snap":true},"fs":{"root":"C:/Docs"},"armory":{"sources":["x"]}}"#);
    (t, p)
}

/// The tree's hash manifest (path -> sha256), without the migration's own bookkeeping, which a round trip adds by design: the
/// backup (kept, 2.4 step 7), the journal lines and `etc/users-migration.json` (the "reverted" mark), and the lock file.
fn tree(p: &SystemPaths) -> BTreeMap<String, String> {
    let mut files = vec![];
    walk(p.root(), p.root(), &mut files).unwrap();
    files
        .into_iter()
        .filter(|(rel, _)| !rel.starts_with("backup/") && rel != "journal.jsonl" && rel != &format!("etc/{STATE_FILE}") && rel != "os.lock")
        .map(|(rel, abs)| (rel, hash_file(&abs).unwrap().1))
        .collect()
}

fn pending(p: &SystemPaths) -> usize {
    Journal::open(p.journal()).unwrap().pending().unwrap().len()
}

#[test]
fn migrate_moves_every_user_row_and_switches_the_paths() {
    let (_t, p) = populated();
    let before = tree(&p);
    let Outcome::Migrated { backup, files, .. } = start_with(&p, &opts()) else { panic!() };
    assert_eq!(files, 11);
    assert!(p.users_migrated());
    for row in USER_ROWS {
        assert!(!p.legacy_row(row).exists(), "{row} left behind");
        assert!(p.owner_row(row).exists(), "{row} not moved");
    }
    // System rows stay.
    assert!(p.root().join("keys").join("local-repo.key").is_file());
    assert!(p.root().join("state").join("module-grants.json").is_file());
    assert_eq!(p.module_grants_file(), p.root().join("state").join("module-grants.json"));
    // The user-row methods now resolve under users/owner, the same for SystemPaths and UserPaths.
    let owner = p.users_dir().join("owner");
    assert_eq!(p.data_dir("my-app").unwrap(), owner.join("data").join("my-app"));
    assert_eq!(p.vault_dir(), owner.join("vault"));
    assert_eq!(p.windows_file("my-app"), owner.join("state").join("windows").join("my-app.json"));
    assert_eq!(UserPaths::owner(p.clone()).inbox(), owner.join("inbox"));
    assert_eq!(std::fs::read(p.run_dir("my-app").join("token")).unwrap(), b"secret-token");
    // user.json: the user sections, the Files root; os.json untouched.
    let uj: serde_json::Value = store::read_json(&UserPaths::owner(p.clone()).user_json()).unwrap().unwrap();
    assert_eq!(uj["sections"]["windows"]["snap"], true);
    assert!(uj["sections"].get("armory").is_none());
    assert_eq!(uj["filesRoot"], "C:/Docs");
    assert_eq!(tree(&p)["os.json"], before["os.json"]);
    // The backup: manifest + files, byte for byte.
    let m = read_manifest(&backup).unwrap();
    assert_eq!(m.files.len(), 11);
    for f in &m.files {
        assert_eq!(hash_file(&rel_to_path(&backup.join(FILES), &f.path)).unwrap().1, f.sha256);
        assert_eq!(&f.sha256, &before[&f.path]);
    }
    assert_eq!(pending(&p), 0);
    assert_eq!(start_with(&p, &opts()), Outcome::AlreadyDone);
}

#[test]
fn migrate_then_revert_gives_a_byte_identical_tree() {
    let (_t, p) = populated();
    let before = tree(&p);
    assert!(matches!(start_with(&p, &opts()), Outcome::Migrated { .. }));
    let Outcome::Reverted { rows, changed_since_backup, backup } = revert(&p, &opts()) else { panic!() };
    assert_eq!(rows, USER_ROWS.len());
    assert_eq!(changed_since_backup, 0);
    assert_eq!(tree(&p), before, "the round trip changed the tree");
    assert!(!p.users_migrated() && !p.users_dir().exists());
    assert!(backup.join(MANIFEST).is_file(), "the backup is kept");
    assert_eq!(p.data_dir("my-app").unwrap(), p.root().join("data").join("my-app"));
    // The owner chose legacy: the next start does not migrate again; an explicit migrate does.
    assert_eq!(start_with(&p, &opts()), Outcome::RevertedEarlier);
    assert!(matches!(migrate(&p, &opts()), Outcome::Migrated { .. }));
    assert!(matches!(revert(&p, &opts()), Outcome::Reverted { .. }));
    assert_eq!(tree(&p), before);
}

#[test]
fn a_crash_at_each_migrate_step_resumes_to_the_same_result() {
    let mut steps = vec!["backup".to_string(), "backup-verified".to_string()];
    steps.extend(USER_ROWS.iter().map(|r| format!("move:{r}")));
    steps.extend(["settings", "verify", "registry", "registry-written"].map(String::from));
    for step in steps {
        let (_t, p) = populated();
        let before = tree(&p);
        let o = start_with(&p, &crash(&step));
        assert_eq!(o, Outcome::Failed { reason: "stopped at a crash point".into(), rolled_back: false }, "{step}");
        assert_eq!(pending(&p), 1, "{step}: the journal keeps it");
        // The next start resumes it.
        assert!(matches!(start_with(&p, &opts()), Outcome::Migrated { .. }), "{step}");
        assert_eq!(pending(&p), 0, "{step}");
        assert!(p.users_migrated(), "{step}");
        for row in USER_ROWS {
            assert!(!p.legacy_row(row).exists() && p.owner_row(row).exists(), "{step}: {row}");
        }
        // And a revert still restores the original tree.
        assert!(matches!(revert(&p, &opts()), Outcome::Reverted { .. }), "{step}");
        assert_eq!(tree(&p), before, "{step}");
    }
}

#[test]
fn a_crash_at_each_revert_step_resumes_at_the_next_start() {
    let mut steps: Vec<String> = USER_ROWS.iter().map(|r| format!("unmove:{r}")).collect();
    steps.extend(["unsettings", "unregistry"].map(String::from));
    for step in steps {
        let (_t, p) = populated();
        let before = tree(&p);
        assert!(matches!(start_with(&p, &opts()), Outcome::Migrated { .. }));
        assert!(matches!(revert(&p, &crash(&step)), Outcome::Failed { rolled_back: false, .. }), "{step}");
        assert_eq!(pending(&p), 1, "{step}");
        assert!(matches!(start_with(&p, &opts()), Outcome::Reverted { .. }), "{step}: the start finishes the revert");
        assert_eq!(pending(&p), 0);
        assert_eq!(tree(&p), before, "{step}");
        assert_eq!(start_with(&p, &opts()), Outcome::RevertedEarlier);
    }
}

#[test]
fn no_space_refuses_and_leaves_legacy_mode() {
    let (_t, p) = populated();
    let before = tree(&p);
    let o = start_with(&p, &Opts { free_space: none_free, crash_at: None });
    assert!(matches!(&o, Outcome::Refused { reason } if reason.contains("free space")), "{o:?}");
    assert!(o.notice().is_some());
    assert_eq!(tree(&p), before);
    assert!(!p.users_migrated() && !p.backup_dir().exists() && pending(&p) == 0);
    assert_eq!(p.vault_dir(), p.root().join("vault"));
    // Space later: it migrates at that start.
    assert!(matches!(start_with(&p, &opts()), Outcome::Migrated { .. }));
}

#[cfg(unix)]
#[test]
fn a_failed_backup_refuses_and_moves_nothing() {
    let (_t, p) = populated();
    std::os::unix::fs::symlink("/etc", p.root().join("data").join("link")).unwrap();
    let before = tree(&p);
    let o = start_with(&p, &opts());
    assert!(matches!(o, Outcome::Refused { .. }), "{o:?}");
    assert_eq!(tree(&p), before);
    assert!(!p.users_migrated());
}

#[test]
fn a_failed_backup_refuses_aborts_the_journal_and_moves_nothing() {
    let (_t, p) = populated();
    let before = tree(&p);
    // The backup folder's parent is a file: the copy cannot be written.
    std::fs::write(p.backup_dir(), b"in the way").unwrap();
    let o = start_with(&p, &opts());
    assert!(matches!(&o, Outcome::Refused { reason } if reason.contains("backup")), "{o:?}");
    assert!(o.notice().is_some());
    assert_eq!(pending(&p), 0, "aborted, not left in flight");
    std::fs::remove_file(p.backup_dir()).unwrap();
    assert_eq!(tree(&p), before);
    assert!(!p.users_migrated());
}

#[test]
fn an_error_after_the_backup_rolls_every_row_back() {
    let (_t, p) = populated();
    let before = tree(&p);
    // A non-empty `users/owner/vault` already there: the vault row cannot move (never overwritten).
    put(p.root(), "users/owner/vault/other", b"not ours");
    let o = start_with(&p, &opts());
    assert!(matches!(o, Outcome::Failed { rolled_back: true, .. }), "{o:?}");
    assert_eq!(pending(&p), 0);
    std::fs::remove_dir_all(p.users_dir()).unwrap();
    assert_eq!(tree(&p), before);
    assert!(!p.users_migrated());
}

#[test]
fn an_empty_home_migrates_and_reverts() {
    let t = tempfile::tempdir().unwrap();
    let p = SystemPaths::new(t.path().join("home"));
    p.ensure().unwrap();
    assert!(matches!(start_with(&p, &opts()), Outcome::Migrated { files: 0, .. }));
    assert_eq!(p.data_dir("a-b").unwrap(), p.users_dir().join("owner").join("data").join("a-b"));
    assert!(matches!(revert(&p, &opts()), Outcome::Reverted { rows: 0, .. }));
    assert_eq!(revert(&p, &opts()), Outcome::NotMigrated);
}

#[test]
fn the_cli_refuses_while_the_os_holds_the_lock() {
    let (_t, p) = populated();
    let held = Lock::try_acquire(&p.os_lock()).unwrap();
    assert_eq!(cli(&p, false), Outcome::Busy);
    drop(held);
    assert!(matches!(cli(&p, false), Outcome::Migrated { .. }));
    assert!(matches!(cli(&p, true), Outcome::Reverted { .. }));
}

#[test]
fn the_armory_recovery_leaves_a_migration_in_flight_alone() {
    let (_t, p) = populated();
    assert!(matches!(start_with(&p, &crash("move:vault")), Outcome::Failed { .. }));
    let a = crate::armory::Armory::new(p.clone(), crate::supervisor::Supervisor::new(p.clone()), "0.1.0");
    let rec = a.recover().unwrap();
    assert!(rec.is_empty(), "{rec:?}");
    assert_eq!(pending(&p), 1);
    assert!(matches!(start_with(&p, &opts()), Outcome::Migrated { .. }));
}

#[test]
fn the_backup_leaves_lock_files_out() {
    let (_t, p) = populated();
    put(p.root(), "run/some-app/held.lock", b"held by a running process");
    let files: Vec<String> = legacy_files(&p).unwrap().into_iter().map(|(rel, _)| rel).collect();
    assert!(files.iter().any(|f| f == "run/my-app/token"), "data next to a lock is still backed up");
    assert!(!files.iter().any(|f| f.ends_with(".lock")), "no lock file is in the backup: {files:?}");
}
