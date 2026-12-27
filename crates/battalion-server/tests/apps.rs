// SPDX-License-Identifier: MPL-2.0
//! WEB-5: app pages in a browser, on a real (temporary) home, port 0. `os_app_page` names each (person, app) its own origin
//! (`<app>--<uid>.localhost`); the app host serves the app's files only (a wrong person or app refused, no `/v1`, the session
//! cookie never set for it nor read on it); `sandbox` mode serves the page under `/apps/<uid>/<app>/` as an opaque origin and
//! refuses an app that keeps data in the browser; two people's app stores are apart.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::shell::{CoreParts, NoHooks, ShellApi, ShellCore};
use battalion_host::{Paths, UserId};
use battalion_server::{Gateway, WebSettings};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

const OWNER_PW: &str = "owner-secret-1";
const SAM_PW: &str = "sam-secret-1";

fn shell_on(paths: &Paths) -> Arc<ShellApi> {
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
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

/// Install app `id` (a page `ui/index.html` + `ui/app.js`; `storage`: its manifest says `ui.storage`) as the current version.
fn install(paths: &Paths, id: &str, storage: bool, owner: Option<&str>) {
    let v = paths.content_dir(id, "1.0.0").unwrap();
    std::fs::create_dir_all(v.join("ui")).unwrap();
    let ui = if storage { r#"{"entry":"ui/index.html","storage":true}"# } else { r#"{"entry":"ui/index.html"}"# };
    std::fs::write(v.join("app.json"), format!(r#"{{"manifest":1,"id":"{id}","name":"App {id}","version":"1.0.0","contract":{{"min":1,"max":1}},"ui":{ui}}}"#)).unwrap();
    std::fs::write(v.join("ui/index.html"), "<!doctype html><html><head><title>app</title></head><body><script src=\"app.js\"></script></body></html>").unwrap();
    std::fs::write(v.join("ui/app.js"), "console.log(1)").unwrap();
    std::fs::write(v.join("secret.txt"), "package file outside the page folder").unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: owner.map(String::from) };
    let cj = paths.current_json(id).unwrap();
    std::fs::create_dir_all(cj.parent().unwrap()).unwrap();
    std::fs::write(&cj, serde_json::to_vec(&cur).unwrap()).unwrap();
}

/// A home with login on: the owner and `sam` (role user) with passwords; apps `cal`, `keeper` (which says `ui.storage`) and
/// `mine` (the owner's private install, UR-5). The owner's Files root is in the temp dir (WEB-FIX-13).
fn home(d: &std::path::Path) -> Paths {
    let paths = Paths::new(d.join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.join("owner-files"));
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    let ps = Providers::shipped();
    battalion_host::usermgmt::add(&paths, "sam", "Sam", "user", 7).unwrap();
    auth::enroll(&paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret(OWNER_PW)).unwrap();
    auth::enroll(&paths, &ps, &UserId::new("sam").unwrap(), PASSWORD, &Credential::secret(SAM_PW)).unwrap();
    auth::set_login(&paths, &ps, true).unwrap();
    install(&paths, "cal", false, None);
    install(&paths, "keeper", true, None);
    install(&paths, "mine", false, Some("owner"));
    paths
}

fn start(paths: &Paths, app_origins: &str) -> Gateway {
    Gateway::start(shell_on(paths), WebSettings { listen: "127.0.0.1:0".into(), app_origins: app_origins.into(), ..WebSettings::default() }, true).unwrap()
}

struct Answer {
    status: u16,
    body: Value,
    text: String,
    raw: String,
}

impl Answer {
    fn code(&self) -> Option<&str> {
        self.body["code"].as_str()
    }
    fn header(&self, name: &str) -> Option<String> {
        let want = format!("{}: ", name.to_ascii_lowercase());
        self.raw.lines().take_while(|l| !l.is_empty()).find(|l| l.to_ascii_lowercase().starts_with(&want)).map(|l| l[want.len()..].to_string())
    }
}

/// One request to `addr` naming `host` in its `Host` header.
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
    s.read_to_end(&mut out).unwrap();
    let raw = String::from_utf8_lossy(&out).to_string();
    let status = raw.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let text = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    Answer { status, body: serde_json::from_str(&text).unwrap_or(Value::Null), text, raw }
}

struct Browser {
    sid: String,
    csrf: String,
    set_cookie: String,
}

fn sign_in(addr: SocketAddr, user: &str, pw: &str) -> Browser {
    let a = send(addr, &addr.to_string(), "POST", "/v1/login", &[("Origin", format!("http://{addr}"))], Some(&json!({"user": user, "password": pw})));
    assert_eq!(a.status, 200, "{}", a.raw);
    let set_cookie = a.header("set-cookie").expect("a session cookie");
    let sid = set_cookie.strip_prefix("bos_sid=").unwrap().split(';').next().unwrap().to_string();
    Browser { sid, csrf: a.body["value"]["csrf"].as_str().unwrap().to_string(), set_cookie }
}

fn call(addr: SocketAddr, b: &Browser, cmd: &str, args: Value) -> Answer {
    let h = vec![("Origin", format!("http://{addr}")), ("Cookie", format!("bos_sid={}", b.sid)), ("X-BOS-CSRF", b.csrf.clone())];
    send(addr, &addr.to_string(), "POST", "/v1/call", &h, Some(&json!({"cmd": cmd, "args": args})))
}

#[test]
fn each_person_and_app_has_its_own_origin_and_the_app_host_serves_only_that_apps_files() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = start(&paths, "auto");
    let addr = gw.addr();
    let port = addr.port();
    let sam = sign_in(addr, "sam", SAM_PW);
    let owner = sign_in(addr, "owner", OWNER_PW);

    // The page of `cal` for sam, and for the owner: two origins (the shell is on 127.0.0.1: app hosts hang under localhost).
    let p = call(addr, &sam, "os_app_page", json!({"id": "cal"}));
    assert_eq!(p.status, 200, "{}", p.raw);
    let v = &p.body["value"];
    assert_eq!(v["origin"], format!("http://cal--sam.localhost:{port}"));
    assert_eq!(v["url"], format!("http://cal--sam.localhost:{port}/ui/index.html"));
    assert!(v.get("sandbox").is_none());
    let o = call(addr, &owner, "os_app_page", json!({"id": "cal"}));
    assert_eq!(o.body["value"]["origin"], format!("http://cal--owner.localhost:{port}"));

    // The app host serves the page (the OS scrollbar style first) and its files, framed only by the shell's origins.
    let host = format!("cal--sam.localhost:{port}");
    let page = send(addr, &host, "GET", "/ui/index.html", &[], None);
    assert_eq!(page.status, 200, "{}", page.raw);
    assert!(page.text.contains("data-bos=\"scrollbars\"") && page.text.contains("<title>app</title>"));
    let csp = page.header("content-security-policy").unwrap();
    assert!(csp.contains("default-src 'self'") && csp.contains(&format!("frame-ancestors 'self' http://localhost:{port} http://127.0.0.1:{port};")) || csp.ends_with(&format!("http://127.0.0.1:{port}")), "{csp}");
    assert!(!csp.contains("[::1]"), "{csp}");
    let ico = send(addr, &host, "GET", "/favicon.ico", &[], None);
    assert_eq!(ico.status, 200, "{}", ico.raw);
    assert!(!csp.contains("sandbox"), "{csp}");
    assert_eq!(send(addr, &host, "GET", "/ui/app.js", &[], None).text, "console.log(1)");
    // A root-absolute url resolves beside the entry page; nothing outside the app's version folder.
    assert_eq!(send(addr, &host, "GET", "/app.js", &[], None).text, "console.log(1)");
    for escape in ["/../../../etc/users.json", "/%2e%2e/%2e%2e/current.json", "/ui/..%5c..%5capp.json"] {
        let a = send(addr, &host, "GET", escape, &[], None);
        assert!(matches!(a.status, 403 | 404) && !a.text.contains("users"), "{escape}: {}", a.raw);
    }
    assert_eq!(send(addr, &host, "POST", "/ui/index.html", &[], None).code(), Some("method_not_allowed"));
}

#[test]
fn a_wrong_person_or_app_host_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = start(&paths, "auto");
    let addr = gw.addr();
    let port = addr.port();
    for host in [format!("cal--nobody.localhost:{port}"), format!("nope--sam.localhost:{port}"), format!("cal--.localhost:{port}"), format!("--sam.localhost:{port}"), format!("cal-sam.localhost:{port}")] {
        let a = send(addr, &host, "GET", "/ui/index.html", &[], None);
        assert!(matches!(a.status, 403 | 404), "{host}: {}", a.raw);
        assert!(!a.text.contains("<title>app</title>"), "{host} served the page");
    }
    // UR-5B: the owner's private install is not sam's: no host for sam, while the owner's is served.
    assert_eq!(send(addr, &format!("mine--sam.localhost:{port}"), "GET", "/ui/index.html", &[], None).status, 404);
    assert_eq!(send(addr, &format!("mine--owner.localhost:{port}"), "GET", "/ui/index.html", &[], None).status, 200);
    let sam = sign_in(addr, "sam", SAM_PW);
    let p = call(addr, &sam, "os_app_page", json!({"id": "mine"}));
    assert_eq!((p.code(), p.body["error"].as_str()), (Some("not_found"), Some("app 'mine' is not installed")), "{}", p.raw);
    // A name this server does not answer to, even with a real person and app in front.
    assert_eq!(send(addr, &format!("cal--sam.evil.example:{port}"), "GET", "/ui/index.html", &[], None).code(), Some("host"));
    // A page of another origin may not reach an app host.
    let other = send(addr, &format!("cal--sam.localhost:{port}"), "GET", "/ui/app.js", &[("Origin", format!("http://cal--owner.localhost:{port}"))], None);
    assert_eq!(other.code(), Some("origin"));
    // In sandbox mode there are no app hosts at all.
    drop(gw);
    let gw = start(&paths, "sandbox");
    let a = send(gw.addr(), &format!("cal--sam.localhost:{}", gw.addr().port()), "GET", "/ui/index.html", &[], None);
    assert_eq!(a.code(), Some("host"), "{}", a.raw);
}

