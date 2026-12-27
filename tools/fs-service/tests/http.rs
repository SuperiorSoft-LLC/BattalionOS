// SPDX-License-Identifier: MPL-2.0
//! FS-REMOTE-1: the HTTP layer of bos-fs-service, end to end over a real socket on 127.0.0.1:0 (no fixed port).
//! Auth, CORS, every call, the escape forms, the body cap (413), the connection cap, and an SSE watch that delivers a
//! small event promptly.

use bos_fs_service::{start, Config, Svc};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const TOKEN: &str = "test-token-0123456789abcdef0123456789";
const ORIGIN: &str = "http://127.0.0.1:5173";

struct Svr {
    addr: SocketAddr,
    dir: tempfile::TempDir,
    _server: std::sync::Arc<tiny_http::Server>,
}

fn svr_with(settings: Value, max_conns: usize) -> Svr {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config {
        root: dir.path().join("data"),
        label: "nas".into(),
        token: TOKEN.into(),
        origins: vec![ORIGIN.into()],
        settings: serde_json::from_value(settings).unwrap(),
        bind: "127.0.0.1:0".into(),
        max_conns,
    };
    let (addr, server) = start(&cfg).unwrap();
    Svr { addr, dir, _server: server }
}

fn svr() -> Svr {
    svr_with(json!({"watchPollMs": 50}), 32)
}

struct Resp {
    status: u16,
    head: String,
    body: String,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
    fn code(&self) -> String {
        self.json()["code"].as_str().unwrap_or("").to_string()
    }
    fn has_header(&self, name: &str) -> bool {
        self.head.lines().any(|l| l.to_ascii_lowercase().starts_with(&format!("{}:", name.to_ascii_lowercase())))
    }
}

fn raw(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Resp {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    // The server may answer (413) and close before the whole body is sent: a failed write is fine then.
    let _ = s.write_all(body);
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).to_string();
    let (head, body) = text.split_once("\r\n\r\n").map(|(h, b)| (h.to_string(), b.to_string())).unwrap_or((text.clone(), String::new()));
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    Resp { status, head, body }
}

fn auth() -> String {
    format!("Bearer {TOKEN}")
}

fn call(addr: SocketAddr, cmd: &str, args: Value) -> Resp {
    let a = auth();
    raw(addr, "POST", "/v1/call", &[("Authorization", &a), ("Content-Type", "application/json")], json!({"cmd": cmd, "args": args}).to_string().as_bytes())
}

fn ok(r: &Resp) -> Value {
    assert_eq!(r.status, 200, "{} {}", r.status, r.body);
    assert_eq!(r.json()["ok"], true);
    r.json()["result"].clone()
}

fn refused(r: &Resp, status: u16, code: &str) {
    assert_eq!((r.status, r.code().as_str()), (status, code), "{}", r.body);
    assert_eq!(r.json()["ok"], false);
    assert!(r.json()["error"].as_str().unwrap().ends_with(&format!("[{code}]")), "{}", r.body);
}

#[test]
fn no_or_wrong_token_is_401_on_every_route() {
    let s = svr();
    let body = json!({"cmd": "os_fs_list", "args": {}}).to_string();
    let wrong = format!("Bearer {}x", TOKEN);
    let short = format!("Bearer {}", &TOKEN[..TOKEN.len() - 1]);
    let basic = format!("Basic {TOKEN}");
    let lower = format!("bearer{TOKEN}");
    for route in ["/v1/call", "/v1/watch", "/", "/v1/nope"] {
        refused(&raw(s.addr, "POST", route, &[], body.as_bytes()), 401, "unauthorized");
        for h in [&wrong, &short, &basic, &lower] {
            refused(&raw(s.addr, "POST", route, &[("Authorization", h)], body.as_bytes()), 401, "unauthorized");
        }
    }
    refused(&raw(s.addr, "GET", "/v1/call", &[], b""), 401, "unauthorized");
}

