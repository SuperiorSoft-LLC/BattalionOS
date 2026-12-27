// SPDX-License-Identifier: MPL-2.0
//! WEB-2: the gateway on a real (temporary) home, port 0, no window: calls over HTTP and the WebSocket, the error-code mapping,
//! events pushed and resumed by `seq`, the refusals (another Host or Origin, a non-loopback listen with login off, login on
//! before web sign-in), static files, and the PARITY rule: a command answers byte for byte the same through the ShellApi the
//! desktop's Tauri adapter calls and over `/v1/ws`, and its events carry the same payloads.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::caps::Event;
use battalion_host::shell::{access, CoreParts, NoHooks, ShellApi, ShellCore, ShellCtx};
use battalion_host::{Paths, Principal, Transport};
use battalion_server::{Gateway, WebSettings};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::Message;

type Ws = tungstenite::WebSocket<MaybeTlsStream<TcpStream>>;

const APP: &str = "files-probe";

/// A shell on a temp home (a users registry, login off; one page app holding files.read and files.write), as the WEB-1 tests
/// build it: no window, no capability server. The owner's Files root is in the temp dir (WEB-FIX-13: unpinned, the PARITY
/// test's parity-wire.txt landed in the real `<USERPROFILE>/BattalionOS Files`).
fn shell(home: &std::path::Path) -> Arc<ShellApi> {
    let paths = Paths::new(home.join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &home.join("owner-files"));
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    let vdir = paths.version_dir(APP, "1.0.0").unwrap();
    std::fs::create_dir_all(vdir.join("ui")).unwrap();
    std::fs::write(vdir.join("ui/index.html"), "<!doctype html>").unwrap();
    let manifest = json!({
        "manifest": 1, "id": APP, "name": "Files Probe", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "ui": {"entry": "ui/index.html"}, "permissions": ["files.read", "files.write"]
    });
    std::fs::write(vdir.join("app.json"), manifest.to_string()).unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    battalion_host::store::write_json(&paths.current_json(APP).unwrap(), &cur).unwrap();
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login, _) = battalion_host::auth::start(&paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login,
        auth: battalion_host::auth::Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault: battalion_host::keyvault::KeyVault::open(&paths),
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(&paths)),
        openwith: battalion_host::modules::openwith_slot(&paths),
        catalog: battalion_host::modules::openwith_slot(&paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(NoHooks))
}

fn loopback() -> WebSettings {
    WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }
}

/// The context the desktop's Tauri adapter builds for its main window.
fn desktop_ctx() -> ShellCtx {
    ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local }
}

/// One HTTP exchange: the status and the JSON body (`Null` when the body is not JSON).
fn http(addr: SocketAddr, raw: &str) -> (u16, Value, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    s.write_all(raw.as_bytes()).unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let text = String::from_utf8_lossy(&out).to_string();
    let status = text.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    (status, serde_json::from_str(&body).unwrap_or(Value::Null), text)
}

