// SPDX-License-Identifier: MPL-2.0
//! FS-REMOTE-3: copy and move between roots (local <-> a remote bos-fs-service run in this process on 127.0.0.1:0, no
//! Docker), the copy checked before a move removes its source, limits and cancel, and `append: true` on both roots.

use battalion_host::fs::{Fs, Settings};
use battalion_host::paths::Paths;
use battalion_host::roots::{Remote, RootError, Roots, Target};
use battalion_host::xfer::{transfer, End, Limits, LocalEnd, Progress, CANCELLED};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

const TOKEN: &str = "xfer-test-token-0123456789abcdef0123456789";

struct Svc {
    url: String,
    _dir: tempfile::TempDir,
    _server: std::sync::Arc<tiny_http::Server>,
}

fn service(settings: Value) -> Svc {
    let dir = tempfile::tempdir().unwrap();
    let cfg = bos_fs_service::Config {
        root: dir.path().join("data"),
        label: "nas".into(),
        token: TOKEN.into(),
        origins: vec![],
        settings: serde_json::from_value(settings).unwrap(),
        bind: "127.0.0.1:0".into(),
        max_conns: 8,
    };
    let (addr, server) = bos_fs_service::start(&cfg).unwrap();
    Svc { url: format!("http://{addr}"), _dir: dir, _server: server }
}

struct World {
    _svc: Svc,
    _home: tempfile::TempDir,
    _local_dir: tempfile::TempDir,
    roots: Roots,
    home_fs: Fs,
}

impl World {
    fn new(remote_settings: Value) -> World {
        let svc = service(remote_settings);
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("nas.token"), TOKEN).unwrap();
        std::fs::write(home.path().join("os.json"), json!({"fs": {"roots": [{"id": "nas", "url": svc.url, "tokenFile": "nas.token"}]}}).to_string()).unwrap();
        let roots = Roots::load(&Paths::new(home.path()));
        assert!(roots.refused.is_empty(), "{:?}", roots.refused);
        let local_dir = tempfile::tempdir().unwrap();
        let local = Fs::with_root(&local_dir.path().join("root"), None, Settings::default()).unwrap();
        World { _svc: svc, _home: home, _local_dir: local_dir, roots, home_fs: local }
    }
    fn remote(&self) -> &Remote {
        match self.roots.target(&json!({"root": "nas"})).unwrap() {
            Target::Remote(r) => r,
            Target::Local => panic!("local"),
            Target::Linked(_) => panic!("linked"),
        }
    }
    fn le(&self) -> LocalEnd<'_> {
        LocalEnd(&self.home_fs)
    }
}

fn limits(chunk: u64) -> Limits {
    Limits { chunk, max_entries: 100, max_bytes: 1 << 20 }
}