#[test]
fn the_token_compare_takes_any_length() {
    assert!(bos_fs_service::same(TOKEN, TOKEN));
    assert!(!bos_fs_service::same(TOKEN, &TOKEN[1..]));
    assert!(!bos_fs_service::same("", TOKEN));
    assert!(!bos_fs_service::same("a\0", "a"));
    assert!(bos_fs_service::check_token("short").is_err());
    assert!(bos_fs_service::check_token(&format!("{} x", &TOKEN[..32])).is_err());
}

#[test]
fn the_config_debug_never_shows_the_token() {
    let cfg = Config { root: "/data".into(), label: "x".into(), token: TOKEN.into(), origins: vec![], settings: Default::default(), bind: "127.0.0.1:0".into(), max_conns: 1 };
    assert!(!format!("{cfg:?}").contains(TOKEN));
}

#[test]
fn a_short_token_does_not_start() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config { root: dir.path().into(), label: "x".into(), token: "short".into(), origins: vec![], settings: Default::default(), bind: "127.0.0.1:0".into(), max_conns: 1 };
    assert!(Svc::new(&cfg).is_err());
}

#[test]
fn cors_answers_only_a_listed_origin() {
    let s = svr();
    let a = auth();
    let body = json!({"cmd": "os_fs_list", "args": {}}).to_string();
    // Listed origin: the answer carries the CORS header.
    let r = raw(s.addr, "POST", "/v1/call", &[("Authorization", &a), ("Origin", ORIGIN)], body.as_bytes());
    ok(&r);
    assert!(r.head.contains(&format!("Access-Control-Allow-Origin: {ORIGIN}")), "{}", r.head);
    // Another origin: 403 and no CORS header, even with the right token.
    for o in ["http://evil.example", "http://127.0.0.1:5174", "null", &format!("{ORIGIN}/")] {
        let r = raw(s.addr, "POST", "/v1/call", &[("Authorization", &a), ("Origin", o)], body.as_bytes());
        refused(&r, 403, "origin");
        assert!(!r.has_header("Access-Control-Allow-Origin"), "{o}: {}", r.head);
    }
    // Preflight from a listed origin.
    let r = raw(s.addr, "OPTIONS", "/v1/call", &[("Origin", ORIGIN), ("Access-Control-Request-Method", "POST")], b"");
    assert_eq!(r.status, 204, "{}", r.head);
    assert!(r.head.contains("Access-Control-Allow-Methods: POST"));
    assert!(r.head.to_ascii_lowercase().contains("access-control-allow-headers: authorization, content-type"));
    let r = raw(s.addr, "OPTIONS", "/v1/call", &[("Origin", "http://evil.example")], b"");
    refused(&r, 403, "origin");
    assert!(!r.has_header("Access-Control-Allow-Origin"));
}

