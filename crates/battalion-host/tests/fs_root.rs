// SPDX-License-Identifier: MPL-2.0
//! BOS-FSROOT-1: the default Files root is the OS's own folder, never a project. `<home>/BattalionOS` (the old default, the
//! BattalionOS source checkout on a developer's PC) is used only when the OS made it (marker) and it is no repo. Every home
//! here is a temp folder; the one `Fs::open` test sets the home variable, so it is the only test in this binary that does.

use battalion_host::fs::{choose_default_root, Fs, Settings, DEFAULT_ROOT_NAME, LEGACY_ROOT_NAME, ROOT_MARKER};
use battalion_host::Paths;
use serde_json::json;
use std::path::Path;

const TRIES: usize = 9;

fn fake_repo(dir: &Path) {
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[workspace]").unwrap();
}

#[test]
fn a_new_install_gets_the_dedicated_folder_not_a_repo() {
    let home = tempfile::tempdir().unwrap();
    let c = choose_default_root(home.path(), TRIES).unwrap();
    assert_eq!(c.path, home.path().join(DEFAULT_ROOT_NAME));
    assert!(c.mark, "a missing default folder is created and marked by the OS");
    assert!(c.skipped.is_empty());
    assert_ne!(DEFAULT_ROOT_NAME, LEGACY_ROOT_NAME);
}

#[test]
fn a_git_repo_at_the_old_default_is_passed_over() {
    let home = tempfile::tempdir().unwrap();
    let old = home.path().join(LEGACY_ROOT_NAME);
    fake_repo(&old);
    let c = choose_default_root(home.path(), TRIES).unwrap();
    assert_eq!(c.path, home.path().join(DEFAULT_ROOT_NAME));
    assert!(c.skipped.iter().any(|s| s.contains(".git")), "{:?}", c.skipped);
    // Even a marker does not make a repo the OS's: .git wins.
    std::fs::write(old.join(ROOT_MARKER), "{}").unwrap();
    assert_eq!(choose_default_root(home.path(), TRIES).unwrap().path, home.path().join(DEFAULT_ROOT_NAME));
    // A worktree has a .git FILE.
    let wt = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(wt.path().join(LEGACY_ROOT_NAME)).unwrap();
    std::fs::write(wt.path().join(LEGACY_ROOT_NAME).join(".git"), "gitdir: x").unwrap();
    assert_eq!(choose_default_root(wt.path(), TRIES).unwrap().path, wt.path().join(DEFAULT_ROOT_NAME));
    // Nothing in the repo was touched.
    assert!(old.join("Cargo.toml").is_file() && old.join(".git").is_dir());
}

#[test]
fn an_unmarked_folder_at_the_old_default_is_passed_over() {
    let home = tempfile::tempdir().unwrap();
    let old = home.path().join(LEGACY_ROOT_NAME);
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("notes.txt"), "mine").unwrap();
    let c = choose_default_root(home.path(), TRIES).unwrap();
    assert_eq!(c.path, home.path().join(DEFAULT_ROOT_NAME));
    assert!(old.join("notes.txt").is_file());
}

#[test]
fn an_os_created_old_folder_with_user_files_is_kept() {
    let home = tempfile::tempdir().unwrap();
    let old = home.path().join(LEGACY_ROOT_NAME);
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join(ROOT_MARKER), "{}").unwrap();
    std::fs::write(old.join("photo.jpg"), [1u8, 2, 3]).unwrap();
    let c = choose_default_root(home.path(), TRIES).unwrap();
    assert_eq!(c.path, old);
    assert!(!c.mark);
}

#[test]
fn a_foreign_dedicated_folder_falls_back_to_the_next_name() {
    let home = tempfile::tempdir().unwrap();
    fake_repo(&home.path().join(DEFAULT_ROOT_NAME));
    std::fs::create_dir_all(home.path().join(format!("{DEFAULT_ROOT_NAME} 2"))).unwrap();
    std::fs::write(home.path().join(format!("{DEFAULT_ROOT_NAME} 2")).join("x"), "someone's").unwrap();
    let c = choose_default_root(home.path(), TRIES).unwrap();
    assert_eq!(c.path, home.path().join(format!("{DEFAULT_ROOT_NAME} 3")));
    assert_eq!(c.skipped.len(), 2);
    // An EMPTY unmarked folder is taken (nothing to lose) and marked.
    let e = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(e.path().join(DEFAULT_ROOT_NAME)).unwrap();
    let c = choose_default_root(e.path(), TRIES).unwrap();
    assert_eq!(c.path, e.path().join(DEFAULT_ROOT_NAME));
    assert!(c.mark);
    // Every candidate foreign: no root (the user sets fs.root).
    assert!(choose_default_root(home.path(), 2).is_none());
}

