// SPDX-License-Identifier: MPL-2.0
//! SWITCH-1: open a paired computer's own desktop, in one process: a far home (login on, the owner with a password) behind a real
//! gateway on port 0, a near home that dials it. The near side's `os_peer_open` gets a one-time sign-in ticket over the peer
//! link; the far gateway trades it once (`GET /?ticket=`) for a normal session of the person who paired there (a partitioned
//! cookie, then `/`). Single use, expiry, the far side's `desktop` grant, a ticket minted for another person, and the side that
//! cannot reach the other directly (`not_reachable`).

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::keyvault::{KeyVault, VaultSettings};
use battalion_host::shell::{access, CoreParts, NoHooks, ShellApi, ShellCore, ShellCtx};
use battalion_host::{Paths, Principal, Transport, UserId};
use battalion_server::{Gateway, WebSettings};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TICKET_TTL_MS: u64 = 1500;

// A ping of a few seconds: with 300 ms a PC that stood still for 0.6 s, as a busy one does, took the link down mid-test (SESSION-END-2).
fn fast() -> Value {
    json!({"pingMs": 5000, "callTimeoutMs": 10000, "reconnectMinMs": 50, "reconnectMaxMs": 300, "pollMs": 10, "desktopTicketTtlMs": TICKET_TTL_MS})
}

/// A shell on a temp home (its Files root in the temp dir, a cheap vault, fast `peers` settings). `login`: the owner gets a
/// password and login is turned on (the far computer people sign in to).
fn shell_at(home: &std::path::Path, login: bool) -> Arc<ShellApi> {
    let paths = Paths::new(home.join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &home.join("owner-files"));
    let mut doc: Value = serde_json::from_slice(&std::fs::read(paths.os_json()).unwrap()).unwrap();
    doc["peers"] = fast();
    std::fs::write(paths.os_json(), doc.to_string()).unwrap();
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    if login {
        let ps = Providers::shipped();
        battalion_host::usermgmt::add(&paths, "ann", "Ann", "user", 7).unwrap();
        auth::enroll(&paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret("owner-secret-1")).unwrap();
        auth::set_login(&paths, &ps, true).unwrap();
    }
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login_lock, _) = auth::start(&paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let vault = KeyVault::open_with(&paths, &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login: login_lock,
        auth: Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault,
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(&paths)),
        openwith: battalion_host::modules::openwith_slot(&paths),
        catalog: battalion_host::modules::openwith_slot(&paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(NoHooks))
}

fn owner() -> ShellCtx {
    ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local }
}

fn call(api: &ShellApi, cmd: &str, args: Value) -> Result<Value, String> {
    api.call(&owner(), cmd, args).map_err(|e| format!("{} [{}]", e.message, e.code))
}

fn until(limit: Duration, f: impl Fn() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    f()
}

/// One GET: the status, the raw head and the body.
fn get(addr: SocketAddr, path: &str, cookie: Option<&str>) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let c = cookie.map(|c| format!("Cookie: bos_sid={c}\r\n")).unwrap_or_default();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n{c}\r\n").as_bytes()).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).to_string();
    let status = text.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let (head, body) = text.split_once("\r\n\r\n").map(|(h, b)| (h.to_string(), b.to_string())).unwrap_or_default();
    (status, head, body)
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let want = format!("{}: ", name.to_ascii_lowercase());
    head.lines().find(|l| l.to_ascii_lowercase().starts_with(&want)).map(|l| &l[want.len()..])
}

/// The `bos_sid` a head sets.
fn cookie_of(head: &str) -> Option<String> {
    header(head, "set-cookie").and_then(|v| v.strip_prefix("bos_sid=")).map(|v| v.split(';').next().unwrap_or("").to_string()).filter(|v| !v.is_empty())
}

/// The path and query of the address `os_peer_open` answered, checked to point at `addr`.
fn path_of(open: &Value, addr: SocketAddr) -> String {
    let url = open["url"].as_str().unwrap_or_else(|| panic!("{open}"));
    let rest = url.strip_prefix(&format!("http://{addr}")).unwrap_or_else(|| panic!("{url} is not the far computer's address"));
    assert!(rest.starts_with("/?ticket="), "{url}");
    rest.to_string()
}

