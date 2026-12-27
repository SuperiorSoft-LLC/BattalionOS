// SPDX-License-Identifier: MPL-2.0
//! FS-REMOTE-2: roots. `os_fs_roots`, the optional `root` argument, a remote root backed by a real bos-fs-service running in
//! this process on 127.0.0.1:0 (no Docker, no fixed port), the token kept out of every answer, and non-loopback urls refused.

use battalion_host::openwith::Opens;
use battalion_host::paths::Paths;
use battalion_host::roots::{check_url, Roots, Target};
use serde_json::{json, Value};
use std::sync::mpsc;
use std::time::Duration;

const TOKEN: &str = "roots-test-token-0123456789abcdef01234567";

struct Svc {
    url: String,
    _dir: tempfile::TempDir,
    _server: std::sync::Arc<tiny_http::Server>,
}

fn service() -> Svc {
    let dir = tempfile::tempdir().unwrap();
    let cfg = bos_fs_service::Config {
        root: dir.path().join("data"),
        label: "nas".into(),
        token: TOKEN.into(),
        origins: vec![],
        settings: serde_json::from_value(json!({"watchPollMs": 50})).unwrap(),
        bind: "127.0.0.1:0".into(),
        max_conns: 8,
    };
    let (addr, server) = bos_fs_service::start(&cfg).unwrap();
    Svc { url: format!("http://{addr}"), _dir: dir, _server: server }
}

/// An OS home with `os.json` naming `entries` as `fs.roots`, and a token file `nas.token` beside it.
fn os(entries: Value, token: &str) -> (tempfile::TempDir, Paths) {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("nas.token"), token).unwrap();
    std::fs::write(home.path().join("os.json"), json!({"fs": {"roots": entries}}).to_string()).unwrap();
    let p = Paths::new(home.path());
    (home, p)
}

fn remote_roots(url: &str, token: &str) -> (tempfile::TempDir, Roots) {
    let (home, p) = os(json!([{"id": "nas", "label": "Home NAS", "url": url, "tokenFile": "nas.token"}]), token);
    let r = Roots::load(&p);
    assert!(r.refused.is_empty(), "{:?}", r.refused);
    (home, r)
}

fn on<'a>(roots: &'a Roots, root: &str) -> &'a battalion_host::roots::Remote {
    match roots.target(&json!({"root": root})).unwrap() {
        Target::Remote(r) => r,
        _ => panic!("not a remote root"),
    }
}

#[test]
fn no_root_null_or_local_is_the_local_root() {
    let roots = Roots::default();
    for a in [json!({}), json!({"path": "a"}), json!({"root": null}), json!({"root": "local"}), Value::Null] {
        assert!(matches!(roots.target(&a), Ok(Target::Local)), "{a}");
    }
    assert_eq!(roots.target(&json!({"root": "nas"})).err().unwrap().code, "no_root");
    assert_eq!(roots.target(&json!({"root": 3})).err().unwrap().code, "bad_args");
}

#[test]
fn roots_are_listed_local_first_without_url_or_token() {
    let s = service();
    let (_h, roots) = remote_roots(&s.url, TOKEN);
    let l = roots.list();
    assert_eq!(l[0], json!({"id": "local", "label": "This device", "kind": "local", "writable": true, "trash": cfg!(windows)}));
    assert_eq!(l[1], json!({"id": "nas", "label": "Home NAS", "kind": "remote", "writable": true, "trash": false}));
    assert_eq!(l.as_array().unwrap().len(), 2);
    let text = l.to_string();
    assert!(!text.contains(TOKEN) && !text.contains("127.0.0.1") && !text.contains("token"), "{text}");
    // With no fs.roots at all: the local root only.
    let (_h2, p) = os(json!([]), TOKEN);
    assert_eq!(Roots::load(&p).list().as_array().unwrap().len(), 1);
}

