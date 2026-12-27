// SPDX-License-Identifier: MPL-2.0
//! SRV-WORKER-1, on a real (temporary) home, port 0, with the REAL bos-server program as the app worker:
//! - bos-server answers to the worker argument, so an app's process part becomes ready under it (it used to refuse
//!   `--bos-app-worker` as an unknown argument and the app "exited before it was ready");
//! - the gateway's `os_app_status` names the proxied url on the app's own page origin (not the loopback address), and that url
//!   reaches the process part (HTTP, and a WebSocket upgrade with the app's own page origin presented upstream);
//! - another person's host, another app's host, a made-up token, a signed-out session and another origin are refused.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::shell::{CoreParts, NoHooks, ShellApi, ShellCore};
use battalion_host::supervisor::{platform_key, Settings, Supervisor, Supervisors};
use battalion_host::{Paths, UserId};
use battalion_server::{Gateway, WebSettings};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const OWNER_PW: &str = "owner-secret-1";
const SAM_PW: &str = "sam-secret-1";

const LIB_IN_PACKAGE: &str = if cfg!(windows) {
    "lib/demo_app.dll"
} else if cfg!(target_os = "macos") {
    "lib/libdemo_app.dylib"
} else {
    "lib/libdemo_app.so"
};

/// The demo library (fixtures/demo-app), freshly built: a cdylib is not a dependency of these tests.
fn demo_lib() -> PathBuf {
    static P: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(std::process::Command::new("cargo").args(["build", "-p", "demo-app"]).current_dir(ws).status().unwrap().success(), "could not build the demo app");
        let name = Path::new(LIB_IN_PACKAGE).file_name().unwrap().to_owned();
        std::env::current_exe().unwrap().ancestors().skip(1).take(6).map(|d| d.join(&name)).find(|p| p.is_file()).expect("the demo library near the test binary")
    })
    .clone()
}

fn fast() -> Settings {
    Settings { ready_poll_ms: 20, health_interval_ms: 500, health_timeout_ms: 3000, health_fail_limit: 3, backoff_initial_ms: 100, backoff_max_ms: 400, backoff_reset_after_ms: 60_000, max_restarts: 0, kill_wait_ms: 5_000, auto_restart: false }
}

/// The shell of `paths` whose app workers are the bos-server program itself (what `process.rs` starts on a server).
fn shell_on(paths: &Paths) -> Arc<ShellApi> {
    let sup = Supervisor::with_worker_exe(paths.clone(), fast(), PathBuf::from(env!("CARGO_BIN_EXE_bos-server")));
    let sups = Supervisors::new(sup.clone());
    let (who, login, _) = auth::start(paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login,
        auth: Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault: battalion_host::keyvault::KeyVault::open(paths),
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(paths)),
        openwith: battalion_host::modules::openwith_slot(paths),
        catalog: battalion_host::modules::openwith_slot(paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(NoHooks))
}

/// Install app `id`: the demo library as its process part and a page.
fn install(paths: &Paths, id: &str) {
    let v = paths.content_dir(id, "1.0.0").unwrap();
    std::fs::create_dir_all(v.join("ui")).unwrap();
    std::fs::create_dir_all(v.join("lib")).unwrap();
    std::fs::copy(demo_lib(), v.join(LIB_IN_PACKAGE)).unwrap();
    let m = json!({
        "manifest": 1, "id": id, "name": format!("App {id}"), "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "process": { platform_key(): { "library": LIB_IN_PACKAGE, "args": [], "readyTimeoutMs": 20000, "stopTimeoutMs": 3000 } },
        "ui": {"entry": "ui/index.html"}
    });
    std::fs::write(v.join("app.json"), m.to_string()).unwrap();
    std::fs::write(v.join("ui/index.html"), "<!doctype html><title>app</title>").unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    let cj = paths.current_json(id).unwrap();
    std::fs::create_dir_all(cj.parent().unwrap()).unwrap();
    std::fs::write(&cj, serde_json::to_vec(&cur).unwrap()).unwrap();
}

