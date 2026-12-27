// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPS-1 (docs/remote-apps.md): an ordinary web app, not changed for BattalionOS in any way, works in a browser at a server and
//! through a paired computer's link as on its own computer (that one: battalion-desktop tests/remote_apps.rs); and an app's address lets
//! in only whoever opened the app.

mod linked;
mod ordinary;

use linked::*;
use ordinary::Page;
use std::path::{Path, PathBuf};

const LIB: &str = if cfg!(windows) {
    "lib/ordinary_app.dll"
} else if cfg!(target_os = "macos") {
    "lib/libordinary_app.dylib"
} else {
    "lib/libordinary_app.so"
};

/// The app's library, freshly built (as tests/procproxy.rs does: a cdylib is no dependency of a test).
fn library() -> PathBuf {
    static P: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(std::process::Command::new("cargo").args(["build", "-p", "ordinary-app"]).current_dir(ws).status().unwrap().success(), "could not build the app");
        let name = Path::new(LIB).file_name().unwrap().to_owned();
        std::env::current_exe().unwrap().ancestors().skip(1).take(6).map(|d| d.join(&name)).find(|p| p.is_file()).expect("the library near the test binary")
    })
    .clone()
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (f, t) = (e.path(), to.join(e.file_name()));
        if f.is_dir() { copy(&f, &t) } else { std::fs::copy(&f, &t).map(|_| ()).unwrap() }
    }
}

/// The app as its package holds it, installed as `id` and running.
fn run_app(shell: &ShellApi, id: &str) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ordinary-app");
    let paths = &shell.core.paths;
    let v = paths.content_dir(id, "1.0.0").unwrap();
    copy(&fixture.join("ui"), &v.join("ui"));
    std::fs::create_dir_all(v.join("lib")).unwrap();
    std::fs::copy(library(), v.join(LIB)).unwrap();
    let mut m: Value = serde_json::from_slice(&std::fs::read(fixture.join("app.json")).unwrap()).unwrap();
    m["id"] = json!(id);
    std::fs::write(v.join("app.json"), m.to_string()).unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    std::fs::write(paths.current_json(id).unwrap(), serde_json::to_vec(&cur).unwrap()).unwrap();
    call(shell, "os_start_app", json!({"id": id})).unwrap();
}

/// What a browser does with the address `os_app_page` gives: opens it in the desktop's frame, and goes on where it is sent.
fn enter(addr: SocketAddr, url: &str) -> Page {
    let (host, path) = url.strip_prefix("http://").unwrap().split_once('/').unwrap();
    let mut page = Page::new(addr, host);
    let a = page.raw("GET", &format!("/{path}&bos-app=ordinary"), &[("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Mode", "navigate"), ("Sec-Fetch-Dest", "iframe")], b"");
    assert_eq!((a.status, a.headers("location")), (302, vec!["/ui/index.html?bos-app=ordinary".to_string()]), "{}", a.head);
    let set = a.headers("set-cookie");
    assert!(set.len() == 2 && set.iter().all(|c| c.starts_with("bos_app=") && c.contains("HttpOnly; Secure; SameSite=None") && c.ends_with("Path=/")), "{set:?}");
    page.keep(&a);
    page
}

/// The far desktop's answer to `cmd` for app `id`.
fn far_url(p: &Pair, w: &(String, String), cmd: &str, id: &str) -> String {
    let v = far_post(p, w, "/v1/call", json!({"cmd": cmd, "args": {"id": id}}));
    v["value"]["url"].as_str().unwrap_or_else(|| panic!("{v}")).to_string()
}