#[test]
fn non_loopback_and_bad_entries_are_refused() {
    for u in ["http://203.0.113.5:47310", "http://localhost:47310", "https://127.0.0.1:47310", "http://127.0.0.1", "http://127.0.0.1:0", "http://127.0.0.1:47310/x", "http://u@127.0.0.1:1", "http://127.0.0.1.evil.com:80", "http://0.0.0.0:80", "ftp://127.0.0.1:21"] {
        assert!(check_url(u).is_err(), "{u}");
    }
    assert_eq!(check_url("http://127.0.0.1:47310/").unwrap(), "http://127.0.0.1:47310");
    assert_eq!(check_url("http://[::1]:47310").unwrap(), "http://[::1]:47310");
    let (_h, p) = os(
        json!([
            {"id": "far", "url": "http://198.51.100.2:47310", "tokenFile": "nas.token"},
            {"id": "local", "url": "http://127.0.0.1:1", "tokenFile": "nas.token"},
            {"id": "Bad Id", "url": "http://127.0.0.1:1", "tokenFile": "nas.token"},
            {"id": "nt", "url": "http://127.0.0.1:1", "tokenFile": ""},
            {"id": "ok", "url": "http://127.0.0.1:1", "tokenFile": "nas.token"},
            {"id": "ok", "url": "http://127.0.0.1:2", "tokenFile": "nas.token"},
            {"url": "http://127.0.0.1:1"}
        ]),
        TOKEN,
    );
    let r = Roots::load(&p);
    assert_eq!(r.remotes.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["ok"]);
    assert_eq!(r.refused.len(), 6, "{:?}", r.refused);
    assert_eq!(r.target(&json!({"root": "far"})).err().unwrap().code, "no_root");
}

#[test]
fn remote_calls_go_to_the_service() {
    let s = service();
    let (_h, roots) = remote_roots(&s.url, TOKEN);
    let nas = on(&roots, "nas");
    nas.call("os_fs_mkdir", &json!({"root": "nas", "path": "docs"})).unwrap();
    assert_eq!(nas.call("os_fs_write", &json!({"root": "nas", "path": "docs/a.txt", "data": "hello"})).unwrap(), json!({"size": 5}));
    let list = nas.call("os_fs_list", &json!({"root": "nas", "path": "docs"})).unwrap();
    assert_eq!(list["entries"][0]["name"], "a.txt");
    assert_eq!(nas.call("os_fs_read", &json!({"root": "nas", "path": "docs/a.txt"})).unwrap()["data"], "hello");
    let st = nas.call("os_fs_stat", &json!({"root": "nas", "path": "docs/a.txt"})).unwrap();
    assert_eq!(st["display"], "nas/docs/a.txt");
    nas.call("os_fs_copy", &json!({"root": "nas", "from": "docs/a.txt", "to": "docs/b.txt"})).unwrap();
    nas.call("os_fs_rename", &json!({"root": "nas", "from": "docs/b.txt", "to": "docs/c.txt"})).unwrap();
    nas.call("os_fs_delete", &json!({"root": "nas", "path": "docs/c.txt"})).unwrap();
    assert_eq!(nas.call("os_fs_stat", &json!({"root": "nas", "path": "docs/c.txt"})).unwrap_err().code, "not_found");
}

#[test]
fn service_refusals_keep_their_typed_code() {
    let s = service();
    let (_h, roots) = remote_roots(&s.url, TOKEN);
    let nas = on(&roots, "nas");
    let cases = [
        ("os_fs_read", json!({"path": "../etc/passwd"}), "bad_path"),
        ("os_fs_read", json!({"path": "nope.txt"}), "not_found"),
        ("os_fs_delete", json!({"path": ""}), "is_root"),
        ("os_fs_trash", json!({"path": "x"}), "unsupported"),
        ("os_fs_watch", json!({"path": ""}), "bad_args"),
        ("os_fs_roots", json!({}), "bad_args"),
    ];
    for (cmd, args, code) in cases {
        let e = nas.call(cmd, &args).unwrap_err();
        assert_eq!(e.code, code, "{cmd} {args}: {e}");
        assert!(e.to_string().ends_with(&format!(" [{code}]")), "{e}");
        assert!(!e.to_string().contains(" [") || e.to_string().matches(" [").count() == 1, "doubled code: {e}");
    }
    nas.call("os_fs_write", &json!({"path": "a.txt", "data": "x"})).unwrap();
    assert_eq!(nas.call("os_fs_write", &json!({"path": "a.txt", "data": "x", "overwrite": false})).unwrap_err().code, "exists");
}

