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
