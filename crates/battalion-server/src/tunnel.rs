// SPDX-License-Identifier: MPL-2.0
//! SWITCH-2: the gateway's two halves of the desktop tunnel ([`battalion_host::peertunnel`], docs/pairing.md section 12).
//!
//! **Near side** ([`route`]): a request on a tunnel host `peer-<id>.<host>` is answered before every other route. Its `Origin`,
//! when sent, must be that host (a page of any other origin is refused). `GET /_bos/peer/enter?t=<enter>&ticket=<ticket>` trades
//! the one-time enter token `os_peer_open` minted for the tunnel cookie (`HttpOnly; Secure; SameSite=None; Partitioned`: the
//! desktop is framed by this computer's shell, another site) and sends the browser on to `/?ticket=<ticket>`, which the far
//! gateway trades for its own session (SWITCH-1). Every other request needs that cookie, still for a pairing of its person, with
//! their browser session open and unlocked; it then travels over the link to the far gateway (the cookie taken out), and the
//! answer comes back as the far gateway wrote it.
//!
//! **App pages** (TUNNEL-APPS-1). An app's page is sandboxed here, so its scripts and styles are asked for with no cookie and with
//! `Origin: null`. Its address carries a token instead ([`crate::apps::LinkPath`]), made by the far gateway from a key this side sends
//! along with each request that has the cookie ([`peertunnel::app_key`]). A request on such an address stands on the token alone, is
//! `GET` or `HEAD`, reaches that one app's files, and goes on with no cookie and no `Referer`. The token is good as long as the cookie.
//!
//! **An app's own engine** (SESSION-END-2): the address followed by `_bos/proc/<token>` means the app's process part, which the far
//! gateway's proxy ([`crate::procproxy`]) checks and reaches. Such a call may have any method, a body and an upgrade, keeps its
//! `Authorization`, and has the far gateway's time limits. This side checks the same as for a page's file.
//!
//! **An app's own address** (REMOTE-APPS-1): a host `peer-<id>--<app>--<uid>.<host>` is that far app's, and everything asked of it is
//! carried ([`crate::apphost`], which answers it there). It stands on the near half of the one-time ticket in the address, then of the
//! cookie the far side traded it for; the cookie goes along, for its far half. The desktop's own cookie is never sent to it.
//!
//! **Far side** ([`tunneled`]): a request this gateway's own tunnel handed it carries the gateway's key in
//! [`battalion_host::peertunnel::GATEWAY_HEADER`]. Its `Host` is the near side's tunnel host, which this gateway does not list:
//! such a request is let through the `Host` check, and its `Origin` (still required to equal its `Host`) counts as allowed. Its app
//! pages are served in `sandbox` mode (under `/apps/...` on the same host, so they travel the tunnel too).

use crate::gateway::{host_allowed, Shared};
use crate::http::{self, Body, Reply, Request};
use battalion_host::peertunnel::{self, Carry, Entry, Head, APP_HOSTS_HEADER, APP_KEY_HEADER, COOKIE, ENTER_PATH, GATEWAY_HEADER};
use battalion_host::shell::access::shell_locked;
use std::net::TcpStream;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Whether `req` came through this gateway's own tunnel (it carries this gateway's key).
pub(crate) fn tunneled(req: &Request, shared: &Shared) -> bool {
    req.header(GATEWAY_HEADER).is_some_and(|k| crate::sessions::same(k.as_bytes(), shared.tunnel_key.as_bytes()))
}

/// A new key for this gateway's own tunnel (128 bits, URL-safe).
pub(crate) fn new_key() -> std::io::Result<String> {
    use base64::Engine;
    let mut raw = [0u8; 16]; // not-a-limit: a key's randomness (128 bits)
    getrandom::getrandom(&mut raw).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw))
}