#[test]
fn an_explicit_root_is_used_as_is_even_a_repo() {
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("my-repo");
    fake_repo(&repo);
    let s = Settings { root: Some(repo.to_string_lossy().into_owned()), ..Settings::default() };
    let c = s.root_choice(None).unwrap();
    assert_eq!(c.path, repo);
    assert!(!c.mark && c.skipped.is_empty());
    // And Fs::open on it does not write the marker.
    let paths = Paths::new(t.path().join("oshome"));
    std::fs::create_dir_all(paths.root()).unwrap();
    std::fs::write(paths.os_json(), serde_json::to_string(&json!({"fs": {"root": repo}})).unwrap()).unwrap();
    let fs = Fs::open(&paths).unwrap();
    assert_eq!(fs.root(), std::fs::canonicalize(&repo).unwrap());
    assert!(!repo.join(ROOT_MARKER).exists());
}

/// The whole path through `Fs::open` with the home folder sandboxed: the fake repo is skipped, the dedicated folder is
/// created and marked, and pages never see or reach the marker. The only test here that sets the home variable.
#[test]
fn fs_open_with_no_fs_root_creates_and_marks_the_dedicated_folder() {
    let home = tempfile::tempdir().unwrap();
    fake_repo(&home.path().join(LEGACY_ROOT_NAME));
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    // SAFETY: the only test in this binary that reads or writes the home variable.
    unsafe { std::env::set_var(var, home.path()) };
    let paths = Paths::new(home.path().join("os-data"));
    std::fs::create_dir_all(paths.root()).unwrap();
    let fs = Fs::open(&paths).unwrap();
    let want = home.path().join(DEFAULT_ROOT_NAME);
    assert_eq!(fs.root(), std::fs::canonicalize(&want).unwrap());
    assert!(want.join(ROOT_MARKER).is_file());
    assert!(!home.path().join(LEGACY_ROOT_NAME).join(ROOT_MARKER).exists(), "the repo is never written to");
    // The marker is hidden and out of reach.
    std::fs::write(fs.root().join("a.txt"), "x").unwrap();
    let names: Vec<String> = fs.list("", None, None).unwrap()["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, vec!["a.txt".to_string()]);
    assert!(fs.stat(ROOT_MARKER).is_err());
    assert!(fs.resolve(&ROOT_MARKER.to_uppercase()).is_err());
    // Next start: the same folder, kept (marked), not "BattalionOS Files 2".
    let again = Fs::open(&paths).unwrap();
    assert_eq!(again.root(), fs.root());

    // SANDBOX-FILES-1: BATTALION_HOME set (a sandbox) => the Files root is inside that home, never the user folder's.
    let sandbox = tempfile::tempdir().unwrap();
    let sp = Paths::new(sandbox.path().join("sbhome"));
    std::fs::create_dir_all(sp.root()).unwrap();
    // SAFETY: this test is the only one in this binary touching the environment.
    unsafe { std::env::set_var("BATTALION_HOME", sp.root()) };
    let sfs = Fs::open(&sp).unwrap();
    assert_eq!(sfs.root(), std::fs::canonicalize(sp.root().join(DEFAULT_ROOT_NAME)).unwrap());
    assert!(!sfs.root().starts_with(std::fs::canonicalize(home.path()).unwrap()), "not the user folder");
    // BATTALION_FILES names the folder; an explicit fs.root still wins over both.
    let named = sandbox.path().join("named-files");
    unsafe { std::env::set_var("BATTALION_FILES", &named) };
    assert_eq!(Fs::open(&sp).unwrap().root(), std::fs::canonicalize(&named).unwrap());
    unsafe { std::env::remove_var("BATTALION_FILES") };
    unsafe { std::env::remove_var("BATTALION_HOME") };
    // Home not named by BATTALION_HOME: unchanged (the user folder).
    assert_eq!(Fs::open(&paths).unwrap().root(), fs.root());
}