/// Login on: the owner and `sam` with passwords; apps `demo` (process part + page) and `other` (a page only).
fn home(d: &Path) -> Paths {
    let paths = Paths::new(d.join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.join("owner-files"));
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    let ps = Providers::shipped();
    battalion_host::usermgmt::add(&paths, "sam", "Sam", "user", 7).unwrap();
    auth::enroll(&paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret(OWNER_PW)).unwrap();
    auth::enroll(&paths, &ps, &UserId::new("sam").unwrap(), PASSWORD, &Credential::secret(SAM_PW)).unwrap();
    auth::set_login(&paths, &ps, true).unwrap();
    install(&paths, "demo");
    let o = paths.content_dir("other", "1.0.0").unwrap();
    std::fs::create_dir_all(o.join("ui")).unwrap();
    std::fs::write(o.join("app.json"), r#"{"manifest":1,"id":"other","name":"Other","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"}}"#).unwrap();
    std::fs::write(o.join("ui/index.html"), "<!doctype html>").unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    std::fs::write(paths.current_json("other").unwrap(), serde_json::to_vec(&cur).unwrap()).unwrap();
    paths
}

struct Answer {
    status: u16,
    body: Value,
    raw: String,
}

fn send(addr: SocketAddr, host: &str, method: &str, path: &str, headers: &[(&str, String)], body: Option<&Value>) -> Answer {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n");
    for (n, v) in headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    if body.is_some() {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(b.as_bytes()).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let raw = String::from_utf8_lossy(&out).to_string();
    let status = raw.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let text = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    Answer { status, body: serde_json::from_str(&text).unwrap_or(Value::Null), raw }
}

struct Browser {
    sid: String,
    csrf: String,
}

fn sign_in(addr: SocketAddr, user: &str, pw: &str) -> Browser {
    let a = send(addr, &addr.to_string(), "POST", "/v1/login", &[("Origin", format!("http://{addr}"))], Some(&json!({"user": user, "password": pw})));
    assert_eq!(a.status, 200, "{}", a.raw);
    let line = a.raw.lines().find(|l| l.to_ascii_lowercase().starts_with("set-cookie: bos_sid=")).expect("a session cookie");
    let sid = line["set-cookie: bos_sid=".len()..].split(';').next().unwrap().to_string();
    Browser { sid, csrf: a.body["value"]["csrf"].as_str().unwrap().to_string() }
}

fn call(addr: SocketAddr, b: &Browser, cmd: &str, args: Value) -> Answer {
    let h = vec![("Origin", format!("http://{addr}")), ("Cookie", format!("bos_sid={}", b.sid)), ("X-BOS-CSRF", b.csrf.clone())];
    send(addr, &addr.to_string(), "POST", "/v1/call", &h, Some(&json!({"cmd": cmd, "args": args})))
}

/// `http://<host><path>` split into (host, path).
fn split_url(url: &str) -> (String, String) {
    let rest = url.strip_prefix("http://").unwrap();
    let i = rest.find('/').unwrap();
    (rest[..i].to_string(), rest[i..].to_string())
}

#[test]
fn a_process_part_runs_under_bos_server_and_its_page_reaches_it_through_its_own_origin() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = Gateway::start(shell_on(&paths), WebSettings { listen: "127.0.0.1:0".into(), app_origins: "auto".into(), ..WebSettings::default() }, true).unwrap();
    let addr = gw.addr();
    let port = addr.port();
    let owner = sign_in(addr, "owner", OWNER_PW);

    // Fix 1: the worker is the bos-server program; the process part becomes ready.
    let st = call(addr, &owner, "os_start_app", json!({"id": "demo"}));
    assert_eq!(st.status, 200, "{}", st.raw);
    assert!(st.body["value"]["url"].as_str().is_some_and(|u| u.contains("/_bos/proc/")), "{}", st.raw);
    let s = call(addr, &owner, "os_app_status", json!({"id": "demo"}));
    assert_eq!(s.status, 200, "{}", s.raw);
    assert_eq!(s.body["value"]["state"], "running", "{}", s.raw);

    // Fix 2: the url is on the app's own origin, never the loopback address inside the server.
    let url = s.body["value"]["url"].as_str().unwrap().to_string();
    let prefix = format!("http://demo--owner.localhost:{port}/_bos/proc/");
    assert!(url.starts_with(&prefix), "{url}");
    assert!(!url.contains("127.0.0.1"), "{url}");
    // The same session asking again gets the same url (the page keeps a steady address).
    assert_eq!(call(addr, &owner, "os_app_status", json!({"id": "demo"})).body["value"]["url"].as_str(), Some(url.as_str()));
    let (host, path) = split_url(&url);
    let page = format!("http://{host}");

    // HTTP: the health route, and the route that lets only the app's own page origin in (the proxy presents it upstream).
    let h = send(addr, &host, "GET", &format!("{path}/health"), &[], None);
    assert_eq!(h.status, 200, "{}", h.raw);
    assert_eq!(h.body["ok"], true, "{}", h.raw);
    let o = send(addr, &host, "GET", &format!("{path}/api/origin"), &[("Origin", page.clone())], None);
    assert_eq!(o.status, 200, "{}", o.raw);
    // WebSocket: the upgrade reaches the process part with the page origin it trusts.
    let ws = send(addr, &host, "GET", &format!("{path}/ws"), &[("Origin", page.clone()), ("Upgrade", "websocket".into()), ("Connection", "Upgrade".into()), ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==".into()), ("Sec-WebSocket-Version", "13".into())], None);
    assert_eq!(ws.status, 101, "{}", ws.raw);

    // Refused: another origin, a made-up token, the token on another person's or another app's host, no session.
    assert_eq!(send(addr, &host, "GET", &format!("{path}/health"), &[("Origin", "http://evil.example".into())], None).status, 403);
    assert_eq!(send(addr, &host, "GET", "/_bos/proc/made-up-token/health", &[], None).status, 404);
    let token = path.trim_start_matches("/_bos/proc/");
    for wrong in [format!("demo--sam.localhost:{port}"), format!("other--owner.localhost:{port}")] {
        let a = send(addr, &wrong, "GET", &format!("/_bos/proc/{token}/health"), &[], None);
        assert_eq!(a.status, 404, "{wrong}: {}", a.raw);
    }
    // Sam's own token is his: it never reaches the owner's process part through the owner's host.
    let sam = sign_in(addr, "sam", SAM_PW);
    let sam_url = call(addr, &sam, "os_app_status", json!({"id": "demo"})).body["value"]["url"].as_str().map(String::from);
    if let Some(u) = sam_url.filter(|u| u.contains("/_bos/proc/")) {
        let (sh, sp) = split_url(&u);
        assert!(sh.starts_with("demo--sam."), "{u}");
        assert_eq!(send(addr, &host, "GET", &format!("{}/health", sp), &[], None).status, 404);
    }
    // Signed out: the owner's token stops working.
    let out = send(addr, &addr.to_string(), "POST", "/v1/logout", &[("Origin", format!("http://{addr}")), ("Cookie", format!("bos_sid={}", owner.sid)), ("X-BOS-CSRF", owner.csrf.clone())], None);
    assert_eq!(out.status, 200, "{}", out.raw);
    assert_eq!(send(addr, &host, "GET", &format!("{path}/health"), &[], None).status, 401);

    let owner = sign_in(addr, "owner", OWNER_PW);
    call(addr, &owner, "os_stop_app", json!({"id": "demo"}));
}

/// PROC-CALL-1: a page's call to its process part may take longer than `web.readTimeoutMs` (the gateway's wait for a request).
#[test]
fn a_slow_call_to_a_process_part_is_answered() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = Gateway::start(shell_on(&paths), WebSettings { listen: "127.0.0.1:0".into(), read_timeout_ms: 1_000, ..WebSettings::default() }, true).unwrap();
    let addr = gw.addr();
    let owner = sign_in(addr, "owner", OWNER_PW);
    let st = call(addr, &owner, "os_start_app", json!({"id": "demo"}));
    let (host, path) = split_url(st.body["value"]["url"].as_str().unwrap());
    let a = send(addr, &host, "GET", &format!("{path}/slow/3000"), &[], None);
    call(addr, &owner, "os_stop_app", json!({"id": "demo"}));
    assert_eq!((a.status, &a.body["slow"]), (200, &json!(true)), "{}", a.raw);
}

/// PROC-CALL-1: one person's slow calls fill their share, never the server; the place comes back when the browser goes away.
#[test]
fn one_persons_slow_calls_leave_the_server_to_the_others() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = Gateway::start(shell_on(&paths), WebSettings { listen: "127.0.0.1:0".into(), proc_max_per_person: 2, ..WebSettings::default() }, true).unwrap();
    let addr = gw.addr();
    let (owner, sam) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "sam", SAM_PW));
    let url_of = |b: &Browser| split_url(call(addr, b, "os_start_app", json!({"id": "demo"})).body["value"]["url"].as_str().unwrap());
    let ((oh, op), (sh, sp)) = (url_of(&owner), url_of(&sam));
    let health = |h: &str, p: &str| send(addr, h, "GET", &format!("{p}/health"), &[], None);
    let held: Vec<TcpStream> = (0..2)
        .map(|_| {
            let mut s = TcpStream::connect(addr).unwrap();
            s.write_all(format!("GET {op}/slow/20000 HTTP/1.1\r\nHost: {oh}\r\n\r\n").as_bytes()).unwrap();
            s
        })
        .collect();
    // First let both take their places: a question asked at once could be the second one.
    std::thread::sleep(Duration::from_millis(700));
    let until = |want: u16| {
        let end = std::time::Instant::now() + Duration::from_secs(8);
        loop {
            let a = health(&oh, &op);
            if a.status == want || std::time::Instant::now() > end {
                return a;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let full = until(503);
    let other = health(&sh, &sp);
    let shell = call(addr, &owner, "os_list_apps", json!({}));
    drop(held);
    let free = until(200);
    call(addr, &owner, "os_stop_app", json!({"id": "demo"}));
    call(addr, &sam, "os_stop_app", json!({"id": "demo"}));
    assert_eq!((full.status, full.body["code"].as_str()), (503, Some("busy")), "{}", full.raw);
    assert_eq!((other.status, shell.status), (200, 200), "{} {}", other.raw, shell.raw);
    assert_eq!(free.status, 200, "{}", free.raw);
}

/// A connection to an app's process part that stays open.
struct Held(TcpStream);
impl Held {
    /// Ask for `url` + `route`; `socket`: as a WebSocket upgrade.
    fn open(addr: SocketAddr, (host, path): &(String, String), route: &str, socket: bool) -> Held {
        let mut s = TcpStream::connect(addr).unwrap();
        let up = if socket { "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n" } else { "" };
        s.write_all(format!("GET {path}{route} HTTP/1.1\r\nHost: {host}\r\n{up}\r\n").as_bytes()).unwrap();
        Held(s)
    }
    /// The app's echo socket, its upgrade answered.
    fn echo(addr: SocketAddr, url: &(String, String)) -> Held {
        let mut h = Held::open(addr, url, "/hold", true);
        h.0.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let (mut head, mut b) = (Vec::new(), [0u8; 1]);
        while !head.ends_with(b"\r\n\r\n") {
            assert_eq!(h.0.read(&mut b).unwrap(), 1, "{}", String::from_utf8_lossy(&head));
            head.push(b[0]);
        }
        assert!(head.starts_with(b"HTTP/1.1 101"), "{}", String::from_utf8_lossy(&head));
        assert!(h.echoes());
        h
    }
    fn echoes(&mut self) -> bool {
        self.0.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut b = [0u8; 4];
        self.0.write_all(b"ping").and_then(|_| self.0.read_exact(&mut b)).is_ok() && &b == b"ping"
    }
    /// Whether the gateway ends it within `wait` (nothing more is sent by the app meanwhile).
    fn closes_within(&mut self, wait: Duration) -> bool {
        self.0.set_read_timeout(Some(wait)).unwrap();
        !matches!(battalion_host::sockwait::read(&self.0, &mut [0u8; 64]), Err(e) if battalion_host::sockwait::timed_out(&e))
    }
}

/// A sign-out ends what that session has open to its apps, at once and whatever the app does; a removed person's and an ended
/// session's end too, with nobody asking. Another session's and another person's stay.
#[test]
fn a_session_that_ends_takes_its_app_connections_with_it_and_no_other() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let shell = shell_on(&paths);
    // The owner's four places are all taken below: a fifth call works only once the signed-out session's are given back.
    let gw = Gateway::start(shell.clone(), WebSettings { listen: "127.0.0.1:0".into(), proc_max_per_person: 4, ..WebSettings::default() }, true).unwrap();
    let addr = gw.addr();
    let url_of = |b: &Browser| split_url(call(addr, b, "os_app_status", json!({"id": "demo"})).body["value"]["url"].as_str().unwrap());
    let (leaving, staying, sam) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "owner", OWNER_PW), sign_in(addr, "sam", SAM_PW));
    for b in [&leaving, &sam] {
        assert_eq!(call(addr, b, "os_start_app", json!({"id": "demo"})).status, 200);
    }
    let (lu, ou, su) = (url_of(&leaving), url_of(&staying), url_of(&sam));
    // An open socket, a call the app is still working on, and a socket to an app that looks at nothing.
    let mut mine = [Held::echo(addr, &lu), Held::open(addr, &lu, "/slow/30000", false), Held::open(addr, &lu, "/slow/30000", true)];
    let mut other_session = Held::echo(addr, &ou);
    let mut sams = [Held::echo(addr, &su), Held::open(addr, &su, "/slow/30000", false)];
    std::thread::sleep(Duration::from_millis(300)); // every one of them is at the app

    let out = send(addr, &addr.to_string(), "POST", "/v1/logout", &[("Origin", format!("http://{addr}")), ("Cookie", format!("bos_sid={}", leaving.sid)), ("X-BOS-CSRF", leaving.csrf.clone())], None);
    let closed = mine.each_mut().map(|h| h.closes_within(Duration::from_secs(2)));
    let others = (other_session.echoes(), sams[0].echoes(), sams[1].closes_within(Duration::from_millis(300)));
    let end = std::time::Instant::now() + Duration::from_secs(3);
    let freed = loop {
        let a = send(addr, &ou.0, "GET", &format!("{}/health", ou.1), &[], None);
        if a.status == 200 || std::time::Instant::now() > end {
            break a;
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    // Sam is removed behind the gateway's back, and no request follows.
    battalion_host::usermgmt::remove(&paths, &Providers::shipped(), "sam", false, "owner").unwrap();
    let sam_closed = sams.each_mut().map(|h| h.closes_within(Duration::from_secs(5)));
    let after_removal = other_session.echoes();
    // The last session ends by its idle time.
    gw.advance_clock(WebSettings::default().session_idle_ms + 1);
    let expired = other_session.closes_within(Duration::from_secs(5));

    drop(gw);
    shell.core.sups.stop_all();
    assert_eq!(out.status, 200, "{}", out.raw);
    assert_eq!(closed, [true; 3], "the signed-out session's: socket, call, socket to a busy app");
    assert_eq!(others, (true, true, false), "the owner's other session, sam's socket, sam's call (closed?)");
    assert_eq!(freed.status, 200, "{}", freed.raw);
    assert_eq!(sam_closed, [true; 2], "a removed person's");
    assert!(after_removal, "the owner's stays when sam is removed");
    assert!(expired, "an ended session's");
}

/// A POST of browser `b` with no body to read back: lock, unlock, sign out.
fn post(addr: SocketAddr, b: &Browser, path: &str, body: Value) -> Answer {
    let h = [("Origin", format!("http://{addr}")), ("Cookie", format!("bos_sid={}", b.sid)), ("X-BOS-CSRF", b.csrf.clone())];
    send(addr, &addr.to_string(), "POST", path, &h, Some(&body))
}

/// SESSION-END-2: while a session is locked what it has open to its apps stays open and nothing passes: no frame reaches the app, no
/// answer the browser. After the unlock both go on. A call whose page went away because of the lock is let finish by the app.
#[test]
fn a_locked_sessions_app_connections_wait_and_do_not_end() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let shell = shell_on(&paths);
    let gw = Gateway::start(shell.clone(), WebSettings { listen: "127.0.0.1:0".into(), proc_max_per_person: 3, ..WebSettings::default() }, true).unwrap();
    let addr = gw.addr();
    let (me, other) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "owner", OWNER_PW));
    let url_of = |b: &Browser, cmd: &str| split_url(call(addr, b, cmd, json!({"id": "demo"})).body["value"]["url"].as_str().unwrap());
    let (mu, ou) = (url_of(&me, "os_start_app"), url_of(&other, "os_app_status"));
    let mut socket = Held::echo(addr, &mu);
    let mut answered = Held::open(addr, &mu, "/slow/1500", false);
    let left = Held::open(addr, &mu, "/slow/5000", false);
    std::thread::sleep(Duration::from_millis(200)); // each is at the app

    assert_eq!(post(addr, &me, "/v1/lock", json!({})).status, 200);
    socket.0.write_all(b"ping").unwrap();
    drop(left);
    let leaked = (socket.closes_within(Duration::from_millis(2000)), answered.closes_within(Duration::from_millis(100)));
    // The three places are taken: the one whose page went away too, until the app has finished it.
    let health = || send(addr, &ou.0, "GET", &format!("{}/health", ou.1), &[], None).status;
    let working = health();
    std::thread::sleep(Duration::from_millis(4000));
    let finished = health();

    assert_eq!(post(addr, &me, "/v1/unlock", json!({"password": OWNER_PW})).status, 200);
    let mut echo = [0u8; 4];
    socket.0.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let echoed = socket.0.read_exact(&mut echo).is_ok() && &echo == b"ping" && socket.echoes();
    answered.0.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut answer = String::new();
    let _ = answered.0.read_to_string(&mut answer);
    // Locked again, a sign-out still ends everything at once.
    post(addr, &me, "/v1/lock", json!({}));
    post(addr, &me, "/v1/logout", json!({}));
    let ended = socket.closes_within(Duration::from_secs(2));
    drop(gw);
    shell.core.sups.stop_all();
    assert_eq!(leaked, (false, false), "the socket, the call: an answer or an end while locked");
    assert_eq!((working, finished), (503, 200), "the app's call went on without its page, and gave its place back");
    assert!(echoed, "the frame sent while locked arrives after the unlock");
    assert!(answer.starts_with("HTTP/1.1 200") && answer.contains("slow"), "{answer}");
    assert!(ended);
}