#[test]
fn the_session_cookie_is_never_sent_to_nor_read_on_an_app_host() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = start(&paths, "auto");
    let addr = gw.addr();
    let port = addr.port();
    let sam = sign_in(addr, "sam", SAM_PW);
    // Host-only: no Domain attribute, so a browser never sends it to `<app>--<uid>.<host>`.
    assert!(!sam.set_cookie.to_ascii_lowercase().contains("domain="), "{}", sam.set_cookie);
    // A request that carries it anyway (a client that ignores the rule) gets no API on an app host, and the cookie does nothing.
    let host = format!("cal--sam.localhost:{port}");
    let cookie = ("Cookie", format!("bos_sid={}", sam.sid));
    let s = send(addr, &host, "GET", "/v1/session", &[cookie.clone()], None);
    assert_eq!(s.code(), Some("not_found"), "{}", s.raw);
    assert!(!s.text.contains("\"signedIn\""));
    let c = send(addr, &host, "POST", "/v1/call", &[cookie.clone(), ("X-BOS-CSRF", sam.csrf.clone()), ("Origin", format!("http://{host}"))], Some(&json!({"cmd": "os_users_list"})));
    assert_eq!(c.code(), Some("not_found"), "{}", c.raw);
    let page = send(addr, &host, "GET", "/ui/index.html", &[cookie], None);
    assert_eq!(page.status, 200);
    assert!(page.header("set-cookie").is_none(), "an app host never sets a cookie");
}