fn put(e: &dyn End, path: &str, text: &str) {
    e.call("os_fs_write", &json!({"path": path, "data": text})).unwrap();
}
fn text(e: &dyn End, path: &str) -> String {
    e.call("os_fs_read", &json!({"path": path, "as": "text"})).unwrap()["data"].as_str().unwrap().to_string()
}
fn names(e: &dyn End, path: &str) -> Vec<String> {
    e.call("os_fs_list", &json!({"path": path})).unwrap()["entries"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect()
}
fn exists(e: &dyn End, path: &str) -> bool {
    match e.call("os_fs_stat", &json!({"path": path})) {
        Ok(_) => true,
        Err(err) if err.code == "not_found" => false,
        Err(err) => panic!("{err}"),
    }
}
fn tree(e: &dyn End) {
    e.call("os_fs_mkdir", &json!({"path": "proj"})).unwrap();
    e.call("os_fs_mkdir", &json!({"path": "proj/sub"})).unwrap();
    put(e, "proj/a.txt", "alpha");
    put(e, "proj/sub/big.txt", &"0123456789".repeat(7)); // 70 bytes: many chunks at chunk 16
    put(e, "proj/empty.txt", "");
}
fn check_tree(e: &dyn End, at: &str) {
    assert_eq!(text(e, &format!("{at}/a.txt")), "alpha");
    assert_eq!(text(e, &format!("{at}/sub/big.txt")), "0123456789".repeat(7));
    assert_eq!(text(e, &format!("{at}/empty.txt")), "");
    assert_eq!(names(e, at), vec!["a.txt", "empty.txt", "sub"]);
}

fn run(src: &dyn End, from: &str, dst: &dyn End, to: &str, mv: bool, l: Limits) -> (Result<Value, RootError>, Vec<Progress>) {
    let cancel = AtomicBool::new(false);
    let mut seen = Vec::new();
    let r = transfer(src, from, dst, to, mv, l, &cancel, &mut |p| seen.push(*p));
    (r, seen)
}

#[test]
fn copy_a_folder_local_to_remote_in_chunks() {
    let w = World::new(json!({}));
    tree(&w.le());
    let (r, seen) = run(&w.le(), "proj", w.remote(), "copied", false, limits(16));
    assert_eq!(r.unwrap(), json!({"entries": 5, "bytes": 75}));
    check_tree(w.remote(), "copied");
    check_tree(&w.le(), "proj"); // the source is as it was
    assert_eq!(names(w.remote(), ""), vec!["copied"], "no temp left behind");
    let last = seen.last().unwrap();
    assert_eq!((last.entries, last.total_entries, last.bytes, last.total_bytes), (5, 5, 75, 75));
    assert!(seen.len() > 5, "progress after each chunk: {}", seen.len());
    assert!(seen.windows(2).all(|p| p[1].bytes >= p[0].bytes));
}

#[test]
fn copy_a_file_remote_to_local() {
    let w = World::new(json!({}));
    put(w.remote(), "r.txt", "from the nas");
    let (r, _) = run(w.remote(), "r.txt", &w.le(), "here.txt", false, limits(5));
    assert_eq!(r.unwrap()["bytes"], 12);
    assert_eq!(text(&w.le(), "here.txt"), "from the nas");
    assert_eq!(text(w.remote(), "r.txt"), "from the nas");
}

#[test]
fn move_remote_to_local_and_local_to_remote_removes_the_source() {
    let w = World::new(json!({}));
    tree(w.remote());
    let (r, _) = run(w.remote(), "proj", &w.le(), "moved", true, limits(16));
    r.unwrap();
    check_tree(&w.le(), "moved");
    assert!(!exists(w.remote(), "proj"));
    let (r, _) = run(&w.le(), "moved/a.txt", w.remote(), "a.txt", true, limits(16));
    r.unwrap();
    assert_eq!(text(w.remote(), "a.txt"), "alpha");
    assert!(!exists(&w.le(), "moved/a.txt"));
}

/// Records every call, so the order is checked: the source is removed only after the copy is in place.
struct Log<'a> {
    name: &'static str,
    inner: &'a dyn End,
    log: &'a RefCell<Vec<String>>,
}
impl End for Log<'_> {
    fn call(&self, cmd: &str, args: &Value) -> Result<Value, RootError> {
        self.log.borrow_mut().push(format!("{} {cmd}", self.name));
        self.inner.call(cmd, args)
    }
}

#[test]
fn move_deletes_the_source_only_after_the_copy_is_in_place() {
    let w = World::new(json!({}));
    tree(&w.le());
    let log = RefCell::new(Vec::new());
    let (src, dst) = (Log { name: "src", inner: &w.le(), log: &log }, Log { name: "dst", inner: w.remote(), log: &log });
    let (r, _) = run(&src, "proj", &dst, "proj", true, limits(16));
    r.unwrap();
    let log = log.into_inner();
    let renamed = log.iter().position(|l| l == "dst os_fs_rename").unwrap();
    let deleted = log.iter().position(|l| l == "src os_fs_delete").unwrap();
    assert!(deleted > renamed, "{log:?}");
    assert_eq!(log.iter().filter(|l| l.starts_with("src os_fs_delete")).count(), 1);
    assert!(!log.iter().any(|l| l.starts_with("src os_fs_write") || l.starts_with("src os_fs_rename")), "the source is only read: {log:?}");
}

#[test]
fn a_failed_copy_or_move_leaves_the_source_and_no_temp() {
    // The remote takes at most 8 bytes a write; a 16-byte chunk is refused part way through the tree.
    let w = World::new(json!({"writeMaxBytes": 8}));
    tree(&w.le());
    for mv in [false, true] {
        let (r, _) = run(&w.le(), "proj", w.remote(), "dest", mv, limits(16));
        assert_eq!(r.unwrap_err().code, "too_large");
        check_tree(&w.le(), "proj");
        assert!(names(w.remote(), "").is_empty(), "{:?}", names(w.remote(), ""));
    }
    // A missing source or a taken target: nothing written, nothing removed.
    assert_eq!(run(&w.le(), "nope", w.remote(), "x", true, limits(16)).0.unwrap_err().code, "not_found");
    put(w.remote(), "taken", "keep");
    assert_eq!(run(&w.le(), "proj", w.remote(), "taken", true, limits(4)).0.unwrap_err().code, "exists");
    assert_eq!(text(w.remote(), "taken"), "keep");
    check_tree(&w.le(), "proj");
    // Each end keeps its own path rules.
    assert_eq!(run(&w.le(), "proj", w.remote(), "../out", false, limits(4)).0.unwrap_err().code, "bad_path");
    assert_eq!(run(&w.le(), "../x", w.remote(), "out", false, limits(4)).0.unwrap_err().code, "bad_path");
    assert_eq!(run(&w.le(), "", w.remote(), "all", true, limits(4)).0.unwrap_err().code, "is_root");
}