fn post_call(addr: SocketAddr, body: &Value) -> (u16, Value) {
    let b = body.to_string();
    let (st, v, _) = http(addr, &format!("POST /v1/call HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()));
    (st, v)
}

fn connect(addr: SocketAddr, query: &str) -> Ws {
    let (ws, _) = tungstenite::connect(format!("ws://{addr}/v1/ws{query}")).unwrap();
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    }
    ws
}

/// The next JSON text frame (pings skipped).
fn next(ws: &mut Ws) -> Value {
    loop {
        match ws.read().unwrap() {
            Message::Text(t) => return serde_json::from_str(t.as_str()).unwrap(),
            Message::Close(_) => panic!("the server closed the socket"),
            _ => {}
        }
    }
}

/// The handshake returns before the gateway has subscribed the socket, so an event emitted right after it can be missed. Emit
/// `os://probe` until this socket hears one (no sleep that depends on machine speed), then restore the long read timeout.
fn wait_subscribed(api: &battalion_host::shell::ShellApi, ws: &mut Ws) {
    for _ in 0..100 {
        api.emit("os://probe", json!({}));
        if let MaybeTlsStream::Plain(s) = ws.get_ref() {
            s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        }
        if matches!(ws.read(), Ok(Message::Text(t)) if t.as_str().contains("os://probe")) {
            if let MaybeTlsStream::Plain(s) = ws.get_ref() {
                s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            }
            return;
        }
    }
    panic!("the socket never subscribed");
}

/// Send call `{id, cmd, args}` and return its answer, collecting the events that came before it.
fn call(ws: &mut Ws, id: u64, cmd: &str, args: Value) -> (Value, Vec<Value>) {
    ws.send(Message::text(json!({"id": id, "cmd": cmd, "args": args}).to_string())).unwrap();
    let mut events = Vec::new();
    loop {
        let v = next(ws);
        if v.get("event").is_some() {
            events.push(v);
        } else {
            assert_eq!(v["id"], json!(id), "answers come back for their own call: {v}");
            return (v, events);
        }
    }
}

/// The events (and nothing else) that arrive within `wait`.
fn events_within(ws: &mut Ws, wait: Duration) -> Vec<Value> {
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        s.set_read_timeout(Some(wait)).unwrap();
    }
    let mut out = Vec::new();
    let end = Instant::now() + wait;
    while Instant::now() < end {
        match ws.read() {
            Ok(Message::Text(t)) => out.push(serde_json::from_str::<Value>(t.as_str()).unwrap()),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    out
}

#[test]
fn calls_over_http_and_the_socket_map_every_error_to_its_code() {
    let d = tempfile::tempdir().unwrap();
    let api = shell(d.path());
    let gw = Gateway::start(api.clone(), loopback(), false).unwrap();
    let addr = gw.addr();

    // Health.
    let (st, v, _) = http(addr, &format!("GET /v1/health HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    assert_eq!((st, v["ok"].as_bool(), v["value"]["status"].as_str()), (200, Some(true), Some("ok")));

    // HTTP calls: an answer, and each error with its code and status.
    let (st, v) = post_call(addr, &json!({"cmd": "os_login_status"}));
    assert_eq!((st, v["ok"].as_bool(), v["value"]["user"].as_str()), (200, Some(true), Some("owner")));
    let (st, v) = post_call(addr, &json!({"cmd": "os_no_such"}));
    assert_eq!((st, v["ok"].as_bool(), v["code"].as_str()), (404, Some(false), Some("unknown_command")));
    // UNIFY-4: with login off there is no browser session to lock and nothing could unlock one: refused.
    let (_, v) = post_call(addr, &json!({"cmd": "os_lock"}));
    assert_eq!((v["ok"].as_bool(), v["code"].as_str()), (Some(false), Some("not_available")), "{v}");
    let (st, v) = post_call(addr, &json!({"cmd": "os_local_repos", "args": [1]}));
    assert_eq!((st, v["code"].as_str()), (400, Some("bad_args")));
    let (st, v) = post_call(addr, &json!({"args": {}}));
    assert_eq!((st, v["code"].as_str()), (400, Some("bad_request")));
    // A body's own code ("... [bad_args]") comes through with its text.
    let (st, v) = post_call(addr, &json!({"cmd": "os_pc_repo_device_approve", "args": {"deviceId": "x", "enabled": true, "kind": "nope"}}));
    assert_eq!((st, v["code"].as_str()), (400, Some("bad_args")));
    assert!(v["error"].as_str().unwrap().starts_with("unknown approval switch 'nope'"), "{v}");
    // A file call for an app that is not installed: the body's code.
    let (st, v) = post_call(addr, &json!({"cmd": "os_frame_fs", "args": {"id": "not-installed", "cmd": "os_fs_list", "args": {"path": ""}}}));
    assert!(st >= 400 && v["ok"] == json!(false) && v["code"].is_string(), "{st} {v}");
    // The request's own faults.
    let (st, v, _) = http(addr, &format!("POST /v1/call HTTP/1.1\r\nHost: {addr}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{{}}"));
    assert_eq!((st, v["code"].as_str()), (415, Some("unsupported_media_type")));
    let (st, v, _) = http(addr, &format!("POST /v1/call HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: 3\r\n\r\n{{x}}"));
    assert_eq!((st, v["code"].as_str()), (400, Some("bad_request")));
    let big = WebSettings::default().max_body_bytes + 1;
    let (st, v, _) = http(addr, &format!("POST /v1/call HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {big}\r\n\r\n"));
    assert_eq!((st, v["code"].as_str()), (413, Some("too_large")));
    let (st, v, _) = http(addr, &format!("GET /v1/call HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    assert_eq!((st, v["code"].as_str()), (405, Some("method_not_allowed")));
    let (st, v, _) = http(addr, &format!("GET /v1/nope HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    assert_eq!((st, v["code"].as_str()), (404, Some("not_found")));
    let (st, v, _) = http(addr, "this is not http\r\n\r\n");
    assert_eq!((st, v["code"].as_str()), (400, Some("bad_request")));

    // The caller checks: another Host (DNS rebinding), another Origin (a page of another site); the same origin passes.
    let (st, v, _) = http(addr, "GET /v1/health HTTP/1.1\r\nHost: evil.example\r\n\r\n");
    assert_eq!((st, v["code"].as_str()), (403, Some("host")));
    let b = json!({"cmd": "os_login_status"}).to_string();
    let (st, v, _) = http(addr, &format!("POST /v1/call HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()));
    assert_eq!((st, v["code"].as_str()), (403, Some("origin")));
    let (st, v, _) = http(addr, &format!("POST /v1/call HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()));
    assert_eq!((st, v["ok"].as_bool()), (200, Some(true)));
    let mut req = format!("ws://{addr}/v1/ws").into_client_request().unwrap();
    req.headers_mut().insert("Origin", "http://evil.example".parse().unwrap());
    match tungstenite::connect(req) {
        Err(tungstenite::Error::Http(r)) => assert_eq!(r.status().as_u16(), 403),
        other => panic!("a foreign origin's upgrade must be refused, got {:?}", other.map(|_| ())),
    }

    // The socket: answers carry the caller's id; the same error codes.
    let mut ws = connect(addr, "");
    let (a, _) = call(&mut ws, 1, "os_login_status", Value::Null);
    assert_eq!((a["ok"].as_bool(), a["value"]["user"].as_str()), (Some(true), Some("owner")));
    let (a, _) = call(&mut ws, 2, "os_no_such", json!({}));
    assert_eq!((a["ok"].as_bool(), a["code"].as_str()), (Some(false), Some("unknown_command")));
    let (a, _) = call(&mut ws, 3, "os_local_repos", json!("nope"));
    assert_eq!(a["code"], "bad_args");
    ws.send(Message::text("not json")).unwrap();
    let a = next(&mut ws);
    assert_eq!((a["id"].clone(), a["code"].as_str()), (Value::Null, Some("bad_frame")));
    ws.send(Message::text(json!({"id": "s-4", "args": {}}).to_string())).unwrap();
    let a = next(&mut ws);
    assert_eq!((a["id"].as_str(), a["code"].as_str()), (Some("s-4"), Some("bad_request")));
    ws.send(Message::binary(vec![1u8, 2, 3])).unwrap();
    assert_eq!(next(&mut ws)["code"], "bad_frame");
}

/// The owner's PARITY rule (2026-12-11): the same commands through the ShellApi the Tauri adapter calls and over /v1/ws give
/// byte-identical values and the same error codes (and texts), and a pushed event carries the payload the desktop's listener sees.
#[test]
fn the_socket_answers_byte_for_byte_what_the_desktop_adapter_answers() {
    let d = tempfile::tempdir().unwrap();
    let api = shell(d.path());
    let gw = Gateway::start(api.clone(), loopback(), false).unwrap();
    let mut ws = connect(gw.addr(), "");
    let fs = |cmd: &str, args: Value| json!({"id": APP, "cmd": cmd, "args": args});
    // The write goes to a file of each transport's own (its answer, `{size}`, names no path), so neither write meets the other's
    // file still held open by the system (a virus scanner on Windows); the reads below read the one written first.
    let direct_write = api.call(&desktop_ctx(), "os_frame_fs", fs("os_fs_write", json!({"path": "parity.txt", "data": "same on both"}))).unwrap();
    let (wire_write, _) = call(&mut ws, 1000, "os_frame_fs", fs("os_fs_write", json!({"path": "parity-wire.txt", "data": "same on both"})));
    assert_eq!(serde_json::to_string(&wire_write["value"]).unwrap(), serde_json::to_string(&direct_write).unwrap(), "{wire_write}");
    // A mkdir is not idempotent (the second one is `exists`), so each transport makes a folder of its own, as the writes do.
    let direct_mkdir = api.call(&desktop_ctx(), "os_frame_fs", fs("os_fs_mkdir", json!({"path": "folder"}))).unwrap();
    let (wire_mkdir, _) = call(&mut ws, 1001, "os_frame_fs", fs("os_fs_mkdir", json!({"path": "folder-wire"})));
    assert_eq!(serde_json::to_string(&wire_mkdir["value"]).unwrap(), serde_json::to_string(&direct_mkdir).unwrap(), "{wire_mkdir}");
    let cases: Vec<(&str, Value)> = vec![
        ("os_frame_fs", fs("os_fs_list", json!({"path": ""}))),
        ("os_frame_fs", fs("os_fs_read", json!({"path": "parity.txt", "as": "text"}))),
        ("os_frame_fs", fs("os_fs_stat", json!({"path": "parity.txt"}))),
        ("os_users_list", json!({})),
        ("os_login_status", json!({})),
        ("os_sync_status", json!({})),
        ("os_keystore_status", json!({})),
        ("os_local_repos", json!({})),
        // UNIFY-4: the commands that were DESKTOP_ONLY answer the same on both: the window's identity, and with no picker of the
        // host's own the client picks (`client_picks`); an app without the permission is refused the same way.
        ("os_window_info", json!({})),
        ("os_install_from_folder", json!({})),
        ("os_local_repo_link", json!({"name": "mine"})),
        ("os_frame_pick_file", json!({"id": APP})),
        ("os_frame_pick_folder", json!({"id": APP})),
        ("os_frame_open_external", json!({"id": APP, "url": "https://example.org/"})),
        // Error cases: an unknown command, arguments of the wrong shape, a file outside the root, a missing file, an app that
        // is not installed.
        ("os_no_such", json!({})),
        ("os_users_add", json!({"id": "sam"})),
        ("os_frame_fs", fs("os_fs_read", json!({"path": "../escape.txt"}))),
        ("os_frame_fs", fs("os_fs_read", json!({"path": "missing.txt"}))),
        ("os_frame_fs", json!({"id": "not-installed", "cmd": "os_fs_list", "args": {"path": ""}})),
    ];
    for (i, (cmd, args)) in cases.into_iter().enumerate() {
        let direct = api.call(&desktop_ctx(), cmd, args.clone());
        let (wire, _) = call(&mut ws, i as u64, cmd, args.clone());
        match direct {
            Ok(v) => {
                assert_eq!(wire["ok"], json!(true), "{cmd} {args}: direct {v}, socket {wire}");
                assert_eq!(serde_json::to_string(&wire["value"]).unwrap(), serde_json::to_string(&v).unwrap(), "{cmd} {args}: the values differ");
            }
            Err(e) => {
                assert_eq!(wire["ok"], json!(false), "{cmd} {args}: direct {e:?}, socket {wire}");
                assert_eq!((wire["code"].as_str(), wire["error"].as_str()), (Some(e.code.as_str()), Some(e.message.as_str())), "{cmd} {args}");
            }
        }
    }

    // A pushed event: what the desktop's listener hears (the events its main webview gets) is what the socket sends.
    let heard: Arc<Mutex<Vec<(u64, String, Value)>>> = Arc::default();
    let h = heard.clone();
    api.events().listen(Arc::new(move |e: &Event| {
        if e.for_shell(access::MAIN) {
            h.lock().unwrap().push((e.seq, e.kind.clone(), e.data.clone()));
        }
    }));
    let (a, events) = call(&mut ws, 100, "os_frame_badge", json!({"id": APP, "count": 3}));
    assert_eq!(a["ok"], json!(true));
    let heard = heard.lock().unwrap().clone();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!(events, vec![json!({"event": heard[0].1, "seq": heard[0].0, "payload": heard[0].2})], "the event arrives before the call's answer, unchanged");
    assert_eq!(heard[0].2, json!({"id": APP, "badge": "3"}));
}

#[test]
fn events_are_pushed_and_a_reconnect_resumes_after_its_last_seq() {
    let d = tempfile::tempdir().unwrap();
    let api = shell(d.path());
    let gw = Gateway::start(api.clone(), loopback(), false).unwrap();
    let addr = gw.addr();

    // Live: an event published after the socket opened is pushed (no `since` = start at the newest, nothing replayed).
    api.emit("os://before", json!({"n": 0}));
    let mut ws = connect(addr, "");
    wait_subscribed(&api, &mut ws);
    api.emit("os://network", json!({"n": 1}));
    let first = next(&mut ws);
    assert_eq!((first["event"].as_str(), first["payload"].clone()), (Some("os://network"), json!({"n": 1})));
    let last = first["seq"].as_u64().unwrap();
    drop(ws);

    // While no socket is open: two for every window, one for main, one for another window, one app event.
    api.emit("os://a", json!({"n": 2}));
    api.emit_to("main", "os://b", json!({"n": 3}));
    api.emit_to("other-window", "os://not-mine", json!({}));
    api.events().publish("keystore", json!({"app": "event"}));
    api.emit("os://c", json!({"n": 4}));

    // Resume: exactly the shell events main hears after `last`, in seq order.
    let mut ws = connect(addr, &format!("?since={last}"));
    let got: Vec<Value> = events_within(&mut ws, Duration::from_millis(800));
    let names: Vec<&str> = got.iter().filter_map(|e| e["event"].as_str()).collect();
    assert_eq!(names, vec!["os://a", "os://b", "os://c"], "{got:?}");
    let seqs: Vec<u64> = got.iter().filter_map(|e| e["seq"].as_u64()).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]) && seqs[0] > last, "{seqs:?}");
    drop(ws);

    // A `since` past the newest (the server restarted): start at the newest, live events still come.
    let mut ws = connect(addr, "?since=999999999");
    api.emit("os://after", json!({}));
    assert_eq!(next(&mut ws)["event"], "os://after");
    // A `since` that is not a number is refused.
    let (st, v, _) = http(addr, &format!("GET /v1/ws?since=x HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"));
    assert_eq!((st, v["code"].as_str()), (400, Some("bad_request")));
}

#[test]
fn a_non_loopback_listen_is_refused_while_login_is_off_and_login_on_waits_for_web_sign_in() {
    let d = tempfile::tempdir().unwrap();
    let api = shell(d.path());
    // Refused before anything binds (no socket on 0.0.0.0 is ever opened by this test).
    let e = Gateway::start(api.clone(), WebSettings { listen: "0.0.0.0:0".into(), ..WebSettings::default() }, false).err().expect("refused");
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert!(e.to_string().contains("login is off"), "{e}");
    assert!(battalion_server::check_listen("0.0.0.0:0", true).is_ok(), "with login on the address is allowed");

    // Login on (here on loopback): no web sign-in yet, so calls and the socket answer sign_in; health still answers.
    let gw = Gateway::start(api, loopback(), true).unwrap();
    let addr = gw.addr();
    let (st, v) = post_call(addr, &json!({"cmd": "os_login_status"}));
    assert_eq!((st, v["code"].as_str()), (401, Some("sign_in")));
    match tungstenite::connect(format!("ws://{addr}/v1/ws")) {
        Err(tungstenite::Error::Http(r)) => assert_eq!(r.status().as_u16(), 401),
        other => panic!("the socket must wait for web sign-in, got {:?}", other.map(|_| ())),
    }
    let (st, _, _) = http(addr, &format!("GET /v1/health HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    assert_eq!(st, 200);
}

/// The binary refuses the same start, before it starts the core or binds anything.
#[test]
fn bos_server_refuses_a_non_loopback_listen_with_login_off() {
    let d = tempfile::tempdir().unwrap();
    let user_home = test_home::pin_user_home();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_bos-server")).args(["--home"]).arg(d.path().join("os")).args(["--listen", "0.0.0.0:0"]).env_remove("BATTALION_HOME").envs(test_home::HOME_VARS.map(|v| (v, user_home))).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("login is off"), "{err}");
}

#[test]
fn static_files_are_served_from_web_root_and_never_from_outside_it() {
    let d = tempfile::tempdir().unwrap();
    let api = shell(d.path());
    let root = api.core.paths.root().join("www");
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("index.html"), "<!doctype html><title>shell</title>").unwrap();
    std::fs::write(root.join("assets/app.js"), "export {}").unwrap();
    std::fs::write(api.core.paths.root().join("secret.txt"), "outside the root").unwrap();
    let gw = Gateway::start(api, WebSettings { root: "www".into(), ..loopback() }, false).unwrap();
    let addr = gw.addr();
    let (st, _, text) = http(addr, &format!("GET / HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    assert_eq!(st, 200);
    assert!(text.contains("text/html") && text.ends_with("<title>shell</title>"), "{text}");
    let (st, _, text) = http(addr, &format!("GET /assets/app.js HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    assert!(st == 200 && text.contains("text/javascript"), "{text}");
    let (st, _, text) = http(addr, &format!("HEAD /assets/app.js HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    assert!(st == 200 && text.ends_with("\r\n\r\n"), "HEAD answers no body: {text}");
    for escape in ["/../secret.txt", "/%2e%2e/secret.txt", "/assets/..%2f..%2fsecret.txt", "/assets%5c..%5c..%5csecret.txt", "/nope.txt"] {
        let (st, _, text) = http(addr, &format!("GET {escape} HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
        assert!(st == 404 || st == 400, "{escape}: {text}");
        assert!(!text.contains("outside the root"), "{escape}");
    }
}

/// BUG-HUNT-2: on a slow line the desktop was a blank page for half a minute, at every visit: nothing was compressed and nothing kept.
/// A file named after its content is kept by the browser; the page itself is asked for each time, so an update shows at once.
#[test]
fn the_page_is_sent_compressed_and_its_hashed_files_are_kept() {
    let d = tempfile::tempdir().unwrap();
    let api = shell(d.path());
    let root = api.core.paths.root().join("www");
    std::fs::create_dir_all(root.join("assets")).unwrap();
    let js = "export const a = 1;\n".repeat(500);
    std::fs::write(root.join("index.html"), "<!doctype html>").unwrap();
    std::fs::write(root.join("assets/index-C0f3vv0-.js"), &js).unwrap();
    std::fs::write(root.join("assets/plain.js"), &js).unwrap();
    std::fs::write(root.join("logo.png"), [7u8; 4000]).unwrap();
    let gw = Gateway::start(api, WebSettings { root: "www".into(), ..loopback() }, false).unwrap();
    let addr = gw.addr();
    let head = |path: &str, accept: &str| http(addr, &format!("HEAD {path} HTTP/1.1\r\nHost: {addr}\r\n{accept}\r\n")).2;
    let gz = "Accept-Encoding: gzip, deflate, br\r\n";
    let r = head("/assets/index-C0f3vv0-.js", gz);
    assert!(r.contains("Content-Encoding: gzip") && r.contains("Vary: Accept-Encoding"), "{r}");
    assert!(r.contains("Cache-Control: private, max-age=31536000, immutable") && !r.contains("no-store"), "{r}");
    let len: usize = r.split("Content-Length: ").nth(1).unwrap().split('\r').next().unwrap().parse().unwrap();
    assert!(len < js.len() / 10, "{len}");
    // REVIEW-NEXT-1 B6: such a file is packed once; its name says the content never changes.
    std::fs::write(root.join("assets/index-C0f3vv0-.js"), "x").unwrap();
    assert!(head("/assets/index-C0f3vv0-.js", gz).contains(&format!("Content-Length: {len}\r\n")), "not read and packed again");
    // The same bytes come out, and a client that cannot unpack them gets them as they are.
    use std::io::Read;
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(format!("GET /assets/plain.js HTTP/1.1\r\nHost: {addr}\r\n{gz}\r\n").as_bytes()).unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let at = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let mut back = String::new();
    flate2::read::GzDecoder::new(&raw[at..]).read_to_string(&mut back).unwrap();
    assert_eq!(back, js);
    assert!(http(addr, &format!("GET /assets/plain.js HTTP/1.1\r\nHost: {addr}\r\n\r\n")).2.ends_with(&js));
    assert!(!head("/assets/plain.js", "Accept-Encoding: gzip;q=0\r\n").contains("Content-Encoding"));
    // Not kept: the page, and a file whose name does not change with its content. Not packed: a picture, an answer of the API.
    for p in ["/", "/assets/plain.js", "/logo.png"] {
        assert!(head(p, gz).contains("Cache-Control: no-store"), "{p}");
    }
    assert!(!head("/logo.png", gz).contains("Content-Encoding"));
    assert!(!head("/v1/health", gz).contains("Content-Encoding"));
}

/// `bos-server`'s own start: the core through the shared boot (the desktop's sequence, no windows) on a temp home, its capability
/// server up, and a client calls over the socket and hears a pushed event.
#[test]
fn bos_server_starts_the_core_and_serves_it() {
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.path().join("owner-files"));
    let booted = battalion_server::start_core(paths);
    assert!(booted.caps.is_some(), "the capability server for app process parts started");
    let gw = Gateway::start(booted.shell.clone(), loopback(), false).unwrap();
    let mut ws = connect(gw.addr(), "");
    let (a, _) = call(&mut ws, 1, "os_login_status", Value::Null);
    assert_eq!((a["ok"].as_bool(), a["value"]["user"].as_str()), (Some(true), Some("owner")), "{a}");
    let (a, _) = call(&mut ws, 2, "os_keystore_status", Value::Null);
    assert_eq!(a["ok"], json!(true), "{a}");
    booted.shell.emit("os://network", json!({"changed": true}));
    let e = next(&mut ws);
    assert_eq!((e["event"].as_str(), e["payload"].clone()), (Some("os://network"), json!({"changed": true})));
}

/// WEB-7: the gateway times each request by route CLASS (never the path) into the telemetry, and `GET /v1/metrics` is a 404 until
/// `telemetry.prometheus` is on.
#[test]
fn routes_are_timed_by_class_and_metrics_is_off_by_default() {
    let d = tempfile::tempdir().unwrap();
    let api = shell(d.path());
    let gw = Gateway::start(api.clone(), loopback(), false).unwrap();
    let addr = gw.addr();
    let t = api.telemetry().clone();
    t.start(true);
    let get = |p: &str| http(addr, &format!("GET {p} HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    let (st, _, _) = get("/v1/metrics");
    assert_eq!(st, 404, "Prometheus is off by default");
    assert_eq!(get("/v1/health").0, 200);
    assert_eq!(get("/v1/files/secret/name.txt").0, 404, "a download of a file that is not there");
    post_call(addr, &json!({"cmd": "os_catalog"}));
    t.set(json!({"prometheus": true}).as_object().unwrap()).unwrap();
    let (st, _, text) = get("/v1/metrics");
    assert_eq!(st, 200, "{text}");
    assert!(text.contains("text/plain") && text.contains("bos_sessions"), "{text}");
    // The Drop of a connection records after the answer is sent: wait for the last one before reading the minute.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let mut routes = Vec::new();
    for _ in 0..50 {
        t.sample_at(now, &t.settings());
        routes = t.now().map(|r| r.routes.keys().cloned().collect()).unwrap_or_default();
        if routes.contains(&"metrics".to_string()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for class in ["health", "download", "call", "metrics"] {
        assert!(routes.contains(&class.to_string()), "{class} missing from {routes:?}");
    }
    let line = serde_json::to_string(&t.now().unwrap()).unwrap();
    assert!(!line.contains("secret") && !line.contains("name.txt") && !line.contains("127.0.0.1"), "a path or an address reached the minute: {line}");
    let calls = t.now().unwrap().calls;
    assert_eq!(calls["os_catalog"].n, 1, "the command is timed by name");
}

/// UNIFY-1: `files-probe` as a `windowed` app with the `window` permission (its manifest is read at every call).
fn windowed(api: &ShellApi) {
    let vdir = api.core.paths.version_dir(APP, "1.0.0").unwrap();
    let manifest = json!({
        "manifest": 1, "id": APP, "name": "Files Probe", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "ui": {"entry": "ui/index.html", "window": {"mode": "windowed", "width": 900, "height": 600}}, "permissions": ["files.read", "files.write", "window"]
    });
    std::fs::write(vdir.join("app.json"), manifest.to_string()).unwrap();
}

/// UNIFY-1 PARITY: the window manager's commands give the same answers (values byte for byte, error codes and texts) and the same
/// `os://win` events through the ShellApi the desktop's Tauri adapters call and over `/v1/ws`: one sequence on two fresh homes,
/// one driven directly, one over the socket. On a server (no OS windows) a `native` window opens as a float and pop-out is refused.
#[test]
fn unify_1_window_commands_answer_the_same_over_the_socket_and_the_shell_api() {
    let surface = json!({"w": 1600, "h": 900});
    let wid = "w-files-probe-2";
    let steps: Vec<(&str, Value)> = vec![
        ("os_shell_win_main", json!({"id": APP, "surface": surface})),
        ("os_frame_win_open", json!({"id": APP, "surface": surface, "args": {"key": "k", "kind": "float", "title": "T", "route": "/x", "bounds": {"x": 10, "y": 20, "w": 300, "h": 200}}})),
        ("os_shell_win_bounds", json!({"id": APP, "wid": wid, "surface": surface, "bounds": {"x": 50, "y": 60, "w": 320, "h": 240}})),
        ("os_shell_win", json!({"id": APP, "cmd": "os_win_snap", "surface": surface, "args": {"wid": wid, "zone": "left"}})),
        ("os_shell_win", json!({"id": APP, "cmd": "os_win_minimize", "args": {"wid": wid}})),
        ("os_frame_win_focus", json!({"id": APP, "args": {"wid": wid}})),
        ("os_frame_win_open", json!({"id": APP, "args": {"key": "n", "kind": "native", "route": "/n"}})),
        ("os_frame_win_list", json!({"id": APP})),
        ("os_shell_win_main", json!({"id": APP})),
        // Refusals: no OS windows here, an app call from the shell's label, another app's wid, a bad zone.
        ("os_shell_win_pop_out", json!({"id": APP, "wid": wid})),
        ("os_shell_win_pop_in", json!({"id": APP, "wid": wid})),
        ("os_win_open", json!({"key": "x"})),
        ("os_frame_win_close", json!({"id": APP, "args": {"wid": "w-other-app-1"}})),
        ("os_shell_win", json!({"id": APP, "cmd": "os_win_snap", "args": {"wid": wid, "zone": "middle"}})),
        ("os_frame_win_close", json!({"id": APP, "args": {"wid": wid}})),
    ];

    // Directly, as the desktop adapter calls it; the events its main webview would hear.
    let d1 = tempfile::tempdir().unwrap();
    let direct_api = shell(d1.path());
    windowed(&direct_api);
    let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
    let h = heard.clone();
    direct_api.events().listen(Arc::new(move |e: &Event| {
        if e.for_shell(access::MAIN) && e.kind == "os://win" {
            h.lock().unwrap().push(e.data.clone());
        }
    }));
    let mut direct = Vec::new();
    for (cmd, args) in &steps {
        let before = heard.lock().unwrap().len();
        let r = direct_api.call(&desktop_ctx(), cmd, args.clone());
        let evs: Vec<Value> = heard.lock().unwrap()[before..].to_vec();
        direct.push((r, evs));
    }

    // Over the socket, on a fresh home of its own.
    let d2 = tempfile::tempdir().unwrap();
    let wire_api = shell(d2.path());
    windowed(&wire_api);
    let gw = Gateway::start(wire_api.clone(), loopback(), false).unwrap();
    let mut ws = connect(gw.addr(), "");
    wait_subscribed(&wire_api, &mut ws);
    for (i, ((cmd, args), (r, evs))) in steps.iter().zip(direct).enumerate() {
        let (wire, events) = call(&mut ws, i as u64, cmd, args.clone());
        match r {
            Ok(v) => {
                assert_eq!(wire["ok"], json!(true), "{cmd} {args}: direct {v}, socket {wire}");
                assert_eq!(serde_json::to_string(&wire["value"]).unwrap(), serde_json::to_string(&v).unwrap(), "{cmd} {args}: the values differ");
            }
            Err(e) => {
                assert_eq!(wire["ok"], json!(false), "{cmd} {args}: direct {e:?}, socket {wire}");
                assert_eq!((wire["code"].as_str(), wire["error"].as_str()), (Some(e.code.as_str()), Some(e.message.as_str())), "{cmd} {args}");
            }
        }
        let wire_evs: Vec<Value> = events.iter().filter(|e| e["event"] == "os://win").map(|e| e["payload"].clone()).collect();
        assert_eq!(wire_evs, evs, "{cmd} {args}: the os://win events differ");
    }

    // What the sequence did, on the server's rules: the windowed main window is a float, `native` opened as a float, the moved
    // float was snapped, minimized, focused back and closed; pop-out is refused (no OS windows).
    let list = wire_api.call(&desktop_ctx(), "os_frame_win_list", json!({"id": APP})).unwrap();
    let kinds: Vec<(&str, &str)> = list.as_array().unwrap().iter().map(|w| (w["key"].as_str().unwrap(), w["kind"].as_str().unwrap())).collect();
    assert_eq!(kinds, vec![("n", "float"), ("bos:main", "float")], "{list}");
    let e = wire_api.call(&desktop_ctx(), "os_shell_win_pop_out", json!({"id": APP, "wid": "w-files-probe-1"})).unwrap_err();
    assert_eq!(e.message, "this device has no windows of its own");
    // WIN-POPIN-1: nothing is popped out on a server, so dock-back answers the defined `not_available`.
    let e = wire_api.call(&desktop_ctx(), "os_shell_win_pop_in", json!({"id": APP, "wid": "w-files-probe-1"})).unwrap_err();
    assert_eq!(e.code, "not_available", "{e:?}");
}

/// UNIFY-7 (WEB-FIX-11's load run saw `os_update_state` fail on every round, "unknown command"): every OS update command is a
/// shell table row, and a server, whose image is its update, answers each with a defined result: the state and a check answer
/// `managed: "image"`, the rest a coded `not_available`. Never `unknown_command`.
#[test]
fn a_server_answers_every_os_update_command_with_a_defined_result() {
    let d = tempfile::tempdir().unwrap();
    let api = shell(d.path());
    let gw = Gateway::start(api.clone(), loopback(), false).unwrap();
    let addr = gw.addr();
    for cmd in ["os_update_state", "os_update_check"] {
        let (st, v) = post_call(addr, &json!({"cmd": cmd}));
        assert_eq!((st, v["ok"].as_bool()), (200, Some(true)), "{cmd}: {v}");
        assert_eq!(v["value"]["managed"], "image", "{cmd}: {v}");
        assert_eq!(v["value"]["installing"], false, "{cmd}: {v}");
        assert!(v["value"]["available"].is_null(), "{cmd}: {v}");
    }
    for (cmd, args) in [("os_update_install", json!({})), ("os_update_abort", json!({})), ("os_update_set_channel", json!({"channel": "stable"}))] {
        let (_, v) = post_call(addr, &json!({"cmd": cmd, "args": args}));
        assert_eq!((v["ok"].as_bool(), v["code"].as_str()), (Some(false), Some("not_available")), "{cmd}: {v}");
    }
    let (_, v) = post_call(addr, &json!({"cmd": "os_update_set_channel", "args": {}}));
    assert_eq!(v["code"].as_str(), Some("bad_args"), "{v}");
    // The same answer over the socket.
    let mut ws = connect(addr, "");
    let (v, _) = call(&mut ws, 1, "os_update_state", json!({}));
    assert_eq!(v["value"]["managed"], "image", "{v}");
}