#[test]
fn sandbox_pages_are_opaque_origins_and_an_app_that_keeps_browser_storage_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = start(&paths, "sandbox");
    let addr = gw.addr();
    let sam = sign_in(addr, "sam", SAM_PW);
    let p = call(addr, &sam, "os_app_page", json!({"id": "cal"}));
    assert_eq!(p.status, 200, "{}", p.raw);
    let v = &p.body["value"];
    assert_eq!(v["origin"], "null");
    assert_eq!(v["sandbox"], "allow-scripts allow-forms");
    assert_eq!(v["url"], format!("http://{addr}/apps/sam/cal/ui/index.html"));

    // Served with a CSP sandbox (opaque even when opened on its own), loadable by the opaque page itself (Origin: null).
    let page = send(addr, &addr.to_string(), "GET", "/apps/sam/cal/ui/index.html", &[], None);
    assert_eq!(page.status, 200, "{}", page.raw);
    assert!(page.header("content-security-policy").unwrap().contains("sandbox allow-scripts allow-forms"));
    let js = send(addr, &addr.to_string(), "GET", "/apps/sam/cal/ui/app.js", &[("Origin", "null".into())], None);
    assert_eq!((js.status, js.text.as_str()), (200, "console.log(1)"));
    assert_eq!(js.header("access-control-allow-origin").as_deref(), Some("*"));
    // A wrong person or app: the same refusal; another site's page: refused.
    assert_eq!(send(addr, &addr.to_string(), "GET", "/apps/nobody/cal/ui/index.html", &[], None).status, 404);
    assert_eq!(send(addr, &addr.to_string(), "GET", "/apps/sam/nope/ui/index.html", &[], None).status, 404);
    assert_eq!(send(addr, &addr.to_string(), "GET", "/apps/sam/cal/ui/app.js", &[("Origin", "http://evil.example".into())], None).code(), Some("origin"));

    // An app whose page keeps data in the browser is refused with a message, not run without its storage.
    let k = call(addr, &sam, "os_app_page", json!({"id": "keeper"}));
    assert_eq!(k.code(), Some("not_available"), "{}", k.raw);
    assert!(k.body["error"].as_str().unwrap().contains("keeps its data in the browser"), "{}", k.raw);
    // In subdomain mode the same app opens (its own origin keeps its storage).
    drop(gw);
    let gw = start(&paths, "auto");
    let sam = sign_in(gw.addr(), "sam", SAM_PW);
    assert_eq!(call(gw.addr(), &sam, "os_app_page", json!({"id": "keeper"})).status, 200);
    // And the sandbox path is not served in subdomain mode.
    assert_eq!(send(gw.addr(), &gw.addr().to_string(), "GET", "/apps/sam/cal/ui/index.html", &[], None).status, 404);
}

