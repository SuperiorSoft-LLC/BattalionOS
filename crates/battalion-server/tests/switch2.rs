// SPDX-License-Identifier: MPL-2.0
//! SWITCH-2: open a paired computer that has no address the other one reaches, through the pairing link (docs/pairing.md
//! section 12). Two homes in one process, each behind a real gateway on port 0: the **far** home (login on, a password, a web root
//! with a page and an asset) DIALS the **near** one, so the near side never learns an address for it (the NAT case). The near
//! side's `os_peer_open` answers an address on its own gateway's tunnel host `peer-<id>.localhost`; every request a browser makes
//! there travels over the link to the far gateway: the page, an asset, the sign-in ticket trade, a `/v1/call`, a `/v1/ws` round
//! trip. Also: the near sign-in (one-time enter token, cookie), another origin refused, the `desktop` grant, the limits (body,
//! streams, idle) and a link that goes down.

mod linked;

use linked::*;

#[test]
fn the_listener_opens_the_dialers_desktop_through_the_link() {
    let p = paired(json!({}));
    let addr = p.near_gw.addr();
    // The near side lists the far computer as opened through the link (not directly).
    let list = call(&p.near, "os_peer_list", json!({})).unwrap();
    assert_eq!((list["peers"][0]["direct"].as_bool(), list["peers"][0]["tunnel"].as_bool()), (Some(false), Some(true)), "{list}");
    let far_list = call(p.far.as_ref().unwrap(), "os_peer_list", json!({})).unwrap();
    assert_eq!((far_list["peers"][0]["direct"].as_bool(), far_list["peers"][0]["tunnel"].as_bool()), (Some(true), Some(false)), "{far_list}");

    let (tun, sid) = walk_in(&p);
    let c = cookies(&tun, &sid);
    // The page and an asset larger than the flow-control window (it waits for acks along the way).
    let (st, _, body) = http(addr, &p.host(), "GET", "/", std::slice::from_ref(&c), b"");
    assert_eq!((st, String::from_utf8_lossy(&body).as_ref()), (200, PAGE));
    let (st, _, body) = http(addr, &p.host(), "GET", "/app.js", std::slice::from_ref(&c), b"");
    assert_eq!((st, body.len()), (200, 50_000));
    // The far session is the person who paired there, signed in by the ticket.
    let (st, _, body) = http(addr, &p.host(), "GET", "/v1/session", std::slice::from_ref(&c), b"");
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((st, v["value"]["user"].as_str(), v["value"]["method"].as_str()), (200, Some("owner"), Some("peer")), "{v}");
    let csrf = v["value"]["csrf"].as_str().unwrap().to_string();
    // A /v1/call on the far computer (its Origin is the tunnel host; the far gateway takes it from its own tunnel).
    let call_body = json!({"cmd": "os_peer_list", "args": {}}).to_string();
    let hs = [c.clone(), ("Origin", p.origin()), ("x-bos-csrf", csrf.clone()), ("Content-Type", "application/json".into())];
    let (st, _, body) = http(addr, &p.host(), "POST", "/v1/call", &hs, call_body.as_bytes());
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["value"]["peers"][0]["id"], p.id, "the far computer answered: {v}");
    assert_eq!(v["value"]["peers"][0]["side"], "dialer", "{v}");
    // A WebSocket round trip.
    let mut w = ws(&p, &tun, &sid);
    let a = ws_call(&mut w, 1, "os_peer_list");
    assert_eq!((a["ok"].as_bool(), a["value"]["peers"][0]["side"].as_str()), (Some(true), Some("dialer")), "{a}");
    let a = ws_call(&mut w, 2, "os_peer_list");
    assert_eq!(a["ok"], true);
    drop(w);

    // Without the tunnel cookie, or from a page of another origin: refused here, never sent on.
    let (st, _, _) = http(addr, &p.host(), "GET", "/", &[("Cookie", format!("bos_sid={sid}"))], b"");
    assert_eq!(st, 401);
    let (st, _, _) = http(addr, &p.host(), "POST", "/v1/call", &[c.clone(), ("Origin", "http://evil.localhost".into()), ("x-bos-csrf", csrf)], call_body.as_bytes());
    assert_eq!(st, 403);
    // The far gateway's own tunnel marker cannot be guessed from outside: a request naming the tunnel host straight at the far
    // gateway is not its desktop (it has no tunnel sign-in there).
    let far_addr = p.far_gw.as_ref().unwrap().addr();
    let (st, _, body) = http(far_addr, &p.host(), "GET", "/", &[("x-bos-peer-tunnel", "guess".into()), ("Cookie", format!("bos_sid={sid}"))], b"");
    assert!(st != 200 && !String::from_utf8_lossy(&body).contains("far desktop"), "{st}");

    // The browser access path: the near gateway answers os_peer_open itself, on the host the page reached it by.
    let (st, _, body) = http(addr, &format!("localhost:{}", addr.port()), "POST", "/v1/call", &[("Content-Type", "application/json".into())], json!({"cmd": "os_peer_open", "args": {"id": p.id}}).to_string().as_bytes());
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(st, 200, "{v}");
    assert!(v["value"]["url"].as_str().unwrap().starts_with(&format!("{}/_bos/peer/enter?t=", p.origin())), "{v}");
    // A shell opened at the loopback address hangs the tunnel host under `localhost`, as its app hosts.
    let (_, _, body) = http(addr, &addr.to_string(), "POST", "/v1/call", &[("Content-Type", "application/json".into())], json!({"cmd": "os_peer_open", "args": {"id": p.id}}).to_string().as_bytes());
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert!(v["value"]["url"].as_str().unwrap().starts_with(&p.origin()), "{v}");
    let _ = &p.dirs;
}