/// SWITCH-2: where this gateway serves a computer opened through the link for a page that reached it at `site`: the tunnel host
/// hangs under the same name as app hosts, so it needs `subdomain` app origins (`*.localhost` on this PC, a wildcard DNS name on a
/// server). The words for why not, else.
pub(crate) fn site(shared: &Shared, site: &crate::apps::Site) -> Result<peertunnel::Site, String> {
    if site.tunnel {
        return Err("a computer opened through the link cannot open another one from inside it [permission]".into());
    }
    let (name, port) = crate::apps::split_host(&site.host);
    if crate::apps::mode(&shared.settings, &name).ok() != Some(crate::apps::Mode::Subdomain) {
        // `web.appOrigins` is `sandbox`; `subdomain` gives each app and computer a name (docs/web-version.md).
        return Err("another computer can be opened here only under a name of its own, and this server gives out none. Whoever runs the server can turn that on: it needs a wildcard DNS name [not_available]".into());
    }
    let base = crate::apps::app_base(&name).ok_or_else(|| format!("this desktop was opened at the address {name}: open it at its name (localhost on this PC) to open a computer through the link [not_available]"))?;
    Ok(peertunnel::Site { scheme: if site.https { "https" } else { "http" }.into(), base, port: port.to_string() })
}

/// What the near side did with a request on a tunnel host.
pub(crate) enum Outcome {
    Reply(Reply),
    /// Carried to the far computer and back; the connection is done.
    Relayed,
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A short page for the frame (the browser shows it in place of the desktop). Text only, nothing to press: any page may frame it.
fn page(code: &str, text: &str) -> Reply {
    let body = format!("<!doctype html><meta charset=\"utf-8\"><title>BattalionOS</title><body style=\"font-family:system-ui,sans-serif;padding:2rem;color:#ccc;background:#111\"><p>{}</p></body>", esc(text));
    Reply { status: http::status_of(code), content_type: "text/html; charset=utf-8", body: Body::Bytes(body.into_bytes()), headers: Vec::new() }
}

/// The value of cookie `name` in the request, if sent.
fn cookie<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.header("cookie")?.split(';').filter_map(|kv| kv.trim().split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v.trim())
}

/// The request's headers as the far gateway gets them: this side's tunnel cookie taken out of `Cookie`, and no app key but ours.
fn far_headers(req: &Request) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(req.headers.len());
    for (n, v) in &req.headers {
        if n == APP_KEY_HEADER || n == APP_HOSTS_HEADER {
            continue;
        }
        if n == "cookie" {
            let kept: Vec<&str> = v.split(';').map(str::trim).filter(|kv| !kv.is_empty() && kv.split_once('=').is_none_or(|(k, _)| k != COOKIE)).collect();
            if !kept.is_empty() {
                out.push((n.clone(), kept.join("; ")));
            }
            continue;
        }
        out.push((n.clone(), v.clone()));
    }
    out
}

/// FAR-LOCK-1: did whoever opened a computer in this computer's own window (no browser session) leave: another person is signed in on
/// its screen now.
fn left_the_screen(shared: &Shared, e: &Entry) -> bool {
    e.session.is_none() && shared.shell.signed_in_uid() != e.uid
}