#[test]
fn two_peoples_app_stores_are_apart() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let gw = start(&paths, "auto");
    let addr = gw.addr();
    let sam = sign_in(addr, "sam", SAM_PW);
    let owner = sign_in(addr, "owner", OWNER_PW);
    let set = |b: &Browser, v: &str| call(addr, b, "os_frame_store", json!({"id": "cal", "cmd": "os_store_set", "args": {"key": "events", "value": v}}));
    assert_eq!(set(&sam, "sam's dentist").status, 200, "{}", set(&sam, "x").raw);
    assert_eq!(set(&owner, "owner's flight").status, 200);
    let get = |b: &Browser| call(addr, b, "os_frame_store", json!({"id": "cal", "cmd": "os_store_get", "args": {"key": "events"}})).body["value"].clone();
    assert_eq!(get(&sam).to_string().contains("sam's dentist"), true, "{}", get(&sam));
    assert!(!get(&sam).to_string().contains("owner's flight"));
    assert!(get(&owner).to_string().contains("owner's flight") && !get(&owner).to_string().contains("dentist"), "{}", get(&owner));
}

/// WEB-APPS-1: `os_open_app_window` over the gateway (the desktop's is a native-window command): an installed app with a page says
/// `os://app-open` to the caller's shell, for the caller only; a missing app, another person's private app and a bad id are refused
/// with nothing said.
#[test]
fn opening_an_app_in_a_browser_says_app_open_to_the_caller_only() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    let shell = shell_on(&paths);
    let events = shell.events().clone();
    let gw = Gateway::start(shell, WebSettings { listen: "127.0.0.1:0".into(), app_origins: "auto".into(), ..WebSettings::default() }, true).unwrap();
    let addr = gw.addr();
    let sam = sign_in(addr, "sam", SAM_PW);
    let opens = |after: u64| -> Vec<(String, Option<String>, Option<String>)> {
        let (_, evs) = events.since(after, Duration::from_millis(0));
        evs.into_iter()
            .filter(|e| e.kind == battalion_host::shell::events::APP_OPEN)
            .map(|e| (e.data.as_str().unwrap_or_default().to_string(), e.shell.as_ref().and_then(|s| s.user.clone()), e.shell.and_then(|s| s.window)))
            .collect()
    };
    let (start, _) = events.since(u64::MAX, Duration::from_millis(0));

    let a = call(addr, &sam, "os_open_app_window", json!({"id": "cal"}));
    assert_eq!(a.status, 200, "{}", a.raw);
    assert_eq!(opens(start), vec![("cal".to_string(), Some("sam".to_string()), Some("main".to_string()))]);

    let (mark, _) = events.since(u64::MAX, Duration::from_millis(0));
    for (id, code) in [("nope", Some("not_found")), ("mine", Some("not_found")), ("../x", None)] {
        let r = call(addr, &sam, "os_open_app_window", json!({"id": id}));
        assert_ne!(r.status, 200, "{id}: {}", r.raw);
        assert!(r.code().is_some() && (code.is_none() || r.code() == code), "{id}: {}", r.raw);
    }
    assert!(opens(mark).is_empty(), "a refused open said app-open");
}

/// WEB-APPS-1: the server trusts the OS publisher key of the desktop's tauri.conf.json (so the bundled Armory holds armory.manage).
#[test]
fn the_server_trusts_the_os_publisher_key() {
    let k = battalion_server::os_public_key().expect("tauri.conf.json names the OS updater key");
    let conf: Value = serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../battalion-desktop/tauri.conf.json")).unwrap()).unwrap();
    assert_eq!(k, conf["plugins"]["updater"]["pubkey"].as_str().unwrap());
}

/// BUG-HUNT-2: an app page may show a picture it made itself from bytes it already has (Files' preview of a picture); scripts and other
/// origins stay out.
#[test]
fn an_app_page_shows_its_own_pictures() {
    let csp = battalion_host::pagefiles::csp_for(&[], None);
    let of = |name: &str| csp.split("; ").find(|d| d.starts_with(name)).unwrap().to_string();
    assert_eq!(of("img-src"), "img-src 'self' data: blob:");
    // REMOTE-APPS-1: and code the page made itself; no inline script, no other origin.
    assert_eq!(of("script-src"), "script-src 'self' blob:");
}