/// A browser signed in on the near side opens the far desktop; signing out there ends the far desktop's socket at once. The far
/// desktop another session opened stays.
#[test]
fn a_sign_out_here_closes_the_other_computers_desktop_it_opened() {
    let p = paired_with(json!({}), true);
    let addr = p.near_gw.addr();
    let host = format!("localhost:{}", addr.port());
    let own = ("Origin", format!("http://{host}"));
    let post = |path: &str, headers: &[(&str, String)], body: Value| {
        let mut h = vec![own.clone(), ("Content-Type", "application/json".into())];
        h.extend_from_slice(headers);
        let (st, head, body) = http(addr, &host, "POST", path, &h, body.to_string().as_bytes());
        assert_eq!(st, 200, "{path}: {head} {}", String::from_utf8_lossy(&body));
        (head, serde_json::from_slice::<Value>(&body).unwrap())
    };
    let desktop = || {
        let (head, v) = post("/v1/login", &[], json!({"user": "owner", "password": "owner-secret-1"}));
        let me = [("Cookie", format!("bos_sid={}", set_cookie(&head, "bos_sid").unwrap())), ("X-BOS-CSRF", v["value"]["csrf"].as_str().unwrap().to_string())];
        let (_, open) = post("/v1/call", &me, json!({"cmd": "os_peer_open", "args": {"id": p.id}}));
        let (tun, sid) = walk_in_from(&p, open["value"].clone());
        let mut w = ws(&p, &tun, &sid);
        assert_eq!(ws_call(&mut w, 1, "os_peer_list")["ok"], true);
        (me, w)
    };
    let ((me, mut mine), (_, mut other)) = (desktop(), desktop());
    post("/v1/logout", &me, json!({}));
    mine.get_ref().set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let closed = loop {
        match mine.read() {
            Ok(tungstenite::Message::Close(_)) => break true,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) => break !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut),
            Err(_) => break true,
        }
    };
    assert!(closed, "the signed-out session's far desktop closes");
    assert_eq!(ws_call(&mut other, 2, "os_peer_list")["ok"], true, "another session's stays");
}

