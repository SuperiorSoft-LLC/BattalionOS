// SPDX-License-Identifier: MPL-2.0
//! FAR-LOCK-1: this computer's own screen locked (the desktop's `os_lock`, not a browser session's): nothing passes to or from a
//! paired computer's desktop or its apps through the link, whoever opened it here (docs/pairing.md section 12). The same person's
//! unlock lets it go on; another person's sign-in ends it. A binary of its own: the screen's lock is one flag per process.

mod linked;

use linked::*;
use std::sync::{Mutex, MutexGuard};

/// One test at a time, each starting unlocked.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let g = ONE.lock().unwrap_or_else(|p| p.into_inner());
    access::set_shell_locked(false);
    g
}

/// The sign-in window of this computer's screen: `user` signs in.
fn sign_in_at_the_screen(p: &Pair, user: &str, password: &str) {
    let ctx = ShellCtx { principal: Principal::owner(), label: access::LOGIN.into(), transport: Transport::Local };
    p.near.call(&ctx, "os_login_submit", json!({"user": user, "password": password})).map_err(|e| e.message).unwrap();
}

/// A browser signed in on this computer opens the far desktop: (tunnel cookie, far session cookie).
fn from_a_browser(p: &Pair) -> (String, String) {
    let addr = p.near_gw.addr();
    let host = format!("localhost:{}", addr.port());
    let post = |path: &str, extra: &[(&str, String)], body: Value| {
        let mut h = vec![("Origin", format!("http://{host}")), ("Content-Type", "application/json".to_string())];
        h.extend_from_slice(extra);
        let (st, head, b) = http(addr, &host, "POST", path, &h, body.to_string().as_bytes());
        assert_eq!(st, 200, "{path}: {head}");
        (head, serde_json::from_slice::<Value>(&b).unwrap())
    };
    let (head, v) = post("/v1/login", &[], json!({"user": "owner", "password": "owner-secret-1"}));
    let me = [("Cookie", format!("bos_sid={}", set_cookie(&head, "bos_sid").unwrap())), ("X-BOS-CSRF", v["value"]["csrf"].as_str().unwrap().to_string())];
    let (_, open) = post("/v1/call", &me, json!({"cmd": "os_peer_open", "args": {"id": p.id}}));
    walk_in_from(p, open["value"].clone())
}

#[test]
fn a_locked_screen_holds_every_far_desktop_and_the_same_persons_unlock_lets_it_go_on() {
    let _one = one_at_a_time();
    let p = paired_by_path(json!({"tunnelIdleMs": 1000}), true, true);
    install_app(&p.far.as_ref().unwrap().core.paths, "cal");
    let addr = p.near_gw.addr();
    // One opened in this computer's own window, one in a browser of this computer.
    let (own, web) = (walk_in(&p), from_a_browser(&p));
    let app = app_path(&p, &own, "cal");
    assert_eq!(bare(&p, "GET", &app).0, 200);
    let mut socks = [ws(&p, &own.0, &own.1), ws(&p, &web.0, &web.1)];
    for w in &mut socks {
        assert_eq!(ws_call(w, 1, "os_peer_list")["ok"], true);
    }

    p.near.lock_session().unwrap();
    // One of them has a call waiting, the other nothing at all: neither ends, for longer than an idle stream lives.
    ask(&mut socks[0], 2);
    for w in &mut socks {
        quiet(w, 1800);
    }
    for (tun, sid) in [&own, &web] {
        let (st, _, body) = http(addr, &p.host(), "GET", "/", &[cookies(tun, sid)], b"");
        let body = String::from_utf8_lossy(&body);
        assert!(st != 200 && body.contains("locked") && !body.contains("far desktop"), "a page while locked: {st} {body}");
    }
    let (st, _, body) = bare(&p, "GET", &app);
    assert!(st != 200 && body.contains("locked"), "an app's page while locked: {st} {body}");

    // Asking while locked cost nobody their sign-in: all of it goes on.
    sign_in_at_the_screen(&p, "owner", "owner-secret-1");
    for w in &mut socks {
        assert_eq!(ws_call(w, 3, "os_peer_list")["ok"], true, "it goes on after the unlock");
    }
    for (tun, sid) in [&own, &web] {
        assert_eq!(http(addr, &p.host(), "GET", "/", &[cookies(tun, sid)], b"").0, 200, "and takes new requests");
    }
    assert_eq!(bare(&p, "GET", &app).0, 200);
}

#[test]
fn another_persons_sign_in_at_the_screen_ends_the_far_desktop_and_nothing_held_comes_out() {
    let _one = one_at_a_time();
    let p = paired_with(json!({}), true);
    let paths = &p.near.core.paths;
    battalion_host::usermgmt::add(paths, "sam", "Sam", "user", 1).unwrap();
    auth::enroll(paths, &Providers::shipped(), &UserId::new("sam").unwrap(), PASSWORD, &Credential::secret("sam-secret-12")).unwrap();
    let (tun, sid) = walk_in(&p);
    let mut w = ws(&p, &tun, &sid);
    assert_eq!(ws_call(&mut w, 1, "os_peer_list")["ok"], true);
    // Asked before the lock: its answer may be on its way when the screen locks.
    ask(&mut w, 2);
    p.near.lock_session().unwrap();
    sign_in_at_the_screen(&p, "sam", "sam-secret-12");
    let t = Instant::now();
    w.get_ref().set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    loop {
        match w.read() {
            Ok(tungstenite::Message::Close(_)) | Err(_) => break,
            // What had arrived here before the lock.
            Ok(_) => {}
        }
    }
    assert!(t.elapsed() < Duration::from_secs(2), "the owner's desktop ends when Sam signs in, not after {:?}", t.elapsed());
    let (st, _, body) = http(p.near_gw.addr(), &p.host(), "GET", "/", &[cookies(&tun, &sid)], b"");
    assert_eq!(st, 401, "{}", String::from_utf8_lossy(&body));
}