/// Is tunnel sign-in `e` still good: its person still here and allowed to pair, the pairing still theirs, their browser session
/// (if any) open and unlocked, and this computer's own screen not locked (whoever asks: its lock is for everyone, as for the shell's
/// commands; a server has no screen).
fn still_good(shared: &Shared, e: &Entry) -> Result<(), (&'static str, String)> {
    let again = "Open the computer again from Start > Computers.";
    let locked = || Err(("locked", "This computer is locked. Unlock it, then open the other computer again.".to_string()));
    if left_the_screen(shared, e) {
        return Err(("sign_in", format!("You are signed out of this computer. {again}")));
    }
    if shell_locked() {
        return locked();
    }
    if let Some(h) = &e.session {
        match shared.sessions.peek_hash(h, shared.sessions.now()) {
            Some(row) if row.uid == e.uid && !row.locked && crate::signin::invited(shared, &row) => {}
            Some(row) if row.uid == e.uid => return locked(),
            _ => return Err(("sign_in", format!("You are signed out of this computer. {again}"))),
        }
    }
    let sys = shared.shell.core.paths.system();
    let holds = (|| {
        let users = battalion_host::userreg::load_users(&sys).ok()?;
        let roles = battalion_host::userreg::load_roles(&sys).ok()?;
        let uid = battalion_host::UserId::new(&e.uid).ok()?;
        let p = battalion_host::Principal::of(&users, &roles, &uid, "peer").ok()?;
        Some(p.holds(battalion_host::peers::RIGHT))
    })()
    .unwrap_or(false);
    if !holds || !shared.shell.core.peers.list(&e.uid).iter().any(|p| p.id == e.peer) {
        return Err(("denied", format!("This computer is no longer paired for you. {again}")));
    }
    Ok(())
}

/// REMOTE-APPS-1: whose sign-in a request at app address `label` (`<app>--<uid>`) of pairing `id` stands on: the one its ticket was made
/// from, the near half in its program's address, or its cookie. Where the app's id ends and the person's begins is tried: only the right one gives the token.
fn at_app(links: &battalion_host::peerlink::Links, req: &Request, id: &str, label: &str) -> Option<Entry> {
    use crate::apphost;
    let pairs = || label.match_indices(crate::apps::SEP).map(|(i, _)| (&label[..i], &label[i + crate::apps::SEP.len()..]));
    let ticket = req.query(apphost::ENTER_FIELD).and_then(|t| t.split_once('.')).and_then(|(near, t)| pairs().find_map(|(app, uid)| links.tunnel_tokens.app(id, near, uid, &apphost::enter_scope(app, t))));
    // The address the OS gave the app for its program (`procproxy::status`).
    let program = || req.path.strip_prefix(crate::procproxy::SEGMENT).and_then(|r| crate::procproxy::halves(r.split('/').next()?)).map(|(_, near)| near);
    ticket.or_else(|| program().and_then(|near| pairs().find_map(|(app, uid)| links.tunnel_tokens.app(id, near, uid, app)))).or_else(|| {
        apphost::halves(req).find_map(|(near, _)| pairs().find_map(|(app, uid)| links.tunnel_tokens.app(id, near, uid, app)))
    })
}