/// SESSION-END-2: a file under way and a shell call whose request is still coming are cut by the sign-out; another session's go on.
#[test]
fn a_sign_out_cuts_the_files_and_calls_under_way() {
    const SIZE: usize = 64 * 1024 * 1024;
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = Gateway::start(shell_on(&paths), WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }, true).unwrap();
    let addr = gw.addr();
    let (me, other) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "owner", OWNER_PW));
    let files = battalion_host::fs::open_for(&paths).unwrap();
    files.write_stream("big.bin", &mut std::io::repeat(7).take(SIZE as u64), SIZE as u64, true).unwrap();
    let start = |b: &Browser, line: &str, extra: &str, some: &[u8]| {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        s.write_all(format!("{line} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nCookie: bos_sid={}\r\nX-BOS-CSRF: {}\r\n{extra}\r\n", b.sid, b.csrf).as_bytes()).unwrap();
        s.write_all(some).unwrap();
        s
    };
    let download = |b: &Browser| {
        let mut s = start(b, "GET /v1/files/big.bin", "", b"");
        s.read_exact(&mut [0u8; 1000]).unwrap();
        s
    };
    let rest = |mut s: TcpStream| {
        let (mut n, mut b) = (0usize, vec![0u8; 1 << 16]);
        while let Ok(k) = s.read(&mut b) {
            if k == 0 {
                break;
            }
            n += k;
        }
        n
    };
    let body = json!({"cmd": "os_fs_mkdir", "args": {"path": "made"}}).to_string();
    let json_head = format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len());
    let upload_head = "Content-Type: application/octet-stream\r\nContent-Length: 10\r\n";
    let (mine, theirs) = (download(&me), download(&other));
    let mut my_call = start(&me, "POST /v1/call", &json_head, &body.as_bytes()[..5]);
    let mut my_upload = start(&me, "POST /v1/upload?path=up.txt", upload_head, b"hello");
    let mut their_upload = start(&other, "POST /v1/upload?path=theirs.txt", upload_head, b"hello");
    std::thread::sleep(Duration::from_millis(300)); // the server is at each of them

    assert_eq!(post(addr, &me, "/v1/logout", json!({})).status, 200);
    let _ = my_call.write_all(&body.as_bytes()[5..]);
    let _ = my_upload.write_all(b"world");
    their_upload.write_all(b"world").unwrap();
    let their_answer = { let mut t = String::new(); let _ = their_upload.read_to_string(&mut t); t };
    let (got, all) = (rest(mine), rest(theirs));
    let _ = (rest(my_call), rest(my_upload));
    assert!(got < SIZE / 2, "the download went on: {got}");
    assert!(all >= SIZE - 1000, "another session's download: {all}");
    assert!(their_answer.starts_with("HTTP/1.1 200"), "{their_answer}");
    assert!(files.open_file("theirs.txt").is_ok());
    assert!(files.open_file("up.txt").is_err(), "the upload was not finished");
    assert!(files.list("", None, None).unwrap().to_string().contains("theirs.txt") && !files.list("", None, None).unwrap().to_string().contains("\"made\""), "the call did not run");
}