#[test]
fn a_wrong_or_missing_token_is_unauthorized_and_never_shown() {
    let s = service();
    let wrong = "wrong-token-0123456789abcdef0123456789abc";
    let (_h, roots) = remote_roots(&s.url, wrong);
    let e = on(&roots, "nas").call("os_fs_list", &json!({})).unwrap_err();
    assert_eq!(e.code, "unauthorized");
    assert!(!e.to_string().contains(wrong) && !e.to_string().contains(TOKEN), "{e}");
    let (h, roots) = remote_roots(&s.url, TOKEN);
    std::fs::remove_file(h.path().join("nas.token")).unwrap();
    let e = on(&roots, "nas").call("os_fs_list", &json!({})).unwrap_err();
    assert_eq!(e.code, "unauthorized");
    assert!(!e.to_string().contains("nas.token") && !e.to_string().contains(&h.path().display().to_string()), "{e}");
}

#[test]
fn the_token_never_appears_in_a_reply() {
    let s = service();
    let (_h, roots) = remote_roots(&s.url, TOKEN);
    let nas = on(&roots, "nas");
    // A file whose name and text are the token itself: the host withholds the answer rather than show it.
    nas.call("os_fs_write", &json!({"path": "t.txt", "data": TOKEN})).unwrap();
    let e = nas.call("os_fs_read", &json!({"path": "t.txt"})).unwrap_err();
    assert!(!e.to_string().contains(TOKEN), "{e}");
    let mut replies = vec![roots.list().to_string()];
    for (cmd, args) in [("os_fs_list", json!({})), ("os_fs_stat", json!({"path": "t.txt"})), ("os_fs_read", json!({"path": "../x"})), ("os_fs_trash", json!({"path": "t.txt"}))] {
        replies.push(match nas.call(cmd, &args) {
            Ok(v) => v.to_string(),
            Err(e) => e.to_string(),
        });
    }
    assert!(format!("{nas:?}").find(TOKEN).is_none());
    for r in replies {
        assert!(!r.contains(TOKEN), "{r}");
    }
}

#[test]
fn an_unreachable_service_is_unreachable() {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(); // bound then freed
    let (_h, roots) = remote_roots(&format!("http://127.0.0.1:{port}"), TOKEN);
    let e = on(&roots, "nas").call("os_fs_list", &json!({})).unwrap_err();
    assert_eq!(e.code, "unreachable", "{e}");
}

#[test]
fn a_remote_watch_streams_changes_until_dropped() {
    let s = service();
    let (_h, roots) = remote_roots(&s.url, TOKEN);
    let nas = on(&roots, "nas");
    let (tx, rx) = mpsc::channel();
    let w = nas.watch("", move |c| drop(tx.send(c))).unwrap();
    nas.call("os_fs_write", &json!({"path": "new.txt", "data": "x"})).unwrap();
    // The watched folder itself reports `changed` too; the new file's event must come.
    let want = json!({"path": "new.txt", "change": "created"});
    loop {
        if rx.recv_timeout(Duration::from_secs(10)).expect("a change") == want {
            break;
        }
    }
    drop(w);
    std::thread::sleep(Duration::from_millis(300));
    nas.call("os_fs_write", &json!({"path": "later.txt", "data": "x"})).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(rx.try_iter().all(|c| c["path"] != "later.txt"), "a dropped watch kept streaming");
    // A refused watch path is refused at once with its code.
    assert_eq!(nas.watch("../x", |_| {}).err().unwrap().code, "bad_path");
}

#[test]
fn open_with_grants_are_of_the_local_root() {
    let mut o = Opens::default();
    o.deliver("notes", "docs/a.md", false);
    assert!(o.grant_allows("notes", "os_fs_read", &json!({"path": "docs/a.md"})));
    assert!(o.grant_allows("notes", "os_fs_read", &json!({"path": "docs/a.md", "root": "local"})));
    assert!(o.grant_allows("notes", "os_fs_stat", &json!({"path": "docs/a.md", "root": null})));
    assert!(!o.grant_allows("notes", "os_fs_read", &json!({"path": "docs/a.md", "root": "nas"})));
    assert!(!o.grant_allows("notes", "os_fs_read", &json!({"path": "docs/a.md", "root": 1})));
}