/// A request on a tunnel host, or None when its `Host` is not one (module text).
pub(crate) fn route(stream: &mut TcpStream, req: &Request, shared: &Shared) -> Option<Outcome> {
    // A request this gateway's own tunnel handed it names the NEAR side's tunnel host: it is this computer's desktop, served below.
    if tunneled(req, shared) {
        return None;
    }
    let host = req.header("host")?;
    let (name, port) = crate::apps::split_host(host);
    let (label, base) = name.split_once('.')?;
    if !label.starts_with(peertunnel::LABEL_PREFIX) {
        return None;
    }
    // REMOTE-APPS-1: an app's own address; else the desktop's, where an app's page may have a path.
    let app_host = peertunnel::label_app(label);
    let app_page = crate::apps::link_path(&req.path).filter(|_| app_host.is_none());
    // SESSION-END-2: an app's page calls its own process part. It may read a refusal too (its origin is `null`).
    let call = app_page.as_ref().is_some_and(|a| a.is_call());
    let reply = |r: Reply| Some(Outcome::Reply(if call { r.with_header("Access-Control-Allow-Origin", "*".into()) } else { r }));
    // REMOTE-APPS-1: words where an app's page would be, JSON for what it asks.
    let asks = call || (app_host.is_some() && req.header("sec-fetch-mode") != Some("navigate"));
    let say = |code: &str, text: &str| reply(if asks { Reply::error(code, text) } else { page(code, text) });
    let Some(id) = app_host.map(|(id, _)| id).or_else(|| peertunnel::label_peer(label)) else { return reply(page("not_found", "No paired computer is served here.")) };
    if !host_allowed(&format!("{base}{port}"), &shared.settings) {
        return reply(Reply::error("host", format!("this server does not answer to '{host}'")));
    }
    // Only the tunnel's own pages: a page of any other origin may not reach the other computer through here. (An app's page has none.)
    if let Some(o) = req.header("origin") {
        let same = (app_page.is_some() && o == "null") || o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")).is_some_and(|o| o.eq_ignore_ascii_case(host));
        if !same {
            return reply(Reply::error("origin", "a page of another origin may not reach a paired computer through this one"));
        }
    }
    if app_host.is_some() && !crate::apphost::own_page(req, host) {
        return reply(Reply::error("origin", "a page of another origin may not call this host"));
    }
    let links = &shared.shell.core.peer_links;
    let s = links.settings();
    if app_host.is_none() && req.path == ENTER_PATH {
        let now = crate::signin::now_ms();
        let Some(e) = req.query("t").and_then(|t| links.tunnel_tokens.spend_enter(t, now)).filter(|e| e.peer == id) else {
            return reply(page("sign_in", "This link was already used or has expired. Open the computer again from Start > Computers."));
        };
        if let Err((code, text)) = still_good(shared, &e) {
            return say(code, &text);
        }
        let ticket = req.query("ticket").filter(|t| !t.is_empty() && t.bytes().all(|c| c.is_ascii_alphanumeric())).unwrap_or("");
        let c = links.tunnel_tokens.mint_cookie(e, s);
        battalion_host::oslog::line(format!("peers: the desktop of paired computer {id} is opened through the link"));
        let set = format!("{COOKIE}={c}; HttpOnly; Secure; SameSite=None; Partitioned; Path=/");
        return reply(Reply::redirect(&format!("/?ticket={ticket}")).with_header("Set-Cookie", set));
    }
    let found = match &app_page {
        _ if app_host.is_some() => at_app(links, req, id, app_host.map(|(_, l)| l).unwrap_or_default()).map(|e| (None, e)),
        Some(a) => links.tunnel_tokens.app(id, a.near, a.uid, a.app).map(|e| (None, e)),
        None => cookie(req, COOKIE).and_then(|t| links.tunnel_tokens.cookie(t).map(|e| (Some(t), e))).filter(|(_, e)| e.peer == id),
    };
    let Some((token, e)) = found else {
        return say("sign_in", "Open the computer from Start > Computers.");
    };
    if app_page.is_some() && !call && req.method != "GET" && req.method != "HEAD" {
        return reply(Reply::error("method_not_allowed", "app pages are files (GET)"));
    }
    // A sign-out here cuts what its session has open through the link, sockets included ([`crate::gateway::Conns`]).
    let Ok(open) = shared.conns.relay(e.session.as_deref(), &e.uid, stream) else { return Some(Outcome::Relayed) };
    if let Err((code, text)) = still_good(shared, &e) {
        // FAR-LOCK-1: a lock ends nothing: the sign-in is good again after the unlock.
        if let Some(t) = token.filter(|_| code != "locked") {
            links.tunnel_tokens.drop_cookie(t);
        }
        return say(code, &text);
    }
    // SESSION-END-2: one person's share of this server, with their apps' calls ([`crate::procproxy::per_person`]).
    let Some(_held) = shared.proc_open.take(&e.uid, crate::procproxy::per_person(&shared.settings)) else {
        return say("busy", "You have as many connections to apps and other computers open as one person may. Close a window and try again.");
    };
    let mut headers = far_headers(req);
    match token {
        Some(t) => {
            headers.push((APP_KEY_HEADER.into(), peertunnel::app_key(t)));
            if shared.settings.link_app_hosts {
                headers.push((APP_HOSTS_HEADER.into(), "1".into()));
            }
        }
        // REMOTE-APPS-1: all of it is the app's. Its far half of the cookie is checked there, and the OS's cookies go no further.
        None if app_host.is_some() => {}
        // A call keeps what the app's page says to its own process part; the browser's own (a cookie, the address) stays here.
        None => headers.retain(|(n, _)| !matches!(n.as_str(), "cookie" | "referer") && (call || n != "authorization")),
    }
    let upgrade = (app_page.is_none() || call || app_host.is_some()) && req.header("upgrade").is_some() && req.header("connection").is_some_and(|c| c.to_ascii_lowercase().contains("upgrade"));
    let limit = if upgrade {
        None
    } else {
        if req.header("transfer-encoding").is_some() {
            return reply(Reply::error("length_required", "send the body with a Content-Length, not chunked"));
        }
        let len = match req.header("content-length").map(str::parse::<u64>) {
            None => 0,
            Some(Ok(n)) => n,
            Some(Err(_)) => return reply(Reply::error("bad_request", "the Content-Length is not a number")),
        };
        if len > s.tunnel_max_body_bytes {
            return reply(Reply::error("too_large", format!("the body is larger than peers.tunnelMaxBodyBytes ({})", s.tunnel_max_body_bytes)));
        }
        Some(len)
    };
    let target = if req.query.is_empty() { req.path.clone() } else { format!("{}?{}", req.path, req.query) };
    let head = Head { method: req.method.clone(), target, headers, upgrade };
    let Ok(client) = stream.try_clone() else { return Some(Outcome::Relayed) };
    // FAR-LOCK-1: looked at for each piece that passes: the lock of the session that opened it, and the one of this computer's screen.
    let (lock, close, shell) = (open.held.clone(), open.close.clone(), shared.shell.clone());
    let own = e.session.is_none().then(|| e.uid.clone());
    let held = Arc::new(move || shell_locked() || lock.load(Ordering::SeqCst));
    let closed = Arc::new(move || close.load(Ordering::SeqCst) || own.as_ref().is_some_and(|uid| shell.signed_in_uid() != *uid));
    match links.tunnel(id, &head, Carry { client, first: req.rest.clone(), limit, held, closed }) {
        Ok(()) => Some(Outcome::Relayed),
        Err(e) => {
            let name = shared.shell.core.peers.get(id).map(|p| p.name).unwrap_or_else(|| "The other computer".into());
            let text = match e.code.as_str() {
                "unreachable" | "timeout" | "no_answer" | "io" => format!("{name} did not answer. Check that it is on and try again."),
                "permission" => format!("{name} does not let this computer open its desktop. On {name}, turn on \"Can open this desktop\" in Settings > Paired computers."),
                "busy" => format!("{name} is busy: too many requests at once through the link. Try again."),
                _ => format!("{name} could not be opened: {}", e.message),
            };
            // A refusal of the far side's grant is the request's fault there (403), not the state of things.
            say(if e.code == "permission" { "denied" } else { &e.code }, &text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(headers: Vec<(&str, &str)>) -> Request {
        Request { method: "GET".into(), path: "/".into(), query: String::new(), headers: headers.into_iter().map(|(n, v)| (n.into(), v.into())).collect(), rest: Vec::new() }
    }

    #[test]
    fn the_tunnel_cookie_never_reaches_the_far_computer() {
        let r = req(vec![("x-bos-tunnel-app", "forged"), ("host", "peer-x.localhost"), ("cookie", "bos_sid=far1; bos_tun=near2; theme=dark")]);
        assert_eq!(cookie(&r, "bos_tun"), Some("near2"));
        let h = far_headers(&r);
        assert!(!h.iter().any(|(n, _)| n == APP_KEY_HEADER), "only this side names its key");
        assert_eq!(h[1], ("cookie".to_string(), "bos_sid=far1; theme=dark".to_string()));
        let only = req(vec![("cookie", "bos_tun=near2")]);
        assert!(far_headers(&only).is_empty());
    }
}