/// SEC-LAND-1: here the server dialed the desktop, which has an address for it. The server opens it only once its owner says so.
#[test]
fn the_server_cannot_open_the_desktop_that_opens_it() {
    let p = paired(json!({}));
    let far = p.far.clone().unwrap();
    assert!(call(&p.near, "os_peer_open", json!({"id": p.id})).is_ok());
    let e = call(&far, "os_peer_open", json!({"id": p.id})).unwrap_err();
    assert!(e.ends_with("[permission]") && e.contains("Can open this desktop"), "{e}");
    call(&p.near, "os_peer_set", json!({"id": p.id, "grants": {"desktop": {"on": true, "write": false}}})).unwrap();
    assert!(call(&far, "os_peer_open", json!({"id": p.id})).is_ok());
}

#[test]
fn the_far_grant_decides_and_a_link_that_goes_down_ends_cleanly() {
    let mut p = paired(json!({}));
    let addr = p.near_gw.addr();
    let (tun, sid) = walk_in(&p);
    let c = cookies(&tun, &sid);
    let far = p.far.clone().unwrap();
    // "Can open this desktop" off on the far side: no new ticket, and an open tunnel's next request is refused there.
    call(&far, "os_peer_set", json!({"id": p.id, "grants": {"desktop": {"on": false, "write": false}}})).unwrap();
    let e = call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap_err();
    assert!(e.ends_with("[permission]"), "{e}");
    let (st, _, body) = http(addr, &p.host(), "GET", "/", std::slice::from_ref(&c), b"");
    assert_eq!(st, 403, "{}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).contains("Can open this desktop"));
    // On again: that session is over for good (SESSION-END-2: also when nothing asked for it meanwhile); a new opening works.
    call(&far, "os_peer_set", json!({"id": p.id, "grants": {"desktop": {"on": true, "write": false}}})).unwrap();
    let (tun, sid) = walk_in(&p);
    let c = cookies(&tun, &sid);
    let (st, _, _) = http(addr, &p.host(), "GET", "/", std::slice::from_ref(&c), b"");
    assert_eq!(st, 200);

    // A socket open through the tunnel, then the far computer goes away: the socket ends, and the next request says so at once.
    let mut w = ws(&p, &tun, &sid);
    assert_eq!(ws_call(&mut w, 1, "os_peer_list")["ok"], true);
    drop(p.far_gw.take());
    drop(far);
    drop(p.far.take());
    assert!(until(Duration::from_secs(10), || !p.near.core.peer_links.is_online(&p.id)), "the link goes down");
    let ended = (|| loop {
        match w.read() {
            Ok(tungstenite::Message::Close(_)) | Err(_) => return true,
            Ok(_) => continue,
        }
    })();
    assert!(ended);
    let t = Instant::now();
    let (st, _, body) = http(addr, &p.host(), "GET", "/", std::slice::from_ref(&c), b"");
    assert!(String::from_utf8_lossy(&body).contains("did not answer"), "{st} {}", String::from_utf8_lossy(&body));
    assert!(t.elapsed() < Duration::from_secs(2), "no wait on a link that is down");
    let e = call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap_err();
    assert!(e.ends_with("[unreachable]"), "{e}");
}

#[test]
fn the_tunnel_limits_hold() {
    let p = paired(json!({"tunnelMaxStreams": 2, "tunnelIdleMs": 1500}));
    let addr = p.near_gw.addr();
    let (tun, sid) = walk_in(&p);
    let c = cookies(&tun, &sid);
    // A body over peers.tunnelMaxBodyBytes is refused here, before anything is sent.
    let big = vec![b'a'; MAX_BODY as usize + 1];
    let (st, _, body) = http(addr, &p.host(), "POST", "/v1/upload", &[c.clone(), ("Origin", p.origin())], &big);
    assert_eq!(st, 413, "{}", String::from_utf8_lossy(&body));
    // peers.tunnelMaxStreams: two sockets hold both streams; a third request is turned away.
    let mut w1 = ws(&p, &tun, &sid);
    let mut w2 = ws(&p, &tun, &sid);
    assert_eq!(ws_call(&mut w1, 1, "os_peer_list")["ok"], true);
    assert_eq!(ws_call(&mut w2, 1, "os_peer_list")["ok"], true);
    let (st, _, body) = http(addr, &p.host(), "GET", "/", std::slice::from_ref(&c), b"");
    assert_eq!(st, 503, "{}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).contains("too many requests"));
    // peers.tunnelIdleMs: a socket with nothing on it either way is closed (the far gateway's own ping is 30 s away).
    let t = Instant::now();
    let ended = (|| loop {
        match w1.read() {
            Ok(tungstenite::Message::Close(_)) | Err(_) => return true,
            Ok(_) => continue,
        }
    })();
    assert!(ended && t.elapsed() < Duration::from_secs(15), "closed after {:?}", t.elapsed());
    drop((w1, w2));
    // Both streams freed: requests go through again.
    assert!(until(Duration::from_secs(10), || http(addr, &p.host(), "GET", "/", std::slice::from_ref(&c), b"").0 == 200));
}

/// SESSION-END-2: the far desktops one person has open through links count toward their share of the near server, whatever a link
/// may carry.
#[test]
fn desktops_through_the_link_count_toward_one_persons_share() {
    let p = paired_on(json!({"tunnelMaxStreams": 16}), false, true, WebSettings { proc_max_per_person: 3, ..WebSettings::default() });
    let (tun, sid) = walk_in(&p);
    let mut open: Vec<_> = (0..3).map(|_| ws(&p, &tun, &sid)).collect();
    for w in &mut open {
        assert_eq!(ws_call(w, 1, "os_peer_list")["ok"], true);
    }
    let get = || http(p.near_gw.addr(), &p.host(), "GET", "/", &[cookies(&tun, &sid)], b"");
    let (st, _, body) = get();
    assert_eq!(st, 503);
    assert!(String::from_utf8_lossy(&body).contains("as many connections to apps and other computers open as one person may"), "{}", String::from_utf8_lossy(&body));
    open.pop();
    assert!(until(Duration::from_secs(10), || get().0 == 200), "a closed one gives its place back");
}

/// SESSION-END-2: the near session locked: the far desktop's open socket stays, and nothing passes either way until the unlock, for
/// longer than an idle stream lives.
#[test]
fn a_lock_here_holds_the_far_desktop_and_does_not_end_it() {
    let p = paired_with(json!({"tunnelIdleMs": 1000}), true);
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
    let (tun, sid) = walk_in_from(&p, open["value"].clone());
    let mut w = ws(&p, &tun, &sid);
    assert_eq!(ws_call(&mut w, 1, "os_peer_list")["ok"], true);

    post("/v1/lock", &me, json!({}));
    ask(&mut w, 2);
    quiet(&mut w, 2500);
    post("/v1/unlock", &me, json!({"password": "owner-secret-1"}));
    assert_eq!(ws_call(&mut w, 3, "os_peer_list")["ok"], true, "it goes on after the unlock");
}

// ---- TUNNEL-APPS-1: the far desktop's apps--------------------------------------------------------------------------------------

#[test]
fn an_apps_files_open_through_the_link_by_its_address_and_nothing_else_does() {
    let p = paired_by_path(json!({}), false, true);
    let far = p.far.clone().unwrap();
    install_app(&far.core.paths, "cal");
    install_app(&far.core.paths, "notes");
    let w = walk_in(&p);
    let page = app_path(&p, &w, "cal");
    let dir = page.strip_suffix("index.html").unwrap();
    assert!(dir.starts_with("/apps/~") && dir.ends_with("/owner/cal/ui/"), "{page}");
    assert!(!page.contains(&w.0) && !page.contains(&w.1), "no cookie is in it");

    // The page, and its script asked for as its sandbox does.
    let (st, head, body) = bare(&p, "GET", &page);
    assert_eq!(st, 200, "{head}");
    let csp = header(&head, "content-security-policy").unwrap();
    // It is told it has no browser storage before its own script runs; that is the only inline script its policy lets run.
    let (no_storage, own) = (body.find("data-bos=\"no-storage\"").unwrap(), body.find("./app.js").unwrap());
    assert!(no_storage < own && csp.contains("script-src 'self' 'sha256-") && !csp.contains("script-src 'self' 'unsafe"), "{csp}");
    assert!(csp.contains("sandbox allow-scripts allow-forms") && csp.contains(battalion_host::peers::app_origin()), "{csp}");
    assert_eq!(header(&head, "referrer-policy"), Some("no-referrer"));
    let (st, head, body) = bare(&p, "GET", &format!("{dir}app.js"));
    assert_eq!((st, body.as_str(), header(&head, "access-control-allow-origin")), (200, "// script of cal", Some("*")), "{head}");
    assert_eq!(bare(&p, "HEAD", &format!("{dir}app.js")).0, 200);

    // That app's files only, read only.
    assert_eq!(bare(&p, "GET", &format!("{dir}app.js").replace("/cal/", "/notes/")).0, 401, "another app");
    assert_eq!(bare(&p, "GET", &format!("{dir}app.js").replace("/owner/", "/ann/")).0, 401, "another person");
    assert_eq!(bare(&p, "POST", &format!("{dir}app.js")).0, 405);
    let token = page.split('/').nth(2).unwrap();
    for path in ["/", "/app.js", "/v1/session", "/login.html", "/apps/owner/cal/ui/app.js"] {
        for path in [path.to_string(), format!("{path}?t={token}"), format!("/apps/{token}{path}")] {
            let (st, _, body) = bare(&p, "GET", &path);
            assert!(st == 401 || st == 403, "{path}: {st} {body}");
        }
    }
    for path in ["../../../../../v1/session", "..%2f..%2f..%2fv1/session", "%2e%2e/%2e%2e/%2e%2e/index.html", "../../notes/ui/app.js", "../_bos/proc/x/"] {
        let (st, _, body) = bare(&p, "GET", &format!("{dir}{path}"));
        assert!((st == 403 || st == 404) && !body.contains("far desktop") && !body.contains("notes") && !body.contains("signedIn"), "{path}: {st} {body}");
    }
    // Not as a cookie, not from a page of another site, not straight at the far computer.
    let addr = p.near_gw.addr();
    assert_eq!(http(addr, &p.host(), "GET", "/", &[("Cookie", format!("bos_tun={token}"))], b"").0, 401);
    assert_eq!(http(addr, &p.host(), "GET", &page, &[("Origin", "https://evil.example".into())], b"").0, 403);
    let far_addr = p.far_gw.as_ref().unwrap().addr();
    assert_ne!(http(far_addr, &far_addr.to_string(), "GET", &page, &[], b"").0, 200);
    // Either half changed: refused.
    let (near, far_half) = token.split_once('.').unwrap();
    let flip = |s: &str| s.chars().rev().collect::<String>();
    assert_eq!(bare(&p, "GET", &page.replace(near, &format!("~{}", flip(&near[1..])))).0, 401);
    assert_eq!(bare(&p, "GET", &page.replace(far_half, &flip(far_half))).0, 404);
}

#[test]
fn an_apps_address_through_the_link_ends_with_either_session_the_switch_and_the_pairing() {
    let p = paired_by_path(json!({}), false, true);
    let far = p.far.clone().unwrap();
    install_app(&far.core.paths, "cal");
    let open = || {
        let w = walk_in(&p);
        let page = app_path(&p, &w, "cal");
        assert_eq!(bare(&p, "GET", &page).0, 200);
        (w, page)
    };
    let ((one, first), (_, second)) = (open(), open());
    assert_ne!(first, second);
    // Signed out inside the far desktop: that one's address is over, the other's is not.
    assert_eq!(far_post(&p, &one, "/v1/logout", json!({}))["ok"], true);
    assert_eq!((bare(&p, "GET", &first).0, bare(&p, "GET", &second).0), (404, 200));
    // "Can open this desktop" off there.
    let switch = |on: bool| call(&far, "os_peer_set", json!({"id": p.id, "grants": {"desktop": {"on": on, "write": false}}})).unwrap();
    switch(false);
    assert_eq!(bare(&p, "GET", &second).0, 403);
    switch(true);
    let (_, third) = open();
    call(&p.near, "os_peer_remove", json!({"id": p.id})).unwrap();
    assert_eq!(bare(&p, "GET", &third).0, 401);
}

/// A near browser signed out: the app addresses its session opened are over too.
#[test]
fn an_apps_address_ends_with_the_near_session() {
    let p = paired_by_path(json!({}), true, true);
    install_app(&p.far.as_ref().unwrap().core.paths, "cal");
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
    let w = walk_in_from(&p, open["value"].clone());
    let page = app_path(&p, &w, "cal");
    let (st, head, _) = bare(&p, "GET", &page);
    assert_eq!(st, 200);
    assert!(header(&head, "content-security-policy").unwrap().contains(&format!("http://{host}")), "{head}");
    // The far desktop itself: that near page frames it, and no other.
    let (st, head, body) = http(addr, &p.host(), "GET", "/", &[cookies(&w.0, &w.1)], b"");
    assert_eq!(header(&head, "content-security-policy"), Some(format!("frame-ancestors 'self' http://{host}").as_str()), "{st} {head}{}", String::from_utf8_lossy(&body));
    post("/v1/logout", &me, json!({}));
    assert_eq!(bare(&p, "GET", &page).0, 401);
}

/// A far computer with no sign-in (a desktop with login off and Browser access on): its desktop and apps open in the near window too.
#[test]
fn a_far_computer_with_login_off_opens_in_the_near_window_only() {
    let p = paired_by_path(json!({}), false, false);
    install_app(&p.far.as_ref().unwrap().core.paths, "cal");
    let w = walk_in(&p);
    let (st, head, _) = http(p.near_gw.addr(), &p.host(), "GET", "/", &[cookies(&w.0, &w.1)], b"");
    assert_eq!((st, header(&head, "content-security-policy")), (200, Some(format!("frame-ancestors 'self' {}", battalion_host::peers::app_origin()).as_str())));
    let page = app_path(&p, &w, "cal");
    assert_eq!(bare(&p, "GET", &page).0, 200);
    assert_eq!(bare(&p, "GET", &page.replace("/cal/", "/notes/")).0, 401);
}

/// A POST answered before its body was read still gets its answer through the link.
#[test]
fn a_refusal_through_the_link_is_read_whatever_the_body() {
    let p = paired(json!({"tunnelMaxBodyBytes": 4_000_000}));
    let (tun, sid) = walk_in(&p);
    let mut s = TcpStream::connect(p.near_gw.addr()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let body = vec![b'a'; 2_000_000];
    s.write_all(format!("POST /v1/call HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nCookie: {}\r\nContent-Length: {}\r\n\r\n", p.host(), p.origin(), cookies(&tun, &sid).1, body.len()).as_bytes()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    s.write_all(&body).unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    assert!(out.starts_with(b"HTTP/1.1 403 "), "{}", String::from_utf8_lossy(&out));
}

/// SEC-REVIEW-2: here the far computer is the one that dials. Its desktop was opened from the near one, which then unpaired: the far one
/// keeps its row ("Unpaired on the other side") but the sessions end, also when the link was down at the unpairing (its next dial is
/// refused).
#[test]
fn unpairing_on_the_near_side_ends_the_sessions_on_a_far_computer_that_dials() {
    for told_at_once in [true, false] {
        let p = paired(json!({}));
        let (_, sid) = walk_in(&p);
        let far = p.far.clone().unwrap();
        let far_addr = p.far_gw.as_ref().unwrap().addr();
        let signed_in = || {
            let (_, _, body) = http(far_addr, &far_addr.to_string(), "GET", "/v1/session", &[("Cookie", format!("bos_sid={sid}"))], b"");
            serde_json::from_slice::<Value>(&body).unwrap()["value"]["signedIn"] == true
        };
        assert!(signed_in());
        if told_at_once {
            call(&p.near, "os_peer_remove", json!({"id": p.id})).unwrap();
        } else {
            // The record goes without a word on the link; then the link breaks.
            let vault = p.near.core.vault.for_user(&UserId::owner());
            assert!(p.near.core.peers.remove(&vault, "owner", &p.id).unwrap().0);
            p.near.core.peer_links.close_accepted();
        }
        assert!(until(Duration::from_secs(10), || !signed_in()), "told at once: {told_at_once}");
        assert_eq!(call(&far, "os_peer_list", json!({})).unwrap()["peers"][0]["status"], "unpaired");
    }
}