#[test]
fn sandbox_pages_reach_their_process_part_under_their_own_path() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = Gateway::start(shell_on(&paths), WebSettings { listen: "127.0.0.1:0".into(), app_origins: "sandbox".into(), ..WebSettings::default() }, true).unwrap();
    let addr = gw.addr();
    let owner = sign_in(addr, "owner", OWNER_PW);
    assert_eq!(call(addr, &owner, "os_start_app", json!({"id": "demo"})).status, 200);
    let s = call(addr, &owner, "os_app_status", json!({"id": "demo"}));
    let url = s.body["value"]["url"].as_str().unwrap().to_string();
    assert!(url.starts_with(&format!("http://{addr}/apps/owner/demo/_bos/proc/")), "{url}");
    let (host, path) = split_url(&url);
    // The opaque page (Origin: null) gets the answer, with CORS for it; its preflight is answered here.
    let h = send(addr, &host, "GET", &format!("{path}/api/origin"), &[("Origin", "null".into())], None);
    assert_eq!(h.status, 200, "{}", h.raw);
    assert!(h.raw.contains("Access-Control-Allow-Origin: *"), "{}", h.raw);
    let p = send(addr, &host, "OPTIONS", &format!("{path}/api/origin"), &[("Origin", "null".into()), ("Access-Control-Request-Method", "POST".into())], None);
    assert_eq!(p.status, 204, "{}", p.raw);
    // The token is good under the owner's demo path only.
    let token = path.rsplit('/').next().unwrap();
    assert_eq!(send(addr, &host, "GET", &format!("/apps/sam/demo/_bos/proc/{token}/health"), &[], None).status, 404);
    assert_eq!(send(addr, &host, "GET", &format!("/apps/owner/other/_bos/proc/{token}/health"), &[], None).status, 404);
    call(addr, &owner, "os_stop_app", json!({"id": "demo"}));
}