#[test]
fn an_ordinary_app_works_at_a_server() {
    let d = tempfile::tempdir().unwrap();
    let shell = shell_at(d.path(), HostKind::Server, true, &peers_settings(json!({})));
    run_app(&shell, "ordinary");
    let gw = serve(&shell);
    let addr = gw.addr();
    let host = format!("localhost:{}", addr.port());
    let own = [("Origin", format!("http://{host}")), ("Content-Type", "application/json".to_string())];
    let sign_in = || {
        let (st, head, b) = http(addr, &host, "POST", "/v1/login", &own, json!({"user": "owner", "password": "owner-secret-1"}).to_string().as_bytes());
        assert_eq!(st, 200, "{head}");
        let v: Value = serde_json::from_slice(&b).unwrap();
        [own[0].clone(), own[1].clone(), ("Cookie", format!("bos_sid={}", set_cookie(&head, "bos_sid").unwrap())), ("X-BOS-CSRF", v["value"]["csrf"].as_str().unwrap().to_string())]
    };
    let post = |me: &[(&str, String)], path: &str, body: Value| serde_json::from_slice::<Value>(&http(addr, &host, "POST", path, me, body.to_string().as_bytes()).2).unwrap();
    let me = sign_in();
    let v = post(&me, "/v1/call", json!({"cmd": "os_app_page", "args": {"id": "ordinary"}}));
    let url = v["value"]["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("http://ordinary--owner.{host}/ui/index.html?bos-enter=.")), "{url}");
    let mut page = enter(addr, url);
    ordinary::works(&mut page);

    // The address alone: the files everyone gets, and nothing of the program. The ticket was good once.
    let nobody = Page::new(addr, &page.host);
    assert_eq!((nobody.get("/assets/app.js").status, nobody.get("/api/hello?who=you").status, nobody.post("/api/login", b"").status), (200, 401, 401));
    let again = nobody.raw("GET", &url[url.find("/ui/").unwrap()..], &[], b"");
    assert_eq!((again.status, again.headers("set-cookie").len()), (302, 0));
    // The app's worker leaves the address with a ticket to the OS.
    let worker = nobody.raw("GET", "/sw.js", &[("Service-Worker", "script")], b"").text();
    assert!(worker.starts_with("addEventListener(\"fetch\"") && worker.contains("bos-enter") && worker.contains("importScripts"), "{worker}");

    // Locked: nothing of the program. Signed out: over, an open socket too.
    let mut w = ordinary::socket(&page, &page.origin()).unwrap();
    post(&me, "/v1/lock", json!({}));
    let a = page.get("/api/me");
    assert!(a.status == 409 && a.text().contains("locked"), "{} {}", a.head, a.text());
    post(&me, "/v1/unlock", json!({"password": "owner-secret-1"}));
    assert_eq!(page.get("/api/me").status, 200);
    post(&me, "/v1/logout", json!({}));
    assert_eq!(page.get("/api/me").status, 401);
    assert!(w.read().is_err(), "its socket ended");
    shell.core.sups.stop_all();
}

#[test]
fn an_ordinary_app_works_through_the_link() {
    let p = paired(json!({"tunnelMaxBodyBytes": 4_000_000, "tunnelIdleMs": 1500}));
    let far = p.far.clone().unwrap();
    run_app(&far, "ordinary");
    let w = walk_in(&p);
    let addr = p.near_gw.addr();
    let url = far_url(&p, &w, "os_app_page", "ordinary");
    assert!(url.starts_with(&format!("http://peer-{}--ordinary--owner.localhost:{}/ui/index.html?bos-enter=", p.id, addr.port())), "{url}");
    assert!(!url.contains(&w.0) && !url.contains(&w.1), "no cookie of the desktop is in it");
    let mut page = enter(addr, &url);
    ordinary::works(&mut page);
    // The desktop of the far computer frames it, in this computer's window, and nobody else.
    let csp = page.get("/ui/index.html").headers("content-security-policy").remove(0);
    let framers = csp.split("frame-ancestors ").nth(1).unwrap().to_string();
    assert_eq!(framers, format!("'self' {} http://localhost:{port} http://127.0.0.1:{port} {}", p.origin(), battalion_host::peers::app_origin(), port = addr.port()));
    // Silent for longer than the link lets a desktop's connection be: an app's socket stays.
    let mut s = ordinary::socket(&page, &page.origin()).unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    s.send(tungstenite::Message::text("still")).unwrap();
    assert_eq!(s.read().unwrap().to_text().unwrap(), "echo still");
    // The address the OS names for the program works without a cookie, as it says who may itself.
    let status = far_url(&p, &w, "os_app_status", "ordinary");
    let (_, path) = status.strip_prefix("http://").unwrap().split_once('/').unwrap();
    let nobody = Page::new(addr, &page.host);
    assert_eq!(nobody.get(&format!("/{path}/api/hello?who=you")).text(), r#"{"hello":"you"}"#);
    // What Services 0.5.3 takes for its engine's address (its `engineAt`), and it asks at no other: the page's own origin, then exactly
    // `/_bos/proc/<letters, digits, - and _>`.
    assert!(status.starts_with(&format!("http://{}/_bos/proc/", page.host)), "{status}");
    let segment = path.strip_prefix("_bos/proc/").unwrap().trim_end_matches('/');
    assert!(segment.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{segment}");
    // One half alone, a wrong one, the two swapped, either cut short, or joined otherwise: nothing.
    let (token, near) = (&segment[..segment.len() - 65], &segment[segment.len() - 64..]);
    let wrong: String = near.chars().rev().collect();
    for s in [token.to_string(), format!("{token}-{wrong}"), format!("-{near}"), near.to_string(), format!("{near}-{token}"), format!("{token}-{}", &near[1..]), format!("{token}-{}", &near[..63]), format!("{token}{near}"), format!("{token}.{near}")] {
        assert_eq!(nobody.get(&format!("/_bos/proc/{s}/api/hello?who=you")).status, 401, "{s}");
    }
    // The near half is right, the far one is not: the far computer knows no such token.
    for t in [&token[1..], "made-up"] {
        assert_eq!(nobody.get(&format!("/_bos/proc/{t}-{near}/api/hello?who=you")).status, 404, "{t}");
    }
    far.core.sups.stop_all();
}

/// An app's address through the link lets in whoever opened the app there, and not another app, another site, or the far computer's
/// network.
#[test]
fn an_apps_own_address_through_the_link_is_that_apps_alone() {
    let p = paired(json!({}));
    let far = p.far.clone().unwrap();
    run_app(&far, "ordinary");
    run_app(&far, "other");
    let w = walk_in(&p);
    let addr = p.near_gw.addr();
    let url = far_url(&p, &w, "os_app_page", "ordinary");
    let page = enter(addr, &url);
    let other = enter_as(addr, &far_url(&p, &w, "os_app_page", "other"));
    assert_eq!((page.get("/api/me").status, page.get("/assets/app.js").status), (401, 200), "the app's own answer, and its file");
    // Nobody: not even a file. The ticket again, or at another app's address: nothing.
    let nobody = Page::new(addr, &page.host);
    for path in ["/", "/ui/index.html", "/assets/app.js", "/api/hello?who=you", "/_bos/peer/enter?t=x", "/_bos/proc/x/health"] {
        assert_eq!(nobody.get(path).status, 401, "{path}");
    }
    let ticket = &url[url.find("/ui/").unwrap()..];
    let a = nobody.raw("GET", ticket, &[], b"");
    assert!(a.headers("set-cookie").is_empty(), "spent: {}", a.head);
    let fresh = far_url(&p, &w, "os_app_page", "ordinary");
    let fresh = &fresh[fresh.find("/ui/").unwrap()..];
    assert_eq!(Page::new(addr, &other.host).raw("GET", fresh, &[], b"").status, 401);
    // One app's cookie at another's address; half of it changed; the desktop's cookies here, and this one at the desktop.
    let with = |host: &str, jar: &[(&str, &str)]| Page { addr, host: host.into(), jar: jar.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect() };
    let mine = page.jar[0].1.clone();
    let (near, far_half) = mine.split_once('.').unwrap();
    let flip = |s: &str| s.chars().rev().collect::<String>();
    assert_eq!(with(&other.host, &[("bos_app", &mine)]).get("/api/hello?who=you").status, 401);
    assert_eq!(with(&page.host, &[("bos_app", &format!("{}.{far_half}", flip(near)))]).get("/api/hello?who=you").status, 401);
    assert_eq!(with(&page.host, &[("bos_app", &format!("{near}.{}", flip(far_half)))]).get("/api/hello?who=you").status, 401);
    assert_eq!(with(&page.host, &[("bos_app", &format!("{near}."))]).get("/api/hello?who=you").status, 401);
    assert_eq!(with(&page.host, &[("bos_tun", &w.0), ("bos_sid", &w.1)]).get("/api/hello?who=you").status, 401);
    assert_eq!(with(&p.host(), &[("bos_app", &mine), ("bos_tun", &mine)]).get("/v1/session").status, 401);
    // Another app's page asks this one's address with the cookies the browser adds by itself.
    assert_eq!(page.raw("POST", "/api/login", &[("Origin", &other.origin())], b"").status, 403);
    assert_eq!(page.raw("GET", "/api/me", &[("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Mode", "no-cors")], b"").status, 403);
    // Straight at the far computer, without the link, whatever is said of it.
    let far_addr = p.far_gw.as_ref().unwrap().addr();
    let direct = Page { addr: far_addr, host: page.host.clone(), jar: page.jar.clone() };
    assert_eq!(direct.get("/api/hello?who=you").status, 401);
    assert_eq!(direct.raw("GET", "/api/hello?who=you", &[("x-bos-peer-tunnel", "guess")], b"").status, 401);

    // Over with the far session, the far switch, and the pairing.
    let open = || {
        let w = walk_in(&p);
        let page = enter(addr, &far_url(&p, &w, "os_app_page", "ordinary"));
        assert_eq!(page.get("/api/hello?who=you").status, 200);
        (w, page)
    };
    assert_eq!(far_post(&p, &w, "/v1/logout", json!({}))["ok"], true);
    assert_eq!((page.get("/api/hello?who=you").status, page.get("/assets/app.js").status), (401, 401));
    let (_, second) = open();
    let switch = |on: bool| call(&far, "os_peer_set", json!({"id": p.id, "grants": {"desktop": {"on": on, "write": false}}})).unwrap();
    switch(false);
    assert_eq!(second.get("/api/hello?who=you").status, 403);
    switch(true);
    let (_, third) = open();
    call(&p.near, "os_peer_remove", json!({"id": p.id})).unwrap();
    assert_eq!(third.get("/api/hello?who=you").status, 401);
    far.core.sups.stop_all();
}

fn enter_as(addr: SocketAddr, url: &str) -> Page {
    let (host, path) = url.strip_prefix("http://").unwrap().split_once('/').unwrap();
    let mut page = Page::new(addr, host);
    let a = page.raw("GET", &format!("/{path}"), &[], b"");
    page.keep(&a);
    page
}

/// REVIEW-REMOTE-1: a computer opened at its own address leaves `bos-in` in an app's address (who may frame the page). Whoever reads that
/// address (a log, a copied link) gets nothing of the app's program with it.
#[test]
fn what_stays_in_an_apps_address_does_not_open_its_program() {
    let p = paired(json!({}));
    let far = p.far.clone().unwrap();
    run_app(&far, "ordinary");
    let addr = p.far_gw.as_ref().unwrap().addr();
    let host = format!("localhost:{}", addr.port());
    // This way round the near computer knows the far one's address, and opens it there.
    p.near.core.vault.create("correct horse battery").unwrap();
    let start = call(&far, "os_peer_pair_start", json!({"url": format!("http://{addr}")})).unwrap();
    let id = call(&p.near, "os_peer_add", json!({"link": start["link"]})).unwrap()["id"].as_str().unwrap().to_string();
    assert!(until(Duration::from_secs(10), || p.near.core.peer_links.is_online(&id)), "the link comes up");
    let open = call(&p.near, "os_peer_open", json!({"id": id})).unwrap();
    let url = open["url"].as_str().unwrap();
    let (_, head, _) = http(addr, &host, "GET", &url[url.find("/?ticket=").unwrap_or_else(|| panic!("{open}"))..], &[], b"");
    let c = ("Cookie", format!("bos_sid={}", set_cookie(&head, "bos_sid").unwrap()));
    let (_, _, b) = http(addr, &host, "GET", "/v1/session", std::slice::from_ref(&c), b"");
    let csrf = serde_json::from_slice::<Value>(&b).unwrap()["value"]["csrf"].as_str().unwrap().to_string();
    let h = [c, ("Origin", format!("http://{host}")), ("X-BOS-CSRF", csrf), ("Content-Type", "application/json".into())];
    let (_, _, b) = http(addr, &host, "POST", "/v1/call", &h, json!({"cmd": "os_app_page", "args": {"id": "ordinary"}}).to_string().as_bytes());
    let v: Value = serde_json::from_slice(&b).unwrap();
    let url = v["value"]["url"].as_str().unwrap_or_else(|| panic!("{v}"));
    let page = enter_as(addr, url);
    assert_eq!(page.get("/api/hello?who=you").status, 200, "whoever opened it is in");
    let left = url.split("bos-in=").nth(1).unwrap().split('&').next().unwrap();
    let thief = Page { addr, host: page.host.clone(), jar: vec![("bos_app".into(), format!(".{left}"))] };
    assert_eq!(thief.get("/api/hello?who=you").status, 401);
    far.core.sups.stop_all();
}

/// A near computer from before this: the far apps are pages below a path, as they were.
#[test]
fn an_older_near_computer_gets_the_path() {
    let p = paired_by_path(json!({}), false, true);
    let far = p.far.clone().unwrap();
    install_app(&far.core.paths, "cal");
    let w = walk_in(&p);
    let page = app_path(&p, &w, "cal");
    assert!(page.starts_with("/apps/~") && page.ends_with("/owner/cal/ui/index.html"), "{page}");
    assert_eq!(bare(&p, "GET", &page).0, 200);
}