#[test]
fn every_call_answers_as_the_os_does() {
    let s = svr();
    let a = s.addr;
    ok(&call(a, "os_fs_mkdir", json!({"path": "docs"})));
    assert_eq!(ok(&call(a, "os_fs_write", json!({"path": "docs/a.txt", "data": "hello"})))["size"], 5);
    refused(&call(a, "os_fs_write", json!({"path": "docs/a.txt", "data": "x", "overwrite": false})), 409, "exists");
    assert_eq!(ok(&call(a, "os_fs_write", json!({"path": "docs/b.bin", "data": "//79", "as": "base64"})))["size"], 3);
    let r = ok(&call(a, "os_fs_read", json!({"path": "docs/a.txt"})));
    assert_eq!((r["data"].as_str(), r["eof"].as_bool()), (Some("hello"), Some(true)));
    assert_eq!(ok(&call(a, "os_fs_read", json!({"path": "docs/b.bin", "as": "base64"})))["data"], "//79");
    refused(&call(a, "os_fs_read", json!({"path": "docs/b.bin"})), 400, "not_text");
    refused(&call(a, "os_fs_read", json!({"path": "docs"})), 409, "not_a_file");
    let names: Vec<String> = ok(&call(a, "os_fs_list", json!({"path": "docs"})))["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["a.txt", "b.bin"]);
    refused(&call(a, "os_fs_list", json!({"path": "docs/a.txt"})), 409, "not_a_folder");
    ok(&call(a, "os_fs_list", json!({})));

    // stat: display is root-relative, never the server's path.
    let st = ok(&call(a, "os_fs_stat", json!({"path": "docs/a.txt"})));
    assert_eq!((st["kind"].as_str(), st["size"].as_u64(), st["display"].as_str()), (Some("file"), Some(5), Some("nas/docs/a.txt")));
    assert_eq!(ok(&call(a, "os_fs_stat", json!({"path": ""})))["display"], "nas");
    assert_eq!(ok(&call(a, "os_fs_stat", json!({})))["display"], "nas");
    let server_path = s.dir.path().to_string_lossy().to_string();
    for p in ["docs", "docs/a.txt", ""] {
        let body = call(a, "os_fs_stat", json!({"path": p})).body;
        assert!(!body.contains(&server_path) && !body.contains("data/docs") && !body.contains("\\\\?\\"), "{body}");
    }

    ok(&call(a, "os_fs_copy", json!({"from": "docs/a.txt", "to": "docs/c.txt"})));
    ok(&call(a, "os_fs_rename", json!({"from": "docs/c.txt", "to": "docs/d.txt"})));
    refused(&call(a, "os_fs_stat", json!({"path": "docs/c.txt"})), 404, "not_found");
    ok(&call(a, "os_fs_delete", json!({"path": "docs/d.txt"})));
    refused(&call(a, "os_fs_delete", json!({"path": "docs/d.txt"})), 404, "not_found");
    refused(&call(a, "os_fs_delete", json!({"path": "docs"})), 409, "not_empty");
    refused(&call(a, "os_fs_delete", json!({"path": ""})), 409, "is_root");

    // Trash: delete-only on a remote root, a typed refusal; the file stays.
    refused(&call(a, "os_fs_trash", json!({"path": "docs/a.txt"})), 501, "unsupported");
    ok(&call(a, "os_fs_stat", json!({"path": "docs/a.txt"})));
    ok(&call(a, "os_fs_delete", json!({"path": "docs", "recursive": true})));

    // Not file calls, and watches belong to /v1/watch.
    refused(&call(a, "os_fs_watch", json!({"path": ""})), 400, "bad_args");
    refused(&call(a, "os_fs_unwatch", json!({"watch": "w-1"})), 400, "bad_args");
    refused(&call(a, "os_win_close", json!({})), 400, "bad_args");
    refused(&call(a, "os_fs_list", json!({"path": 5})), 400, "bad_args");
    let au = auth();
    refused(&raw(a, "POST", "/v1/call", &[("Authorization", &au)], b"not json"), 400, "bad_args");
    refused(&raw(a, "GET", "/v1/call", &[("Authorization", &au)], b""), 404, "no_route");
    refused(&raw(a, "POST", "/v1/other", &[("Authorization", &au)], b"{}"), 404, "no_route");
}

#[test]
fn escape_forms_are_refused_for_every_call() {
    let s = svr();
    let a = s.addr;
    ok(&call(a, "os_fs_write", json!({"path": "in.txt", "data": "x"})));
    let forms = [
        "..", "../", "../etc/passwd", "../../etc/passwd", "a/../../x", "a/..", "./a", "a/./b", "/etc/passwd", "/", "//srv/share",
        "\\etc\\passwd", "a\\..\\..\\x", "C:/Windows", "C:", "c:x", "\\\\?\\C:\\x", "\\\\srv\\share", "a//b", "a/", "CON", "nul.txt",
        "com1", "a/LPT1/b", "a\0b", "a\nb", "a\rb", "a\tb", "x ", "x.", "a:stream", "%2e%2e/x", "~/x",
    ];
    let mut n = 0;
    for f in forms {
        for (cmd, args) in [
            ("os_fs_read", json!({"path": f})),
            ("os_fs_list", json!({"path": f})),
            ("os_fs_stat", json!({"path": f})),
            ("os_fs_write", json!({"path": f, "data": "x"})),
            ("os_fs_mkdir", json!({"path": f})),
            ("os_fs_delete", json!({"path": f})),
            ("os_fs_copy", json!({"from": "in.txt", "to": f})),
            ("os_fs_rename", json!({"from": f, "to": "z.txt"})),
        ] {
            let r = call(a, cmd, args);
            // `%2e%2e/x` and `~/x` are plain names (nothing decodes them): inside the root, so not found or made.
            if f == "%2e%2e/x" || f == "~/x" {
                assert_ne!(r.status, 200, "{cmd} {f:?} should not exist");
                continue;
            }
            assert!(r.status == 400 || r.status == 403 || (r.status == 409 && r.code() == "is_root"), "{cmd} {f:?}: {} {}", r.status, r.body);
            n += 1;
        }
    }
    assert!(n > 200);
    // Nothing escaped: the folder around the root holds only the root.
    let around: Vec<_> = std::fs::read_dir(s.dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(around, vec![std::ffi::OsString::from("data")]);
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_root_leaves_root() {
    let s = svr();
    let root = s.dir.path().join("data");
    let outside = s.dir.path().join("secret.txt");
    std::fs::write(&outside, "s").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("out.txt")).unwrap();
    std::os::unix::fs::symlink(s.dir.path(), root.join("outdir")).unwrap();
    refused(&call(s.addr, "os_fs_read", json!({"path": "out.txt"})), 403, "leaves_root");
    refused(&call(s.addr, "os_fs_list", json!({"path": "outdir"})), 403, "leaves_root");
    refused(&call(s.addr, "os_fs_write", json!({"path": "outdir/x.txt", "data": "x"})), 403, "leaves_root");
    assert!(!s.dir.path().join("x.txt").exists());
}

#[test]
fn a_body_over_the_cap_is_413() {
    let s = svr_with(json!({"writeMaxBytes": 1024}), 32);
    let a = auth();
    // Content-Length over the cap: refused before the body is read.
    let r = raw(s.addr, "POST", "/v1/call", &[("Authorization", &a)], &vec![b' '; 2 * 1024 * 1024]);
    refused(&r, 413, "too_large");
    // A write over writeMaxBytes inside the body cap: the OS's own too_large.
    let data = "x".repeat(2048);
    refused(&call(s.addr, "os_fs_write", json!({"path": "big.txt", "data": data})), 413, "too_large");
    assert!(!s.dir.path().join("data/big.txt").exists());
    // Chunked (no Content-Length): refused while reading.
    let mut t = TcpStream::connect(s.addr).unwrap();
    t.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let chunk = vec![b' '; 256 * 1024];
    let _ = t.write_all(format!("POST /v1/call HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: {a}\r\nTransfer-Encoding: chunked\r\n\r\n").as_bytes());
    for _ in 0..4 {
        let _ = t.write_all(format!("{:x}\r\n", chunk.len()).as_bytes());
        let _ = t.write_all(&chunk);
        let _ = t.write_all(b"\r\n");
    }
    let _ = t.write_all(b"0\r\n\r\n");
    let mut out = Vec::new();
    let _ = t.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out);
    // The service stops reading at the cap and answers 413; on Windows, closing a socket with unread input resets it,
    // which can discard that answer before the client reads it. Either way the body was not taken.
    assert!(text.is_empty() || text.starts_with("HTTP/1.1 413"), "{text}");
}

/// Open a watch stream and read its lines on a thread: (the stream, a channel of lines).
fn watch(addr: SocketAddr, path: &str, origin: Option<&str>) -> (TcpStream, std::sync::mpsc::Receiver<String>) {
    let mut s = TcpStream::connect(addr).unwrap();
    let body = json!({"path": path}).to_string();
    let o = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
    s.write_all(format!("POST /v1/watch HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\n{o}Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let r = s.try_clone().unwrap();
    std::thread::spawn(move || {
        for l in BufReader::new(r).lines() {
            match l {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    (s, rx)
}

fn wait_for(rx: &std::sync::mpsc::Receiver<String>, within: Duration, f: impl Fn(&str) -> bool) -> Option<String> {
    let end = Instant::now() + within;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(l) if f(&l) => return Some(l),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

#[test]
fn sse_watch_delivers_a_small_event_promptly() {
    let s = svr();
    let (_stream, rx) = watch(s.addr, "", Some(ORIGIN));
    assert!(wait_for(&rx, Duration::from_secs(5), |l| l.starts_with("HTTP/1.1 200")).is_some());
    assert!(wait_for(&rx, Duration::from_secs(5), |l| l.eq_ignore_ascii_case(&format!("Access-Control-Allow-Origin: {ORIGIN}"))).is_some());
    assert!(wait_for(&rx, Duration::from_secs(5), |l| l == "event: ready").is_some());
    let ready = wait_for(&rx, Duration::from_secs(5), |l| l.starts_with("data:")).unwrap();
    let id = serde_json::from_str::<Value>(&ready[5..]).unwrap()["watch"].as_str().unwrap().to_string();
    let t = Instant::now();
    ok(&call(s.addr, "os_fs_write", json!({"path": "new.txt", "data": "x"})));
    let ev = wait_for(&rx, Duration::from_secs(3), |l| l.starts_with("data:") && l.contains("new.txt")).expect("the created event arrives");
    // Poll is 50 ms: a small event must not sit in a buffer.
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    let ev: Value = serde_json::from_str(&ev[5..]).unwrap();
    assert_eq!((ev["path"].as_str(), ev["change"].as_str(), ev["watch"].as_str()), (Some("new.txt"), Some("created"), Some(id.as_str())));
    ok(&call(s.addr, "os_fs_delete", json!({"path": "new.txt"})));
    assert!(wait_for(&rx, Duration::from_secs(3), |l| l.contains("\"removed\"")).is_some());
}

#[test]
fn watch_refusals_and_the_caps() {
    let s = svr_with(json!({"watchPollMs": 50, "watchMax": 1}), 2);
    let au = auth();
    refused(&raw(s.addr, "POST", "/v1/watch", &[("Authorization", &au)], json!({"path": "../x"}).to_string().as_bytes()), 400, "bad_path");
    refused(&raw(s.addr, "POST", "/v1/watch", &[("Authorization", &au)], json!({"path": "nope"}).to_string().as_bytes()), 404, "not_found");
    refused(&raw(s.addr, "POST", "/v1/watch", &[("Authorization", &au)], json!({"path": 3}).to_string().as_bytes()), 400, "bad_args");
    let (first, rx) = watch(s.addr, "", None);
    assert!(wait_for(&rx, Duration::from_secs(5), |l| l == "event: ready").is_some());
    // watchMax = 1: a second stream is refused.
    refused(&raw(s.addr, "POST", "/v1/watch", &[("Authorization", &au)], b"{}"), 429, "too_many_watches");
    // Closing the stream is the unwatch: the slot comes back.
    drop(first);
    drop(rx);
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let (st, rx) = watch(s.addr, "", None);
        if wait_for(&rx, Duration::from_secs(2), |l| l == "event: ready").is_some() {
            drop(st);
            break;
        }
        assert!(Instant::now() < end, "the watch slot never came back");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn the_connection_cap_answers_busy() {
    let s = svr_with(json!({"watchPollMs": 50}), 1);
    let (_held, rx) = watch(s.addr, "", None);
    assert!(wait_for(&rx, Duration::from_secs(5), |l| l == "event: ready").is_some());
    refused(&call(s.addr, "os_fs_list", json!({})), 429, "busy");
}

/// FS-REMOTE-4: a page in a plain browser (the Files or Writer dev server on 127.0.0.1:<vite port>) calls the service
/// straight: the watch stream answers its origin too, `localhost` is a different origin, and a list of dev ports parses.
#[test]
fn cors_serves_the_browser_dev_origin_on_both_routes() {
    let s = svr();
    let a = auth();
    // The preflight a browser sends before POST /v1/watch with a bearer token.
    let r = raw(s.addr, "OPTIONS", "/v1/watch", &[("Origin", ORIGIN), ("Access-Control-Request-Method", "POST"), ("Access-Control-Request-Headers", "authorization, content-type")], b"");
    assert_eq!(r.status, 204, "{}", r.head);
    assert!(r.head.contains(&format!("Access-Control-Allow-Origin: {ORIGIN}")), "{}", r.head);
    // The SSE stream itself carries the CORS header (else the browser hides every event).
    let mut t = TcpStream::connect(s.addr).unwrap();
    t.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let body = json!({"path": ""}).to_string();
    write!(t, "POST /v1/watch HTTP/1.1\r\nHost: {}\r\nAuthorization: {a}\r\nOrigin: {ORIGIN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", s.addr, body.len()).unwrap();
    let mut rd = BufReader::new(t);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        rd.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        head.push_str(&line);
    }
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains(&format!("Access-Control-Allow-Origin: {ORIGIN}")), "{head}");
    // `localhost` is not `127.0.0.1` to a browser: refused unless listed too.
    let r = raw(s.addr, "OPTIONS", "/v1/watch", &[("Origin", "http://localhost:5173")], b"");
    refused(&r, 403, "origin");
    assert_eq!(bos_fs_service::parse_origins(" http://127.0.0.1:5173/, http://127.0.0.1:5174 ,"), vec!["http://127.0.0.1:5173", "http://127.0.0.1:5174"]);
}

/// REF-ERR-2: every code that `status_of` names is in `FsErrorCode` (fs.schema.json), and every schema code has a status
/// (the default 500 for the rest). The keys are read from `status_of`'s own source, so a new arm is checked too.
#[test]
fn ref_err_2_status_of_names_only_schema_codes() {
    let schema: serde_json::Value = serde_json::from_str(include_str!("../../../crates/battalion-app-api/schemas/fs.schema.json")).unwrap();
    let codes: Vec<String> = schema["$defs"]["FsErrorCode"]["enum"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
    let src = include_str!("../src/lib.rs");
    let start = src.find("pub fn status_of(").expect("status_of in src/lib.rs");
    let body = &src[start..start + src[start..].find("\n}").expect("end of status_of")];
    let keys: Vec<&str> = body.split('"').skip(1).step_by(2).collect();
    assert!(keys.len() > 10, "read too few keys from status_of: {keys:?}");
    for k in &keys {
        assert!(codes.iter().any(|c| c == k), "status_of names '{k}', which is not in FsErrorCode");
    }
    for c in &codes {
        let s = bos_fs_service::status_of(c);
        assert!((400..600).contains(&s), "{c} -> {s}");
    }
}

/// FS-PRIVATE-1: the OS's default private folders are places in BattalionOS Files; a served folder hides only what its settings name.
#[test]
fn a_served_folder_hides_only_what_its_own_settings_name() {
    use bos_fs_service::settings_from;
    assert!(settings_from(None).unwrap().private.is_empty());
    assert!(settings_from(Some(r#"{"listMax": 5}"#)).unwrap().private.is_empty());
    assert_eq!(settings_from(Some(r#"{"private": ["a\\b/"]}"#)).unwrap().private, ["a/b"]);
    assert!(settings_from(Some(r#"{"private": ["../x"]}"#)).is_err());
}