// ---- SESSION-END-2: an app's process part through a paired computer's link ----------------------------------------------------------

/// Two homes: `far` (apps, login on) dialed `near` (login on), so its desktop opens through the link. `me` is signed in at the near
/// one and opened the far desktop (`tun`, and the far session `sid`), where the demo app runs; `url` is its process part's address.
struct Linked {
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    far: Arc<ShellApi>,
    far_gw: Gateway,
    near: Arc<ShellApi>,
    gw: Gateway,
    id: String,
    me: Browser,
    cookies: String,
    url: (String, String),
}

fn here(shell: &ShellApi, cmd: &str, args: Value) -> Value {
    let ctx = battalion_host::shell::ShellCtx { principal: battalion_host::Principal::owner(), label: battalion_host::shell::access::MAIN.into(), transport: battalion_host::Transport::Local };
    shell.call(&ctx, cmd, args).unwrap_or_else(|e| panic!("{cmd}: {} [{}]", e.message, e.code))
}

fn until(limit: Duration, f: impl Fn() -> bool) -> bool {
    let end = std::time::Instant::now() + limit;
    while !f() {
        if std::time::Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// A near computer that serves no app addresses of their own (REMOTE-APPS-1: tests/remote_apps.rs has those).
fn by_path() -> WebSettings {
    WebSettings { link_app_hosts: false, ..WebSettings::default() }
}

impl Linked {
    fn new(near_web: WebSettings, far_web: WebSettings) -> Linked {
        let dirs = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let shell = |d: &Path| {
            let paths = home(d);
            let mut doc: Value = serde_json::from_slice(&std::fs::read(paths.os_json()).unwrap()).unwrap();
            // The link's own idle time is shorter than the app's silence below.
            doc["peers"] = json!({"pingMs": 5000, "callTimeoutMs": 10000, "reconnectMinMs": 50, "reconnectMaxMs": 300, "pollMs": 10, "tunnelIdleMs": 800});
            std::fs::write(paths.os_json(), doc.to_string()).unwrap();
            shell_on(&paths)
        };
        let (near, far) = (shell(dirs.0.path()), shell(dirs.1.path()));
        let start = |s: &Arc<ShellApi>, web: WebSettings| Gateway::start(s.clone(), WebSettings { listen: "127.0.0.1:0".into(), ..web }, true).unwrap();
        let (gw, far_gw) = (start(&near, near_web), start(&far, far_web));
        far.core.vault.create("correct horse battery").unwrap();
        let pair = here(&near, "os_peer_pair_start", json!({"url": format!("http://{}", gw.addr())}));
        let id = here(&far, "os_peer_add", json!({"link": pair["link"]}))["id"].as_str().unwrap().to_string();
        assert!(until(Duration::from_secs(15), || near.core.peer_links.is_online(&id) && far.core.peer_links.is_online(&id)), "the link comes up");
        let me = sign_in(gw.addr(), "owner", OWNER_PW);
        let mut l = Linked { _dirs: dirs, far, far_gw, near, gw, id, me, cookies: String::new(), url: Default::default() };
        l.cookies = l.walk_in();
        here(&l.far, "os_start_app", json!({"id": "demo"}));
        l.url = l.app_url(&l.cookies, "os_app_status");
        l
    }
    /// The far desktop opened by `me`: the tunnel cookie and the far session's.
    fn walk_in(&self) -> String {
        let open = call(self.gw.addr(), &self.me, "os_peer_open", json!({"id": self.id}));
        let (host, path) = split_url(open.body["value"]["url"].as_str().unwrap_or_else(|| panic!("{}", open.raw)));
        let set = |a: &Answer, name: &str| a.raw.lines().find_map(|l| l.to_ascii_lowercase().starts_with("set-cookie: ").then(|| l[12..].strip_prefix(&format!("{name}="))).flatten()).unwrap().split(';').next().unwrap().to_string();
        let enter = send(self.gw.addr(), &host, "GET", &path, &[], None);
        let tun = format!("bos_tun={}", set(&enter, "bos_tun"));
        let to = enter.raw.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap().to_string();
        let desk = send(self.gw.addr(), &host, "GET", &to, &[("Cookie", tun.clone())], None);
        format!("{tun}; bos_sid={}", set(&desk, "bos_sid"))
    }
    fn host(&self) -> String {
        format!("peer-{}.localhost:{}", self.id, self.gw.addr().port())
    }
    /// The demo app's process part as the far desktop's page gets it from `cmd`.
    fn app_url(&self, cookies: &str, cmd: &str) -> (String, String) {
        let (host, c) = (self.host(), ("Cookie", cookies.to_string()));
        let csrf = send(self.gw.addr(), &host, "GET", "/v1/session", std::slice::from_ref(&c), None).body["value"]["csrf"].as_str().unwrap().to_string();
        let a = send(self.gw.addr(), &host, "POST", "/v1/call", &[c, ("Origin", format!("http://{host}")), ("X-BOS-CSRF", csrf)], Some(&json!({"cmd": cmd, "args": {"id": "demo"}})));
        split_url(a.body["value"]["url"].as_str().unwrap_or_else(|| panic!("{}", a.raw)))
    }
    /// What the app's sandboxed page sends: an opaque origin, no cookie.
    fn ask(&self, method: &str, path: &str) -> Answer {
        send(self.gw.addr(), &self.url.0, method, path, &[("Origin", "null".into())], None)
    }
    fn stop(self) {
        drop((self.gw, self.far_gw));
        self.far.core.sups.stop_all();
        self.near.core.sups.stop_all();
    }
}

/// The app's page reaches its own process part through the link: calls, a preflight, a refusal it can read, a long silent one, a
/// socket. The address is good for that app, that person and that session, on the link only, and for nothing else there.
#[test]
fn an_app_reaches_its_process_part_through_the_link_and_nothing_else_there() {
    let l = Linked::new(by_path(), WebSettings::default());
    let (host, path) = l.url.clone();
    let get = |p: &str| l.ask("GET", p);
    assert!(path.starts_with("/apps/~") && path.contains("/owner/demo/_bos/proc/"), "{path}");
    let ok = get(&format!("{path}/health"));
    assert!(ok.status == 200 && ok.body["ok"] == true && ok.raw.contains("Access-Control-Allow-Origin: *"), "{}", ok.raw);
    // The process part hears its page's own origin, as without a link; a POST's body gets there (the demo refuses the route itself).
    assert_eq!(get(&format!("{path}/api/origin")).status, 200);
    let posted = send(l.gw.addr(), &host, "POST", &format!("{path}/none"), &[("Origin", "null".into())], Some(&json!({"a": 1})));
    assert_eq!((posted.status, posted.body["ok"].as_bool()), (404, Some(false)), "{}", posted.raw);
    let pre = send(l.gw.addr(), &host, "OPTIONS", &format!("{path}/health"), &[("Origin", "null".into()), ("Access-Control-Request-Method", "POST".into())], None);
    assert!(pre.status == 204 && pre.raw.contains("Access-Control-Allow-Methods: POST"), "{}", pre.raw);
    // Silent for longer than the link lets a stream be (800 ms): the app's own limit holds, not the link's. A socket too.
    let slow = get(&format!("{path}/slow/2500"));
    assert!(slow.status == 200 && slow.raw.contains("slow"), "{}", slow.raw);
    let mut socket = Held::echo(l.gw.addr(), &l.url);
    assert!(!socket.closes_within(Duration::from_millis(2000)) && socket.echoes());

    // Nothing else: another app, another person, a made-up or missing half, another page's origin, no way up, the files' address.
    let (dir, token) = path.split_once("/_bos/proc/").unwrap();
    let (mark, who) = dir.split_once("/owner/").unwrap();
    let (near, far) = mark.strip_prefix("/apps/~").unwrap().split_once('.').unwrap();
    let made_up = "0".repeat(far.len());
    for bad in [
        format!("{mark}/owner/other/_bos/proc/{token}/health"),
        format!("{mark}/sam/{who}/_bos/proc/{token}/health"),
        format!("/apps/~{made_up}.{far}/owner/demo/_bos/proc/{token}/health"),
        format!("/apps/~{near}.{made_up}/owner/demo/_bos/proc/{token}/health"),
        format!("/apps/~{near}./owner/demo/_bos/proc/{token}/health"),
        format!("{dir}/_bos/proc/made-up/health"),
        format!("{dir}/_bos/proc/127.0.0.1:{}/health", l.far_gw.addr().port()),
        format!("/apps/owner/demo/_bos/proc/{token}/health"),
        format!("/_bos/proc/{token}/health"),
    ] {
        let a = get(&bad);
        assert!(matches!(a.status, 401 | 403 | 404) && !a.raw.contains("counter="), "{bad}: {}", a.raw);
    }
    let foreign = send(l.gw.addr(), &host, "GET", &format!("{path}/health"), &[("Origin", "https://evil.example".into())], None);
    assert_eq!(foreign.status, 403, "{}", foreign.raw);
    // Straight at the far computer, without the link, the address is none.
    let far_addr = l.far_gw.addr();
    for h in [host.clone(), far_addr.to_string()] {
        assert_ne!(send(far_addr, &h, "GET", &format!("{path}/health"), &[("Origin", "null".into())], None).status, 200);
    }
    // A POST to the app's files is still refused.
    assert_eq!(l.ask("POST", &format!("{dir}/ui/index.html")).status, 405);

    // Another far session of the same person has its own address, and this one's does not work with its name.
    let other = l.app_url(&l.walk_in(), "os_app_status");
    assert_ne!(other.1, path);
    let theirs = other.1.split_once("/owner/").unwrap().0;
    assert_ne!(get(&format!("{theirs}/owner/demo/_bos/proc/{token}/health")).status, 200);
    drop(socket);
    l.stop();
}

/// What is open through the link ends with either session, the pairing's switch and the unpairing; the far gateway's limits hold.
#[test]
fn an_apps_link_connections_end_with_either_session_and_the_switch() {
    let l = Linked::new(by_path(), WebSettings { proc_max_per_person: 2, proc_call_ms: 4000, ..WebSettings::default() });
    let addr = l.gw.addr();
    let health = |u: &(String, String)| send(addr, &u.0, "GET", &format!("{}/health", u.1), &[("Origin", "null".into())], None).status;
    // The far person's share: two, over all they have open there; a browser that goes away gives its place back at once.
    let mut first = Held::echo(addr, &l.url);
    let gone = Held::open(addr, &l.url, "/slow/60000", false);
    // First let it take its place: a question asked at once could be the second one.
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(health(&l.url), 503, "a third is one too many");
    let t = std::time::Instant::now();
    drop(gone);
    assert!(until(Duration::from_millis(1200), || health(&l.url) == 200), "its place came back after {:?}", t.elapsed());
    // Too long in silence: the far gateway's answer, readable by the page.
    // (The question before it may still be giving its place back.)
    let late = (0..20).map(|_| l.ask("GET", &format!("{}/slow/60000", l.url.1))).find(|a| a.status != 503).unwrap();
    assert!(late.status == 504 && late.body["code"] == "app_timeout" && late.raw.contains("Access-Control-Allow-Origin: *"), "{}", late.raw);
    assert!(first.echoes());

    // The far session signs out.
    let far_out = |cookies: &str| {
        let (host, c) = (l.host(), ("Cookie", cookies.to_string()));
        let csrf = send(addr, &host, "GET", "/v1/session", std::slice::from_ref(&c), None).body["value"]["csrf"].as_str().unwrap().to_string();
        assert_eq!(send(addr, &host, "POST", "/v1/logout", &[c, ("Origin", format!("http://{host}")), ("X-BOS-CSRF", csrf)], Some(&json!({}))).status, 200);
    };
    far_out(&l.cookies);
    assert!(first.closes_within(Duration::from_secs(5)));
    assert_ne!(health(&l.url), 200);

    // The far computer's switch for this one, off.
    let second = l.walk_in();
    let u2 = l.app_url(&second, "os_app_status");
    let mut s2 = Held::echo(addr, &u2);
    here(&l.far, "os_peer_set", json!({"id": l.id, "grants": {"desktop": {"on": false, "write": false}}}));
    assert!(s2.closes_within(Duration::from_secs(5)));
    assert_ne!(health(&u2), 200);
    here(&l.far, "os_peer_set", json!({"id": l.id, "grants": {"desktop": {"on": true, "write": false}}}));

    // The near session: locked, nothing passes and nothing ends; signed out while locked, all of it ends, there too.
    let third = l.walk_in();
    let u3 = l.app_url(&third, "os_app_status");
    let mut s3 = Held::echo(addr, &u3);
    assert_eq!(post(addr, &l.me, "/v1/lock", json!({})).status, 200);
    s3.0.write_all(b"ping").unwrap();
    assert!(!s3.closes_within(Duration::from_millis(1500)), "held, and longer than the link's idle time");
    assert_ne!(health(&u3), 200);
    assert_eq!(post(addr, &l.me, "/v1/unlock", json!({"password": OWNER_PW})).status, 200);
    let mut b = [0u8; 4];
    s3.0.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert!(s3.0.read_exact(&mut b).is_ok() && &b == b"ping" && s3.echoes());
    post(addr, &l.me, "/v1/lock", json!({}));
    s3.0.write_all(b"ping").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    post(addr, &l.me, "/v1/logout", json!({}));
    assert!(s3.closes_within(Duration::from_secs(5)));
    // The far places are free again: two sockets of a session made there itself fit.
    let there = sign_in(l.far_gw.addr(), "owner", OWNER_PW);
    let own = split_url(call(l.far_gw.addr(), &there, "os_app_status", json!({"id": "demo"})).body["value"]["url"].as_str().unwrap());
    let free = || {
        let h: Vec<Held> = (0..2).map(|_| Held::open(l.far_gw.addr(), &own, "/hold", true)).collect();
        h.into_iter().all(|mut h| {
            let mut b = [0u8; 12];
            h.0.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            h.0.read_exact(&mut b).is_ok() && &b == b"HTTP/1.1 101"
        })
    };
    assert!(until(Duration::from_secs(5), free), "nothing of the link is left open on the far side");
    l.stop();
}

/// SEC-REVIEW-2: one person's downloads, uploads and shell calls have a share of the server; one more says so, another person's go on, and
/// a place is free again when one is over.
#[test]
fn one_persons_files_and_calls_leave_the_server_to_the_others() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let web: WebSettings = serde_json::from_value(json!({"listen": "127.0.0.1:0", "requestsMaxPerPerson": 2})).unwrap();
    let gw = Gateway::start(shell_on(&paths), web, true).unwrap();
    let addr = gw.addr();
    // Two sessions of one person count together.
    let (a, b) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "owner", OWNER_PW));
    let sam = sign_in(addr, "sam", SAM_PW);
    let upload = |b: &Browser, name: &str| {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(format!("POST /v1/upload?path={name} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nCookie: bos_sid={}\r\nX-BOS-CSRF: {}\r\nContent-Type: application/octet-stream\r\nContent-Length: 10\r\n\r\nhello", b.sid, b.csrf).as_bytes()).unwrap();
        s
    };
    let held = [upload(&a, "one.txt"), upload(&b, "two.txt")];
    std::thread::sleep(Duration::from_millis(400));
    let one_more = call(addr, &a, "os_login_status", json!({}));
    assert_eq!((one_more.status, one_more.body["code"].as_str()), (503, Some("busy")), "{}", one_more.raw);
    assert!(one_more.body["error"].as_str().unwrap().contains("Wait for one to finish"), "{}", one_more.raw);
    let file = send(addr, &addr.to_string(), "GET", "/v1/files/", &[("Cookie", format!("bos_sid={}", a.sid))], None);
    assert_eq!(file.status, 503, "{}", file.raw);
    assert_ne!(call(addr, &sam, "os_login_status", json!({})).status, 503, "another person");
    drop(held);
    std::thread::sleep(Duration::from_millis(400));
    assert_ne!(call(addr, &a, "os_login_status", json!({})).status, 503, "a place is free again");
}