#[test]
fn limits_are_checked_before_anything_is_written() {
    let w = World::new(json!({}));
    tree(&w.le());
    let few = Limits { chunk: 16, max_entries: 3, max_bytes: 1 << 20 };
    let e = run(&w.le(), "proj", w.remote(), "d", false, few).0.unwrap_err();
    assert_eq!(e.code, "too_large");
    assert!(e.text.contains("copyMaxEntries"), "{}", e.text);
    let small = Limits { chunk: 16, max_entries: 100, max_bytes: 74 };
    let e = run(&w.le(), "proj", w.remote(), "d", true, small).0.unwrap_err();
    assert!(e.text.contains("crossCopyMaxBytes"), "{}", e.text);
    assert!(names(w.remote(), "").is_empty());
    check_tree(&w.le(), "proj");
    // The settings give the bounds: chunk = min(readMaxBytes, writeMaxBytes).
    let s: Settings = serde_json::from_value(json!({"readMaxBytes": 100, "writeMaxBytes": 40, "copyMaxEntries": 7, "crossCopyMaxBytes": 9})).unwrap();
    let l = Limits::from_settings(&s);
    assert_eq!((l.chunk, l.max_entries, l.max_bytes), (40, 7, 9));
    assert_eq!(Settings::default().cross_copy_max_bytes, 8 * 1024 * 1024 * 1024);
}

#[test]
fn cancel_stops_the_copy_and_leaves_nothing() {
    let w = World::new(json!({}));
    tree(&w.le());
    for mv in [false, true] {
        let cancel = AtomicBool::new(false);
        let mut n = 0;
        let r = transfer(&w.le(), "proj", w.remote(), "dest", mv, limits(16), &cancel, &mut |_| {
            n += 1;
            if n == 2 {
                cancel.store(true, Ordering::SeqCst);
            }
        });
        assert_eq!(r.unwrap_err().code, CANCELLED);
        assert!(names(w.remote(), "").is_empty());
        check_tree(&w.le(), "proj");
    }
    // Cancelled before it starts: nothing at all.
    let cancel = AtomicBool::new(true);
    assert_eq!(transfer(&w.le(), "proj/a.txt", w.remote(), "a", false, limits(16), &cancel, &mut |_| {}).unwrap_err().code, CANCELLED);
    assert!(names(w.remote(), "").is_empty());
}

#[test]
fn append_on_the_local_and_the_remote_root() {
    let mut w = World::new(json!({"writeMaxBytes": 32}));
    w.home_fs.settings.write_max_bytes = 32;
    for e in [&w.le() as &dyn End, w.remote()] {
        // Missing: created. Then each call adds at the end; overwrite is not looked at.
        let a = e.call("os_fs_write", &json!({"path": "log.txt", "data": "one\n", "append": true})).unwrap();
        assert_eq!((a["size"].as_u64(), a["total"].as_u64()), (Some(4), Some(4)));
        let a = e.call("os_fs_write", &json!({"path": "log.txt", "data": "dHdvCg==", "as": "base64", "append": true, "overwrite": false})).unwrap();
        assert_eq!(a["total"], 8);
        assert_eq!(text(e, "log.txt"), "one\ntwo\n");
        // A plain write still replaces the file.
        put(e, "log.txt", "new");
        assert_eq!(text(e, "log.txt"), "new");
        e.call("os_fs_mkdir", &json!({"path": "dir"})).unwrap();
        assert_eq!(e.call("os_fs_write", &json!({"path": "dir", "data": "x", "append": true})).unwrap_err().code, "not_a_file");
        assert_eq!(e.call("os_fs_write", &json!({"path": "../x", "data": "x", "append": true})).unwrap_err().code, "bad_path");
        assert_eq!(e.call("os_fs_write", &json!({"path": "log.txt", "data": "x", "append": "yes"})).unwrap_err().code, "bad_args");
        assert_eq!(e.call("os_fs_write", &json!({"path": "log.txt", "data": "x".repeat(33), "append": true})).unwrap_err().code, "too_large");
        assert_eq!(text(e, "log.txt"), "new");
    }
}

#[cfg(unix)]
#[test]
fn append_through_a_link_out_of_the_root_is_refused() {
    let w = World::new(json!({}));
    let outside = tempfile::NamedTempFile::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), w.home_fs.root().join("out.txt")).unwrap();
    assert_eq!(w.home_fs.call("os_fs_write", &json!({"path": "out.txt", "data": "x", "append": true})).unwrap_err().code(), "leaves_root");
    assert_eq!(std::fs::read(outside.path()).unwrap().len(), 0);
}