struct Pair {
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    far: Arc<ShellApi>,
    gw: Gateway,
    near: Arc<ShellApi>,
    id: String,
}

fn paired() -> Pair {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let far = shell_at(a.path(), true);
    let root = a.path().join("web");
    std::fs::create_dir_all(&root).unwrap();
    for page in ["index.html", "login.html"] {
        std::fs::write(root.join(page), format!("<!doctype html><title>{page}</title>")).unwrap();
    }
    let gw = Gateway::start(far.clone(), WebSettings { listen: "127.0.0.1:0".into(), root: root.to_string_lossy().into(), ..WebSettings::default() }, true).unwrap();
    let near = shell_at(b.path(), false);
    near.core.vault.create("correct horse battery").unwrap();
    let start = call(&far, "os_peer_pair_start", json!({"url": format!("http://{}", gw.addr())})).unwrap();
    let view = call(&near, "os_peer_add", json!({"link": start["link"]})).unwrap();
    let id = view["id"].as_str().unwrap().to_string();
    assert!(until(Duration::from_secs(10), || near.core.peer_links.is_online(&id) && far.core.peer_links.is_online(&id)), "the link comes up");
    Pair { _dirs: (a, b), far, gw, near, id }
}

#[test]
fn a_ticket_minted_over_the_link_signs_in_once_as_the_person_who_paired() {
    let p = paired();
    let addr = p.gw.addr();
    // The near side lists the far computer as one it can open directly; the far side lists the near one as not.
    let near_list = call(&p.near, "os_peer_list", json!({})).unwrap();
    assert_eq!(near_list["peers"][0]["direct"], true, "{near_list}");
    assert!(near_list["capabilities"].as_array().unwrap().iter().any(|c| c["id"] == "desktop" && c["onWhenMissing"] == true), "{near_list}");
    assert_eq!(call(&p.far, "os_peer_list", json!({})).unwrap()["peers"][0]["direct"], false);

    let open = call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap();
    assert!(open["expiresAt"].as_u64().is_some(), "{open}");
    assert_eq!(open["tellsState"], true, "PAIR-FIX-1: the far desktop says when it is up: {open}");
    let path = path_of(&open, addr);
    let (st, head, _) = get(addr, &path, None);
    assert_eq!(st, 302, "{head}");
    assert_eq!(header(&head, "location"), Some("/"));
    let set = header(&head, "set-cookie").unwrap();
    for part in ["HttpOnly", "Secure", "SameSite=None", "Partitioned", "Path=/"] {
        assert!(set.contains(part), "the framed session cookie carries {part}: {set}");
    }
    let sid = cookie_of(&head).unwrap();
    let (st, _, body) = get(addr, "/v1/session", Some(&sid));
    assert_eq!(st, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((v["value"]["signedIn"].as_bool(), v["value"]["user"].as_str(), v["value"]["method"].as_str()), (Some(true), Some("owner"), Some("peer")), "{v}");

    // Never reused: the same ticket again signs nobody in.
    let (st, head, body) = get(addr, &path, None);
    assert_eq!(st, 401, "{head}");
    assert!(cookie_of(&head).is_none() && body.contains("already used"), "{body}");
    assert!(body.contains(r#"parent.postMessage({bosDesktop:"sign_in"},"*")"#), "PAIR-FIX-1: the window around it is told at once: {body}");
    // A made-up ticket: refused the same way.
    let (st, head, _) = get(addr, &format!("/?ticket={}", "a".repeat(32)), None);
    assert_eq!(st, 401);
    assert!(cookie_of(&head).is_none());
}

#[test]
fn a_ticket_expires() {
    let p = paired();
    let addr = p.gw.addr();
    let path = path_of(&call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap(), addr);
    std::thread::sleep(Duration::from_millis(TICKET_TTL_MS + 200));
    let (st, head, _) = get(addr, &path, None);
    assert_eq!(st, 401, "expired after peers.desktopTicketTtlMs: {head}");
    assert!(cookie_of(&head).is_none());
}

#[test]
fn the_far_side_refuses_without_its_desktop_grant() {
    let p = paired();
    call(&p.far, "os_peer_set", json!({"id": p.id, "grants": {"desktop": {"on": false, "write": false}}})).unwrap();
    let e = call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap_err();
    assert!(e.ends_with("[permission]") && e.contains("desktop"), "{e}");
    // Turned on again: it opens.
    call(&p.far, "os_peer_set", json!({"id": p.id, "grants": {"desktop": {"on": true, "write": false}}})).unwrap();
    assert!(call(&p.near, "os_peer_open", json!({"id": p.id})).is_ok());
    // The side that only listens has no address for the other computer: SWITCH-2 opens it through the link, served by that
    // computer's own gateway; this near home runs none (no Browser access), so it says how to make it work (tests/switch2.rs
    // opens one that does).
    let e = call(&p.far, "os_peer_open", json!({"id": p.id})).unwrap_err();
    assert!(e.ends_with("[not_available]") && e.contains("Browser access"), "{e}");
    // Unknown id, and no live link.
    assert!(call(&p.near, "os_peer_open", json!({"id": "pnosuchpeer0"})).unwrap_err().ends_with("[not_found]"));
    drop(p.gw);
    assert!(until(Duration::from_secs(10), || !p.near.core.peer_links.is_online(&p.id)));
    let e = call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap_err();
    assert!(e.ends_with("[unreachable]"), "{e}");
}

#[test]
fn a_ticket_signs_in_only_the_person_it_was_minted_for() {
    let p = paired();
    let addr = p.gw.addr();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let (ticket, _) = p.far.core.peers.mint_desktop_ticket("ann", now);
    let (st, head, _) = get(addr, &format!("/?ticket={ticket}"), None);
    assert_eq!(st, 302);
    let (_, _, body) = get(addr, "/v1/session", Some(&cookie_of(&head).unwrap()));
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["value"]["user"], "ann", "{v}");
    // A person no longer on this computer: no session.
    let (ticket, _) = p.far.core.peers.mint_desktop_ticket("gone", now);
    let (st, head, _) = get(addr, &format!("/?ticket={ticket}"), None);
    assert_eq!(st, 401);
    assert!(cookie_of(&head).is_none());
}

/// App `id` with a page, installed for everyone on the home of `paths`.
fn install_app(paths: &Paths, id: &str) {
    let v = paths.content_dir(id, "1.0.0").unwrap();
    std::fs::create_dir_all(v.join("ui")).unwrap();
    std::fs::write(v.join("app.json"), format!(r#"{{"manifest":1,"id":"{id}","name":"App {id}","version":"1.0.0","contract":{{"min":1,"max":1}},"ui":{{"entry":"ui/index.html"}}}}"#)).unwrap();
    std::fs::write(v.join("ui/index.html"), "<!doctype html><title>app</title>").unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    let cj = paths.current_json(id).unwrap();
    std::fs::create_dir_all(cj.parent().unwrap()).unwrap();
    std::fs::write(&cj, serde_json::to_vec(&cur).unwrap()).unwrap();
}

/// One request naming `host`: (status, head, body).
fn send(addr: SocketAddr, host: &str, path: &str, headers: &[(&str, String)], body: Option<&Value>) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    let mut m = format!("{} {path} HTTP/1.1\r\nHost: {host}\r\n", if body.is_some() { "POST" } else { "GET" });
    for (n, v) in headers {
        m.push_str(&format!("{n}: {v}\r\n"));
    }
    if body.is_some() {
        m.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    s.write_all(format!("{m}\r\n{b}").as_bytes()).unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let raw = String::from_utf8_lossy(&out).to_string();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    (raw.split(' ').nth(1).unwrap().parse().unwrap(), head.to_string(), body.to_string())
}

/// The session a desktop ticket's address opens: its cookie and CSRF token.
fn session_of(addr: SocketAddr, path: &str) -> (String, String) {
    let (st, head, _) = get(addr, path, None);
    assert_eq!(st, 302, "{head}");
    let sid = cookie_of(&head).unwrap();
    let v: Value = serde_json::from_str(&get(addr, "/v1/session", Some(&sid)).2).unwrap();
    (sid, v["value"]["csrf"].as_str().unwrap().to_string())
}

fn post(addr: SocketAddr, s: &(String, String), path: &str, body: Value) -> Value {
    let h = [("Origin", format!("http://{addr}")), ("Cookie", format!("bos_sid={}", s.0)), ("X-BOS-CSRF", s.1.clone())];
    serde_json::from_str(&send(addr, &addr.to_string(), path, &h, Some(&body)).2).unwrap()
}

/// The address of app `id`'s page in session `s`, and who may frame it (its CSP `frame-ancestors`).
fn app_url(addr: SocketAddr, s: &(String, String), id: &str) -> String {
    let v = post(addr, s, "/v1/call", json!({"cmd": "os_app_page", "args": {"id": id}}));
    v["value"]["url"].as_str().unwrap_or_else(|| panic!("{v}")).to_string()
}
fn framers(addr: SocketAddr, url: &str) -> String {
    let (host, path) = url.strip_prefix("http://").unwrap().split_once('/').unwrap();
    let (st, head, _) = send(addr, host, &format!("/{path}"), &[], None);
    assert_eq!(st, 200, "{head}");
    assert_eq!(head.to_ascii_lowercase().matches("content-security-policy:").count(), 1, "{head}");
    header(&head, "content-security-policy").unwrap().split(';').map(str::trim).find(|d| d.starts_with("frame-ancestors")).unwrap().to_string()
}

/// PAIR-FIX-1: in the paired computer's window an app's page opens: that session's app pages may be framed by that one window, and by
/// nobody else, and only while the session, the pairing and its `desktop` switch last.
#[test]
fn only_the_paired_window_frames_the_apps_of_the_session_it_opened() {
    let p = paired();
    let addr = p.gw.addr();
    let port = addr.port();
    install_app(&p.far.core.paths, "cal");
    install_app(&p.far.core.paths, "notes");
    let window = battalion_host::peers::app_origin();
    let today = format!("frame-ancestors 'self' http://localhost:{port} http://127.0.0.1:{port}");
    let open = || session_of(addr, &path_of(&call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap(), addr));
    let switch = |on: bool| call(&p.far, "os_peer_set", json!({"id": p.id, "grants": {"desktop": {"on": on, "write": false}}})).unwrap();

    // The near computer's own window, and only it, on top of today's.
    let s = open();
    let url = app_url(addr, &s, "cal");
    assert_eq!(framers(addr, &url), format!("{today} {window}"));
    // The address without its field, with a wrong one, or with another app's: today's header.
    let plain = url.split('?').next().unwrap();
    assert_eq!(framers(addr, plain), today);
    assert_eq!(framers(addr, &format!("{plain}?bos-in={}", "0".repeat(64))), today);
    assert_eq!(framers(addr, &url.replace("cal--", "notes--")), today);
    // Nothing a request says adds a framer.
    let (host, path) = url.strip_prefix("http://").unwrap().split_once('/').unwrap();
    let (_, head, _) = send(addr, host, &format!("/{path}&page=https://evil.example&bos-in=https://evil.example"), &[("Referer", "https://evil.example/".into())], None);
    assert!(!head.contains("evil.example"), "{head}");

    // A second session of the same person (an older near computer names no window): today's address and header.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let other = session_of(addr, &format!("/?ticket={}", p.far.core.peers.mint_desktop_ticket("owner", now).0));
    let theirs = app_url(addr, &other, "cal");
    assert!(!theirs.contains('?'), "{theirs}");
    assert_eq!(framers(addr, &theirs), today);

    // Over the link, an origin that is not a BattalionOS window's is refused: no ticket, so no session.
    for bad in [json!("https://evil.example; script-src *"), json!("*"), json!("https://a.example https://b.example"), json!("https://a.example\r\nX: y"), json!("http://evil.example"), json!(7), json!(["https://a.example"])] {
        let e = p.near.core.peer_links.call(&p.id, "os_desktop_ticket", json!({"page": bad})).unwrap_err().to_string();
        assert!(e.ends_with("[bad_args]"), "{bad}: {e}");
    }
    assert!(p.near.core.peer_links.call(&p.id, "os_desktop_ticket", json!({})).unwrap()["ticket"].is_string(), "an older computer names none and opens as today");

    // The pairing's switch off: gone at once, and for good: turned on again it needs a new opening (docs/pairing.md section 10).
    switch(false);
    assert_eq!(framers(addr, &url), today);
    std::thread::sleep(Duration::from_millis(WebSettings::default().revalidate_ms + 500));
    switch(true);
    assert_eq!(framers(addr, &url), today);
    // Sign-out ends it, for that session only.
    let s = open();
    let url = app_url(addr, &s, "cal");
    assert_eq!(framers(addr, &url), format!("{today} {window}"));
    let s2 = open();
    let url2 = app_url(addr, &s2, "cal");
    assert_ne!(url, url2);
    assert_eq!(post(addr, &s, "/v1/logout", json!({}))["ok"], true);
    assert_eq!(framers(addr, &url), today);
    assert_eq!(framers(addr, &url2), format!("{today} {window}"));
    // Unpairing ends the rest.
    call(&p.far, "os_peer_remove", json!({"id": p.id})).unwrap();
    assert_eq!(framers(addr, &url2), today);
}

/// TUNNEL-APPS-1: the server's own pages (desktop, sign-in, unlock) may be framed by the server itself and by the one window the paired
/// session named. Signed out, that window gets a page of text with nothing to press, never the sign-in page.
#[test]
fn only_the_paired_window_frames_the_desktop_and_nobody_the_sign_in_page() {
    let p = paired();
    let addr = p.gw.addr();
    let window = battalion_host::peers::app_origin();
    let own = "frame-ancestors 'self'".to_string();
    let with_window = format!("{own} {window}");
    let page = |path: &str, sid: Option<&str>, dest: &str| {
        let mut h = vec![("Sec-Fetch-Dest", dest.to_string())];
        h.extend(sid.map(|s| ("Cookie", format!("bos_sid={s}"))));
        let (_, head, body) = send(addr, &addr.to_string(), path, &h, None);
        assert!(head.to_ascii_lowercase().matches("content-security-policy:").count() <= 1, "{head}");
        (header(&head, "content-security-policy").map(String::from), body)
    };
    // Nobody signed in: opened on its own it is the server's page, which no other site may frame; nor may one frame an API answer.
    for path in ["/", "/login.html"] {
        assert_eq!(page(path, None, "document").0, Some(own.clone()), "{path}");
        let (csp, body) = page(path, None, "iframe");
        assert!(csp.is_none() && body.contains("signed out") && body.contains("bosDesktop") && !body.contains("<title>login"), "{body}");
        for control in ["<form", "<input", "<button", "<a "] {
            assert!(!body.contains(control), "{body}");
        }
    }
    assert_eq!(page("/v1/session", None, "iframe").0, Some(own.clone()));
    assert_eq!(page("/nothing.html", None, "iframe").0, Some(own.clone()));

    // The paired window's session: that window too, also for the unlock page.
    let s = session_of(addr, &path_of(&call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap(), addr));
    assert_eq!(page("/", Some(&s.0), "iframe").0, Some(with_window.clone()));
    assert_eq!(post(addr, &s, "/v1/lock", json!({}))["ok"], true);
    assert_eq!(page("/login.html", Some(&s.0), "iframe").0, Some(with_window.clone()));

    // A session of a computer that named no window, and the person's own: the server only.
    let older = p.near.core.peer_links.call(&p.id, "os_desktop_ticket", json!({})).unwrap();
    let older = session_of(addr, &format!("/?ticket={}", older["ticket"].as_str().unwrap()));
    assert_eq!(page("/", Some(&older.0), "iframe").0, Some(own.clone()));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let mine = session_of(addr, &format!("/?ticket={}", p.far.core.peers.mint_desktop_ticket("owner", now).0));
    assert_eq!(page("/", Some(&mine.0), "iframe").0, Some(own.clone()));

    // Unpaired: that window frames nothing here any more.
    call(&p.far, "os_peer_remove", json!({"id": p.id})).unwrap();
    assert_eq!(page("/", Some(&s.0), "document").0, Some(own));
    assert!(page("/", Some(&s.0), "iframe").1.contains("signed out"));
}

/// PAIR-NOW-1: a computer too old to name its window gets one sentence in its frame, never an empty one, and no session. The desktop
/// itself stays for the server and the named window.
#[test]
fn a_window_too_old_to_name_itself_is_told_to_update() {
    let p = paired();
    let addr = p.gw.addr();
    let near = p.far.core.peers.list("owner")[0].id.clone();
    p.far.core.peers.set("owner", &near, Some("old <b>pc</b>"), None).unwrap();
    let open = |ask: Value, dest: &str| {
        let t = p.near.core.peer_links.call(&p.id, "os_desktop_ticket", ask).unwrap();
        send(addr, &addr.to_string(), &format!("/?ticket={}", t["ticket"].as_str().unwrap()), &[("Sec-Fetch-Dest", dest.to_string())], None)
    };
    let (st, head, body) = open(json!({}), "iframe");
    assert_eq!(st, 401, "{head}");
    assert!(header(&head, "content-security-policy").is_none() && header(&head, "x-frame-options").is_none(), "any window shows it: {head}");
    assert!(cookie_of(&head).is_none(), "it signs nobody in: {head}");
    assert!(body.contains("Update BattalionOS on old &lt;b&gt;pc&lt;/b&gt; first, then open this again."), "{body}");
    for control in ["<form", "<input", "<a ", "<iframe"] {
        assert!(!body.contains(control), "{body}");
    }
    // The same computer in a tab of its own, and one that names its window: the desktop, as before.
    assert_eq!(open(json!({}), "document").0, 302);
    assert_eq!(open(json!({"page": battalion_host::peers::app_origin()}), "iframe").0, 302);
}

/// The paired computer holds the cookie of a session it opened: turning its `desktop` switch off, or unpairing it, ends that session
/// and its open socket, also one an older computer (which names no window) opened. The person's own session stays.
#[test]
fn unpairing_or_the_switch_ends_the_sessions_that_computer_opened() {
    let p = paired();
    let addr = p.gw.addr();
    let open = |ask: Value| {
        let t = p.near.core.peer_links.call(&p.id, "os_desktop_ticket", ask).unwrap();
        session_of(addr, &format!("/?ticket={}", t["ticket"].as_str().unwrap()))
    };
    let socket = |s: &(String, String)| {
        let mut r = tungstenite::client::IntoClientRequest::into_client_request(format!("ws://{addr}/v1/ws")).unwrap();
        r.headers_mut().insert("Origin", format!("http://{addr}").parse().unwrap());
        r.headers_mut().insert("Cookie", format!("bos_sid={}", s.0).parse().unwrap());
        let t = TcpStream::connect(addr).unwrap();
        t.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        tungstenite::client::client(r, t).unwrap().0
    };
    let closes = |w: &mut tungstenite::WebSocket<TcpStream>, wait: Duration| {
        let end = Instant::now() + wait;
        while Instant::now() < end {
            match w.read() {
                Ok(tungstenite::Message::Close(_)) => return true,
                Ok(_) => {}
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(_) => return true,
            }
        }
        false
    };
    let signed_in = |s: &(String, String)| serde_json::from_str::<Value>(&get(addr, "/v1/session", Some(&s.0)).2).unwrap()["value"]["signedIn"] == true;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let own = session_of(addr, &format!("/?ticket={}", p.far.core.peers.mint_desktop_ticket("owner", now).0));
    let mut own_ws = socket(&own);
    let window = json!({"page": battalion_host::peers::app_origin()});
    let switch = |on: bool| call(&p.far, "os_peer_set", json!({"id": p.id, "grants": {"desktop": {"on": on, "write": false}}})).unwrap();

    let (named, older) = (open(window.clone()), open(json!({})));
    let mut sockets = [socket(&named), socket(&older)];
    switch(false);
    assert_eq!(sockets.each_mut().map(|w| closes(w, Duration::from_secs(5))), [true; 2], "the switch off closes their sockets");
    switch(true);
    assert!(!signed_in(&named) && !signed_in(&older), "they are over, not paused");
    // SESSION-END-2: also one that nobody has open and that asks for nothing while the switch is off.
    let quiet = open(window.clone());
    switch(false);
    std::thread::sleep(Duration::from_millis(WebSettings::default().revalidate_ms + 500));
    switch(true);
    assert!(!signed_in(&quiet), "over while the switch was off");

    let (with_socket, without) = (open(window), open(json!({})));
    assert!(signed_in(&with_socket) && signed_in(&without));
    let mut w = socket(&with_socket);
    call(&p.far, "os_peer_remove", json!({"id": p.id})).unwrap();
    assert!(!signed_in(&without), "unpaired: the next request is nobody's");
    assert!(closes(&mut w, Duration::from_secs(5)), "unpaired: the socket closes");
    assert!(!closes(&mut own_ws, Duration::from_millis(500)) && signed_in(&own), "the person's own session stays");
}

/// SESSION-END-2: signing out here ends the desktop of a paired computer that was opened at its own address, where it has a session of
/// its own: over the link at once, at the next contact when that computer was off. Another session's desktop stays.
#[test]
fn signing_out_here_ends_the_desktops_opened_at_their_own_address() {
    let mut p = paired();
    let far_addr = p.gw.addr();
    let ps = Providers::shipped();
    let npaths = p.near.core.paths.clone();
    auth::enroll(&npaths, &ps, &UserId::owner(), PASSWORD, &Credential::secret("owner-secret-1")).unwrap();
    auth::set_login(&npaths, &ps, true).unwrap();
    let near_gw = Gateway::start(p.near.clone(), WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }, true).unwrap();
    let here = near_gw.addr();
    let sign_in = || {
        let (st, head, body) = send(here, &here.to_string(), "/v1/login", &[("Origin", format!("http://{here}"))], Some(&json!({"user": "owner", "password": "owner-secret-1"})));
        assert_eq!(st, 200, "{head}");
        let v: Value = serde_json::from_str(&body).unwrap();
        (cookie_of(&head).unwrap(), v["value"]["csrf"].as_str().unwrap().to_string())
    };
    // A sign-in here, and the far desktop it opens (its session there).
    let desktop = || {
        let me = sign_in();
        let open = post(here, &me, "/v1/call", json!({"cmd": "os_peer_open", "args": {"id": p.id}}));
        (me, session_of(far_addr, &path_of(open.get("value").unwrap_or(&open), far_addr)))
    };
    let there = |s: &(String, String)| serde_json::from_str::<Value>(&get(far_addr, "/v1/session", Some(&s.0)).2).unwrap()["value"]["signedIn"] == true;
    let ((one, d1), (two, d2), (_three, d3)) = (desktop(), desktop(), desktop());
    // One opened but not traded yet: its ticket is void after the sign-out.
    let late = sign_in();
    let untraded = path_of(&post(here, &late, "/v1/call", json!({"cmd": "os_peer_open", "args": {"id": p.id}}))["value"], far_addr);
    assert!(there(&d1) && there(&d2) && there(&d3));

    // It can name only its own openings: a name that is not one, and another pairing's, end nothing.
    assert!(p.near.core.peer_links.call(&p.id, "os_desktop_end", json!({"openings": ["x"]})).is_ok());
    battalion_host::peerlink::serve_call(&p.far, &p.id, "os_desktop_end", json!({"openings": 7})).unwrap_err();

    for s in [&one, &late] {
        assert_eq!(post(here, s, "/v1/logout", json!({}))["ok"], true);
    }
    assert!(until(Duration::from_secs(5), || !there(&d1)), "signed out there too");
    assert!(there(&d2) && there(&d3), "the other sessions' desktops stay");
    assert!(until(Duration::from_secs(5), || p.near.core.peers.openings.owed(&p.id).is_empty()));
    assert_eq!(get(far_addr, &untraded, None).0, 401, "a ticket not traded yet is void");

    // The far computer is off at the sign-out: it hears of it when it is back.
    drop(p.gw);
    assert!(until(Duration::from_secs(10), || !p.near.core.peer_links.is_online(&p.id)));
    assert_eq!(post(here, &two, "/v1/logout", json!({}))["ok"], true);
    let start = || Gateway::start(p.far.clone(), WebSettings { listen: far_addr.to_string(), ..WebSettings::default() }, true);
    p.gw = (0..100).find_map(|_| start().ok().or_else(|| { std::thread::sleep(Duration::from_millis(50)); None })).unwrap();
    assert!(until(Duration::from_secs(10), || !there(&d2)), "ended at the next contact");
    assert!(there(&d3), "the session that did not sign out");
}

/// SESSION-END-2: on the near computer's own screen there is no browser session: someone else signing in there ends what the person
/// before opened.
#[test]
fn another_person_signing_in_at_the_screen_ends_the_desktops_opened_there() {
    let p = paired();
    let far_addr = p.gw.addr();
    let ps = Providers::shipped();
    let npaths = p.near.core.paths.clone();
    battalion_host::usermgmt::add(&npaths, "ann", "Ann", "user", 7).unwrap();
    auth::enroll(&npaths, &ps, &UserId::new("ann").unwrap(), PASSWORD, &Credential::secret("ann-secret-12")).unwrap();
    auth::enroll(&npaths, &ps, &UserId::owner(), PASSWORD, &Credential::secret("owner-secret-1")).unwrap();
    let there = session_of(far_addr, &path_of(&call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap(), far_addr));
    let signed_in = || serde_json::from_str::<Value>(&get(far_addr, "/v1/session", Some(&there.0)).2).unwrap()["value"]["signedIn"] == true;
    let screen = |user: &str, pw: &str| p.near.call(&ShellCtx { label: access::LOGIN.into(), ..owner() }, "os_login_submit", json!({"user": user, "password": pw})).unwrap();
    // The same person unlocking their own screen ends nothing.
    screen("owner", "owner-secret-1");
    assert!(!until(Duration::from_millis(700), || !signed_in()));
    screen("ann", "ann-secret-12");
    assert!(until(Duration::from_secs(5), || !signed_in()));
}

/// SEC-REVIEW-2: unpairing on the near computer while this one is off, or cannot be reached, cannot be told to it. The desktops it opened
/// here end `peers.openerLostMs` after it was last heard from, however busy they are. The person's own session stays.
#[test]
fn desktops_of_a_computer_that_is_not_heard_from_end() {
    const HOUR: u64 = 60 * 60 * 1000;
    let p = paired();
    let addr = p.gw.addr();
    let theirs = session_of(addr, &path_of(&call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap(), addr));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let own = session_of(addr, &format!("/?ticket={}", p.far.core.peers.mint_desktop_ticket("owner", now).0));
    let signed_in = |s: &(String, String)| serde_json::from_str::<Value>(&get(addr, "/v1/session", Some(&s.0)).2).unwrap()["value"]["signedIn"] == true;
    // While the link is up, time alone ends nothing.
    p.gw.advance_clock(2 * HOUR);
    assert!(signed_in(&theirs) && signed_in(&own));
    // The near computer is gone for this one: its `bye` never comes.
    p.far.core.peer_links.close_accepted();
    drop(p.near);
    assert!(until(Duration::from_secs(10), || !p.far.core.peer_links.is_online(&p.id)), "the link is down");
    assert!(p.far.core.peers.get(&p.id).is_some(), "it was told nothing");
    p.gw.advance_clock(2 * HOUR);
    assert!(until(Duration::from_secs(5), || !signed_in(&theirs)), "not heard from for longer than an hour");
    assert!(signed_in(&own), "the person's own session stays");
}