/// REF-ERR-2: the fs error-code tables are one list. `FsErrorCode` in fs.schema.json == `roots::KNOWN_CODES` (as sets), and
/// every `FsError::code` is in it. The variant list below is an exhaustive match, so a new `FsError` variant fails to compile
/// here until it is added. (The keys of bos-fs-service's `status_of` are checked in tools/fs-service/tests/http.rs.)
#[test]
fn ref_err_2_fs_error_codes_are_one_list() {
    use battalion_fs::FsError;
    use std::collections::BTreeSet;
    let v: Value = serde_json::from_str(battalion_app_api::schemas::FS_JSON).unwrap();
    let schema: BTreeSet<String> = v["$defs"]["FsErrorCode"]["enum"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
    let known: BTreeSet<String> = battalion_host::roots::KNOWN_CODES.iter().map(|s| s.to_string()).collect();
    assert_eq!(schema, known, "FsErrorCode (fs.schema.json) and roots::KNOWN_CODES differ");
    assert_eq!(battalion_host::roots::KNOWN_CODES.len(), known.len(), "KNOWN_CODES has a duplicate");
    fn every(e: &FsError) {
        match e {
            FsError::NoRoot(_) | FsError::BadPath(_) | FsError::LeavesRoot | FsError::NotFound | FsError::NotAFolder | FsError::NotAFile
            | FsError::NotText | FsError::TooManyWatches(_) | FsError::NoSuchWatch | FsError::BadArgs(_) | FsError::Io(_) | FsError::IsRoot
            | FsError::Exists | FsError::TooLarge(_) | FsError::NotEmpty | FsError::Private | FsError::HoldsPrivate => {}
        }
    }
    let all = [
        FsError::NoRoot(String::new()), FsError::BadPath(String::new()), FsError::LeavesRoot, FsError::NotFound, FsError::NotAFolder,
        FsError::NotAFile, FsError::NotText, FsError::TooManyWatches(1), FsError::NoSuchWatch, FsError::BadArgs(String::new()),
        FsError::Io(String::new()), FsError::IsRoot, FsError::Exists, FsError::TooLarge(String::new()), FsError::NotEmpty,
        FsError::Private, FsError::HoldsPrivate,
    ];
    for e in &all {
        every(e);
        assert!(schema.contains(e.code()), "FsError::code '{}' is not in FsErrorCode", e.code());
    }
}

/// REF-RC-3: the shared contract of the two file-service clients (fixtures/fs-remote-answers.json), the `host` column. A
/// stand-in service on 127.0.0.1:0 gives each fixture answer in turn; the OS's client must give the case's code. The
/// `browser` column is checked against the same answers by packages/app-api/test/remote.test.ts.
#[test]
fn ref_rc_3_the_shared_answers_give_the_host_codes() {
    let table: Value = serde_json::from_str(include_str!("../../../fixtures/fs-remote-answers.json")).unwrap();
    let cases = table["cases"].as_array().unwrap().clone();
    assert!(cases.len() >= 5);
    let server = std::sync::Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
    let url = format!("http://{}", server.server_addr().to_ip().unwrap());
    let srv = server.clone();
    let answers = cases.clone();
    std::thread::spawn(move || {
        for c in answers {
            let Ok(req) = srv.recv() else { return };
            let body = c["body"].as_str().unwrap().to_string();
            let _ = req.respond(tiny_http::Response::from_string(body).with_status_code(c["status"].as_u64().unwrap() as u16));
        }
    });
    let (_h, roots) = remote_roots(&url, TOKEN);
    let nas = on(&roots, "nas");
    for c in &cases {
        let e = nas.call("os_fs_read", &json!({"path": "a.txt"})).unwrap_err();
        assert_eq!(e.code, c["host"].as_str().unwrap(), "{c}: {e}");
    }
}
