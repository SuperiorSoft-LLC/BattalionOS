// SPDX-License-Identifier: MPL-2.0
//! WEB-3: web sign-in (`docs/web-version.md` 3). Routes:
//!
//! - `POST /v1/login` `{user, password, provider?}` -> a session: the cookie `bos_sid` (`HttpOnly; SameSite=Strict; Path=/`, no
//!   `Domain`, `Secure` per `web.cookieSecure`) and `{user, role, method, csrf, idleMs, maxMs}`. Over the network only a real
//!   method signs in: `auto` and `guest` are refused (`denied`). A refusal says nothing about who exists (`sign_in_failed`, the
//!   same answer and cost for an unknown user and a wrong password) and counts toward the rate limit (`rate_limited`).
//! - `POST /v1/logout`: the session's row goes and its connections close, apps' included; the cookie is cleared.
//! - `GET /v1/session`: who this browser is (`signedIn`, `user`, `role`, `locked`, `csrf`), or what it may do (`login`, `setup`,
//!   `providers`).
//! - `POST /v1/lock`, `POST /v1/unlock` `{password}`: the session lock; a locked session's calls answer `locked`.
//! - `POST /v1/setup` `{user, password}` (SETUP-2: no token): the first-run setup ([`crate::firstrun`]): the person's own user name and
//!   password; the answer is a session, like `/v1/login` (SETUP-1: no second sign-in).
//! - `GET /?ticket=<ticket>` (SWITCH-1): a paired computer opens this desktop. The one-time ticket it got over the peer link
//!   ([`battalion_host::peers::Peers::mint_desktop_ticket`]) is traded once for a normal session of the person who paired here
//!   ([`desktop_ticket`]); the cookie is partitioned (`SameSite=None; Secure; Partitioned`) because the desktop is shown inside the
//!   other computer's window, and the browser is sent on to `/`.
//! - `GET /v1/auth/<provider>/start` and `/callback`: a redirect sign-in, dispatched by provider id ([`RedirectSignIn`]). The
//!   shipped `password` provider has none; a later one (an account service) plugs in without a change here.
//!
//! Every state-changing request (a POST, the socket upgrade) must come from an allowed origin ([`origin_allowed`]); a POST with a
//! session must also carry its CSRF token in `X-BOS-CSRF`. The cookie alone is never enough.

use crate::firstrun::{self, SetupError};
use crate::gateway::Shared;
use crate::http::{Reply, Request};
use crate::sessions::{self, Row};
use battalion_host::auth::{self, Credential, PASSWORD};
use battalion_host::{Principal, Transport, UserId};
use serde_json::{json, Value};

/// The session cookie's name.
pub const COOKIE: &str = "bos_sid";
/// The header a POST carries its session's CSRF token in.
pub const CSRF_HEADER: &str = "x-bos-csrf";

/// A sign-in that sends the browser elsewhere and back (an OIDC authorization-code flow). The gateway owns the routes, the
/// one-time `state` and the session; the provider owns only the exchange with its service.
pub trait RedirectSignIn: Send + Sync {
    /// The id in the route (`/v1/auth/<id>/...`) and the session's method.
    fn id(&self) -> &str;
    /// Where to send the browser. `state` must come back as the callback's `state` parameter; `callback` is the URL to come back to.
    fn start(&self, state: &str, callback: &str) -> Result<String, String>;
    /// The callback's query string (`state` already checked): the id of the user it signs in.
    fn finish(&self, query: &str, callback: &str) -> Result<String, String>;
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The session ids the request's cookies hold. PAIR-FIX-1: there can be more than one: a cookie names a host, not a port, so two
/// servers on one host (a computer paired at 127.0.0.1) each get the other's too. The one alive here is this server's.
fn cookie_sids(req: &Request) -> impl Iterator<Item = String> + '_ {
    req.headers
        .iter()
        .filter(|(n, _)| n == "cookie")
        .flat_map(|(_, v)| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .filter(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// `name` of a `Host` value (`name[:port]`, `[v6]:port`), lower case.
pub(crate) fn host_name(host: &str) -> String {
    let name = if host.starts_with('[') { host.split_inclusive(']').next().unwrap_or(host) } else { host.rsplit_once(':').map(|(n, _)| n).unwrap_or(host) };
    name.to_ascii_lowercase()
}

fn loopback_name(host: &str) -> bool {
    matches!(host_name(host).as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

fn secure_cookie(shared: &Shared, req: &Request) -> bool {
    match shared.settings.cookie_secure.as_str() {
        "always" => true,
        "never" => false,
        _ => !req.header("host").is_some_and(loopback_name),
    }
}

fn set_cookie(shared: &Shared, req: &Request, sid: &str) -> String {
    let secs = shared.settings.session_max_ms / 1000; // not-a-limit: milliseconds in a second
    format!("{COOKIE}={sid}; HttpOnly; SameSite=Strict; Path=/; Max-Age={secs}{}", if secure_cookie(shared, req) { "; Secure" } else { "" })
}

fn clear_cookie(shared: &Shared, req: &Request) -> String {
    format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}", if secure_cookie(shared, req) { "; Secure" } else { "" })
}

/// The client's address: the socket's, or, from a proxy trusted now ([`crate::WebSettings::proxies_now`]), the nearest
/// `X-Forwarded-For` entry that is not one of them.
pub(crate) fn client_ip(req: &Request, peer: Option<std::net::IpAddr>, shared: &Shared) -> String {
    let Some(peer) = peer.map(|p| p.to_canonical()) else { return String::new() };
    let proxies = shared.settings.proxies_now();
    if !proxies.contains(&peer) {
        return peer.to_string();
    }
    let trusted = |ip: &str| ip.parse::<std::net::IpAddr>().is_ok_and(|a| proxies.contains(&a.to_canonical()));
    req.header("x-forwarded-for")
        .and_then(|xff| xff.split(',').map(str::trim).rev().find(|ip| !ip.is_empty() && !trusted(ip)).map(str::to_string))
        .unwrap_or_else(|| peer.to_string())
}

/// PAIR-FIX-1: are `a` and `b` one origin? The loopback names (`localhost`, `127.0.0.1`, `[::1]`) with one scheme and one port are
/// this one server: it prints `localhost`, and a computer paired on this PC dials `127.0.0.1`.
fn same_origin(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let split = |o: &str| {
        let (scheme, host) = o.split_once("://")?;
        let name = host_name(host);
        let port = host.get(name.len()..)?.to_string();
        Some((scheme.to_ascii_lowercase(), port, loopback_name(host)))
    };
    matches!((split(a), split(b)), (Some(x), Some(y)) if x.2 && y.2 && x.0 == y.0 && x.1 == y.1)
}

/// PAIR-FIX-1: the address to open instead, when pages of the address this request came to are refused ([`origin_allowed`]): a page
/// there would load and then wait for ever for its live connection. `None`: this address is fine.
fn open_at(req: &Request, shared: &Shared) -> Option<String> {
    let listed = shared.origins();
    if listed.is_empty() || crate::tunnel::tunneled(req, shared) {
        return None;
    }
    let host = req.header("host")?;
    let fine = listed.iter().any(|o| ["http", "https"].iter().any(|s| same_origin(o.trim().trim_end_matches('/'), &format!("{s}://{host}"))));
    (!fine).then(|| listed[0].trim().to_string())
}

/// May a page of the request's `Origin` change state here (a POST, the socket upgrade)? The origin must be sent, and be one of
/// `web.publicOrigins`; with none recorded yet (before the first-run setup), this server's own host.
pub(crate) fn origin_allowed(req: &Request, shared: &Shared) -> Result<String, Reply> {
    let refuse = |why: &str| Reply::error("origin", why.to_string());
    let origin = req.header("origin").ok_or_else(|| refuse("this request must name its Origin"))?.trim().trim_end_matches('/').to_string();
    let listed = shared.origins();
    // SWITCH-2: through this gateway's own desktop tunnel the page's origin is the near computer's tunnel host (checked there).
    let ok = if listed.is_empty() || crate::tunnel::tunneled(req, shared) {
        let host = req.header("host").unwrap_or("");
        origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")).is_some_and(|o| o.eq_ignore_ascii_case(host))
    } else {
        listed.iter().any(|o| same_origin(o.trim().trim_end_matches('/'), &origin))
    };
    if ok {
        Ok(origin)
    } else {
        Err(refuse("This server does not take sign-ins at this address. Open it at the address you were given for it."))
    }
}

fn csrf_ok(req: &Request, sid: &str) -> Result<(), Reply> {
    let sent = req.header(CSRF_HEADER).unwrap_or("");
    if sessions::same(sent.as_bytes(), sessions::csrf_of(sid).as_bytes()) {
        Ok(())
    } else {
        Err(Reply::error("csrf", format!("send the session's CSRF token in {CSRF_HEADER} (from /v1/login or /v1/session)")))
    }
}

/// The person of session `row`, as the registry has them now: the same record (its `created` stamp), the rights of their role
/// today. `None`: the person was removed (or may no longer sign in).
pub(crate) fn resolve(shared: &Shared, row: &Row) -> Option<Principal> {
    let sys = shared.shell.core.paths.system();
    let users = battalion_host::userreg::load_users(&sys).ok()?;
    let roles = battalion_host::userreg::load_roles(&sys).ok()?;
    let uid = UserId::new(&row.uid).ok()?;
    users.users.iter().find(|u| u.id == row.uid && u.created == row.user_created)?;
    Principal::of(&users, &roles, &uid, &row.method).ok()
}

/// Every session of `uid` ends and their connections close (the person was removed, or may no longer sign in).
pub(crate) fn end_user(shared: &Shared, uid: &str) {
    let gone = shared.sessions.remove_user(uid);
    shared.conns.close_user(uid);
    if !gone.is_empty() {
        battalion_host::oslog::line(format!("web: '{uid}' is no longer in the registry as signed in; {} session(s) ended", gone.len()));
    }
}

/// Is the session of `hash` still open, its person still in the registry? (Not counted as a request.) A removed person's other
/// sessions end with it.
pub(crate) fn session_lives(shared: &Shared, hash: &str) -> bool {
    let Some(row) = shared.sessions.peek_hash(hash, shared.sessions.now()) else { return false };
    if resolve(shared, &row).is_none() {
        end_user(shared, &row.uid);
        return false;
    }
    invited(shared, &row)
}

/// A session a paired computer's window opened lasts only while that pairing exists and its `desktop` switch is on: that computer
/// holds its cookie, so unpairing it must end it. False: it was one and is over now (its row is gone, its connections closed).
/// SEC-REVIEW-2: and only while that computer is heard from ([`in_contact`]): an unpairing there cannot be told to a computer that is off.
/// Every other session: true.
pub(crate) fn invited(shared: &Shared, row: &Row) -> bool {
    let Some(o) = &row.opener else { return true };
    if shared.shell.core.peers.lets_open(&row.uid, o) && in_contact(shared, &o.peer) {
        return true;
    }
    if end_session(shared, &row.hash) {
        battalion_host::oslog::line(format!("web: a session of '{}' opened from paired computer {} ended: it may no longer open this desktop", row.uid, o.peer));
    }
    false
}

/// Is pairing `peer`'s other computer still there for this one: the link is up, or it was heard from within `peers.openerLostMs`; and it
/// did not unpair (a computer that dials keeps the pairing's row then, so the person sees why).
fn in_contact(shared: &Shared, peer: &str) -> bool {
    let core = &shared.shell.core;
    if core.peer_links.status(peer) == battalion_host::peerlink::Status::Unpaired {
        return false;
    }
    let heard = || core.peers.get(peer).map(|p| p.last_seen.unwrap_or(p.paired_at)).unwrap_or_default();
    core.peer_links.is_online(peer) || shared.sessions.now().saturating_sub(heard()) < core.peer_links.settings().opener_lost_ms
}

/// SESSION-END-2: the other computer of pairing `peer` says the person signed out there: the sessions it opened here under the names
/// `ids` end. Only sessions of that pairing are looked at.
pub(crate) fn end_opened(shared: &Shared, peer: &str, ids: &[String]) {
    for row in shared.sessions.opened() {
        let Some(o) = row.opener.as_ref().filter(|o| o.peer == peer) else { continue };
        if o.opening.as_ref().is_some_and(|n| ids.contains(n)) && end_session(shared, &row.hash) {
            battalion_host::oslog::line(format!("web: a session of '{}' ended: its person signed out on paired computer {peer}", row.uid));
        }
    }
}

/// The session of `hash` ends and its connections close. Whether there was one.
fn end_session(shared: &Shared, hash: &str) -> bool {
    let gone = shared.sessions.remove_hash(hash);
    shared.conns.close_hash(hash);
    gone
}

/// A signed-in request: its session id, row and person now.
pub(crate) struct Signed {
    pub sid: String,
    pub row: Row,
    pub who: Principal,
}

/// The request's session (counted as a request), or `sign_in`.
pub(crate) fn signed(req: &Request, shared: &Shared) -> Result<Signed, Reply> {
    let need = || Reply::error("sign_in", "sign in first (POST /v1/login)");
    let (sid, row) = cookie_sids(req).find_map(|sid| shared.sessions.touch(&sid, shared.sessions.now()).map(|row| (sid, row))).ok_or_else(need)?;
    if !invited(shared, &row) {
        return Err(need());
    }
    match resolve(shared, &row) {
        Some(who) => Ok(Signed { sid, row, who }),
        None => {
            end_user(shared, &row.uid);
            Err(need())
        }
    }
}

/// A state-changing request with a session: signed in, an allowed origin, the CSRF token.
pub(crate) fn signed_post(req: &Request, shared: &Shared) -> Result<Signed, Reply> {
    let s = signed(req, shared)?;
    origin_allowed(req, shared)?;
    csrf_ok(req, &s.sid)?;
    Ok(s)
}

fn str_arg<'a>(v: &'a Value, key: &str) -> Result<&'a str, Reply> {
    v.get(key).and_then(Value::as_str).ok_or_else(|| Reply::error("bad_args", format!("'{key}' is needed (a string)")))
}

fn rate_limited(wait_ms: u64) -> Reply {
    let secs = wait_ms.div_ceil(1000).max(1); // not-a-limit: milliseconds in a second
    Reply::error("rate_limited", format!("too many failed sign-ins; wait {secs} s")).with_header("Retry-After", secs.to_string())
}

fn session_value(shared: &Shared, sid: &str, row: &Row, who: &Principal) -> Value {
    json!({
        "signedIn": true, "user": who.uid.as_str(), "name": display_name(shared, who.uid.as_str()), "role": who.role, "method": row.method, "locked": row.locked,
        "csrf": sessions::csrf_of(sid), "idleMs": shared.settings.session_idle_ms, "maxMs": shared.settings.session_max_ms,
    })
}

/// SETUP-1: what the person is called (their chosen sign-in name after the first-run setup); the id when the registry says nothing.
fn display_name(shared: &Shared, uid: &str) -> String {
    battalion_host::userreg::load_users(&shared.shell.core.paths.system())
        .ok()
        .and_then(|u| u.users.iter().find(|r| r.id == uid).map(|r| r.login.clone().unwrap_or_else(|| r.name.clone())))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| uid.to_string())
}

fn user_created(shared: &Shared, uid: &str) -> Option<u64> {
    let users = battalion_host::userreg::load_users(&shared.shell.core.paths.system()).ok()?;
    users.users.iter().find(|u| u.id == uid).map(|u| u.created)
}

/// Start a session for `who`: the answer with its cookie.
fn open_session(shared: &Shared, req: &Request, who: &Principal, method: &str, reply: impl FnOnce(Value) -> Reply) -> Reply {
    let Some(created) = user_created(shared, who.uid.as_str()) else { return Reply::error("sign_in_failed", "the sign-in did not match") };
    match shared.sessions.create(who.uid.as_str(), created, method, shared.sessions.now()) {
        Ok((sid, row)) => {
            battalion_host::oslog::line(format!("web: '{}' signed in ({method})", who.uid.as_str()));
            // LOCK-PERSON-1: this browser is another person's now. The session of the one before ends here, with the tabs they left open.
            for before in cookie_sids(req).map(|s| sessions::hash_of(&s)) {
                if shared.sessions.peek_hash(&before, shared.sessions.now()).is_some_and(|r| r.uid != who.uid.as_str()) {
                    end_session(shared, &before);
                }
            }
            reply(session_value(shared, &sid, &row, who)).with_header("Set-Cookie", set_cookie(shared, req, &sid))
        }
        Err(e) => Reply::error("failed", format!("the session could not start: {e}")),
    }
}

/// `POST /v1/login`.
pub(crate) fn login(req: &Request, body: &Value, ip: &str, shared: &Shared) -> Reply {
    if let Err(r) = origin_allowed(req, shared) {
        return r;
    }
    let provider = body.get("provider").and_then(Value::as_str).unwrap_or(PASSWORD);
    // Over the network a person signs in with a real method; these two are for this PC's own screen only (doc 3.1).
    if provider == battalion_host::principal::AUTO {
        return Reply::error("denied", "automatic sign-in is never accepted over the network");
    }
    if provider == auth::GUEST {
        return Reply::error("denied", "guest sign-in is for the PC's own screen only, never over the network");
    }
    if !shared.gate() {
        return Reply::error("not_available", "login is off on this server: calls need no sign-in here");
    }
    if shared.setup_pending() {
        return Reply::error("setup", "this server is not set up yet: create your account first");
    }
    if shared.redirects.iter().any(|r| r.id() == provider) {
        return Reply::error("bad_request", format!("'{provider}' signs in by redirect: /v1/auth/{provider}/start"));
    }
    let user = match str_arg(body, "user") {
        Ok(u) => u.trim().to_string(),
        Err(r) => return r,
    };
    let password = match str_arg(body, "password") {
        Ok(p) => Credential::secret(p),
        Err(r) => return r,
    };
    let now = shared.sessions.now();
    if let Err(wait) = shared.limiter.check(ip, &user, now) {
        return rate_limited(wait);
    }
    let core = &shared.shell.core;
    match auth::sign_in_uniform(&core.paths, &core.auth, &user, provider, &password, Transport::Remote) {
        Ok(who) => {
            shared.limiter.succeeded(ip, &user);
            open_session(shared, req, &who, provider, |v| Reply::json(crate::http::OK, &json!({"ok": true, "value": v})))
        }
        Err(auth::AuthError::UnknownProvider(p)) => Reply::error("bad_request", format!("unknown sign-in method '{p}'")),
        Err(auth::AuthError::Registry(e)) => {
            battalion_host::oslog::line(format!("web: sign-in failed, the user registry cannot be read: {e}"));
            Reply::error("failed", "the sign-in could not be checked")
        }
        Err(_) => {
            shared.limiter.failed(ip, &user, now);
            battalion_host::oslog::line(format!("web: a sign-in from {ip} did not match"));
            Reply::error("sign_in_failed", "the user or password did not match")
        }
    }
}

/// `POST /v1/logout`.
pub(crate) fn logout(req: &Request, shared: &Shared) -> Reply {
    let clear = |r: Reply| r.with_header("Set-Cookie", clear_cookie(shared, req));
    if cookie_sids(req).find_map(|sid| shared.sessions.touch(&sid, shared.sessions.now())).is_none() {
        // No live session: nothing to end; the cookie goes anyway.
        return clear(Reply::json(crate::http::OK, &json!({"ok": true, "value": null})));
    }
    let s = match signed_post(req, shared) {
        Ok(s) => s,
        Err(r) => return r,
    };
    end_session(shared, &s.row.hash);
    // The browser may hold more than one session of this server ([`cookie_sids`]): none of them may take over now.
    for sid in cookie_sids(req) {
        end_session(shared, &sessions::hash_of(&sid));
    }
    // And the paired computers' desktops they opened.
    crate::gateway::end_openings(shared);
    battalion_host::oslog::line(format!("web: '{}' signed out", s.row.uid));
    clear(Reply::json(crate::http::OK, &json!({"ok": true, "value": null})))
}

/// `GET /v1/session`.
pub(crate) fn session(req: &Request, shared: &Shared) -> Reply {
    let has_cookie = cookie_sids(req).next().is_some();
    if shared.gate() {
        if let Ok(s) = signed(req, shared) {
            let mut v = session_value(shared, &s.sid, &s.row, &s.who);
            if let Some(at) = open_at(req, shared) {
                v["openAt"] = json!(at);
            }
            return Reply::json(crate::http::OK, &json!({"ok": true, "value": v}));
        }
    }
    let mut providers: Vec<String> = shared.shell.core.auth.ids().into_iter().filter(|p| *p != battalion_host::principal::AUTO).map(str::to_string).collect();
    providers.extend(shared.redirects.iter().map(|r| r.id().to_string()));
    let r = Reply::json(crate::http::OK, &json!({"ok": true, "value": {"signedIn": false, "login": shared.gate(), "setup": shared.setup_pending(), "providers": providers}}));
    if has_cookie {
        r.with_header("Set-Cookie", clear_cookie(shared, req))
    } else {
        r
    }
}

/// `POST /v1/lock`.
pub(crate) fn lock(req: &Request, shared: &Shared) -> Reply {
    match signed_post(req, shared) {
        Ok(s) => {
            shared.set_locked(&s.row.hash, true);
            Reply::json(crate::http::OK, &json!({"ok": true, "value": {"locked": true}}))
        }
        Err(r) => r,
    }
}

/// `POST /v1/unlock` `{password}`: the session's own person signs in again.
pub(crate) fn unlock(req: &Request, body: &Value, ip: &str, shared: &Shared) -> Reply {
    let s = match signed_post(req, shared) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let password = match str_arg(body, "password") {
        Ok(p) => Credential::secret(p),
        Err(r) => return r,
    };
    let now = shared.sessions.now();
    if let Err(wait) = shared.limiter.check(ip, &s.row.uid, now) {
        return rate_limited(wait);
    }
    let core = &shared.shell.core;
    // The session already names the person: check their own password by id (their sign-in name may differ, SETUP-1).
    match auth::sign_in(&core.paths, &core.auth, &s.who.uid, PASSWORD, &password, Transport::Remote) {
        Ok(who) if who.uid == s.who.uid => {
            shared.limiter.succeeded(ip, &s.row.uid);
            shared.set_locked(&s.row.hash, false);
            Reply::json(crate::http::OK, &json!({"ok": true, "value": {"locked": false}}))
        }
        _ => {
            shared.limiter.failed(ip, &s.row.uid, now);
            Reply::error("sign_in_failed", "the password did not match")
        }
    }
}

/// `POST /v1/setup` `{user, password}` (SETUP-2: no token): the owner's account gets the person's own user name and password, and
/// the person is signed in (the answer carries the session and its cookie, as `/v1/login` does). Accepted only while the setup
/// waits: the first account made wins, every later call is refused.
pub(crate) fn setup(req: &Request, body: &Value, ip: &str, shared: &Shared) -> Reply {
    let origin = match origin_allowed(req, shared) {
        Ok(o) => o,
        Err(r) => return r,
    };
    let (user, password) = match (str_arg(body, "user"), str_arg(body, "password")) {
        (Ok(u), Ok(p)) => (u.to_string(), zeroize::Zeroizing::new(p.to_string())),
        (Err(r), _) | (_, Err(r)) => return r,
    };
    // One setup at a time: the first account made wins.
    let _one = shared.setup_lock.lock().unwrap_or_else(|p| p.into_inner());
    let key = "\0setup";
    let now = shared.sessions.now();
    if let Err(wait) = shared.limiter.check(ip, key, now) {
        return rate_limited(wait);
    }
    match firstrun::complete(&shared.shell.core.paths, &user, &password) {
        Ok(()) => {
            shared.limiter.succeeded(ip, key);
            if let Err(e) = shared.add_origin(&origin) {
                battalion_host::oslog::line(format!("web: the first origin could not be recorded in os.json: {e}"));
            }
            // SETUP-1: signed straight in; no second screen asks for what was just typed.
            let sys = shared.shell.core.paths.system();
            let who = battalion_host::userreg::load_users(&sys)
                .ok()
                .zip(battalion_host::userreg::load_roles(&sys).ok())
                .and_then(|(users, roles)| Principal::of(&users, &roles, &UserId::owner(), PASSWORD).ok());
            match who {
                Some(who) => open_session(shared, req, &who, PASSWORD, |mut v| {
                    v["origin"] = json!(origin);
                    Reply::json(crate::http::OK, &json!({"ok": true, "value": v}))
                }),
                // The account is made; only the session failed: the person signs in with what they chose.
                None => Reply::json(crate::http::OK, &json!({"ok": true, "value": {"signedIn": false, "origin": origin}})),
            }
        }
        Err(SetupError::NotPending) => {
            shared.limiter.failed(ip, key, now);
            Reply::error("not_available", "this server already has its account; sign in instead")
        }
        Err(SetupError::Refused(e)) => Reply::error("bad_args", e),
    }
}

/// SWITCH-1: the session cookie of a desktop opened inside a paired computer's window. The page is a frame of another site, where
/// a `SameSite=Strict` cookie is never sent: this one is `SameSite=None; Secure` and `Partitioned` (kept only under that other
/// computer's site, so no other site's page can use it). The CSRF token and the Origin check still guard every change.
fn framed_cookie(shared: &Shared, sid: &str) -> String {
    let secs = shared.settings.session_max_ms / 1000; // not-a-limit: milliseconds in a second
    format!("{COOKIE}={sid}; HttpOnly; Secure; SameSite=None; Partitioned; Path=/; Max-Age={secs}")
}

/// SWITCH-1: a short page for a desktop ticket that did not sign anyone in (the frame shows it; the shell's Back stays).
/// PAIR-FIX-1: and it tells that shell at once, so the person gets "Try again" there (ui/src/remoteReady.ts).
/// TUNNEL-APPS-1: the one page that window needs before anyone is signed in, so any page may frame it: text only, nothing to press or
/// type in, and it says nothing about who has an account.
pub(crate) fn ticket_page(why: &str) -> Reply {
    let html = format!("<!doctype html><meta charset=\"utf-8\"><title>BattalionOS</title><body style=\"font-family:system-ui,sans-serif;background:#111;color:#eee;display:grid;place-items:center;height:100vh;margin:0\"><p style=\"max-width:28em;text-align:center\">{why}</p><script>if(self!==top)parent.postMessage({{bosDesktop:\"sign_in\"}},\"*\")</script></body>");
    Reply { status: crate::http::status_of("sign_in"), content_type: "text/html; charset=utf-8", body: crate::http::Body::Bytes(html.into_bytes()), headers: Vec::new() }
}

/// PAIR-NOW-1: the page a window gets that this desktop may not be shown in, because its computer is too old to name it ([`framers`]):
/// what to do, instead of an empty window. Like [`ticket_page`] any page may frame it: nobody is signed in by it, and all it names is
/// the computer that opened it. Its button is the way back for a window whose own page has none: it sends that window to the address it
/// is already at. A browser that does not say which address that is shows no button.
fn outdated_page(computer: &str) -> Reply {
    let name = crate::tunnel::esc(computer);
    let html = format!("<!doctype html><meta charset=\"utf-8\"><title>BattalionOS</title><body style=\"font-family:system-ui,sans-serif;background:#111;color:#eee;display:grid;place-items:center;height:100vh;margin:0\"><div style=\"max-width:28em;padding:1rem;text-align:center\"><p>Update BattalionOS on {name} first, then open this again.</p><button id=\"back\" hidden style=\"font:inherit;padding:.5rem 1rem\">Back</button></div><script>const a=location.ancestorOrigins,b=document.getElementById(\"back\");if(a&&a.length===1&&/^(https?|tauri):/.test(a[0])){{b.hidden=false;b.onclick=()=>{{top.location.href=a[0]+\"/\"}}}}</script></body>");
    Reply { status: crate::http::status_of("sign_in"), content_type: "text/html; charset=utf-8", body: crate::http::Body::Bytes(html.into_bytes()), headers: Vec::new() }
}

/// SWITCH-1 `GET /?ticket=<ticket>`: trade a one-time desktop sign-in ticket for a session of the person it was minted for (the
/// person who paired here), then send the browser to `/`. A ticket is spent by its first try; a wrong, spent or expired one
/// signs nobody in and counts toward the rate limit. With login off the session decides nothing but which window may show this desktop
/// ([`framers`]).
pub(crate) fn desktop_ticket(req: &Request, ip: &str, shared: &Shared) -> Reply {
    let again = "This sign-in link was already used or has expired. Go back and open this computer again.";
    if shared.setup_pending() {
        return ticket_page("This computer is not set up yet.");
    }
    let key = "\0desktop-ticket";
    let now = shared.sessions.now();
    if let Err(wait) = shared.limiter.check(ip, key, now) {
        return rate_limited(wait);
    }
    let ticket = req.query("ticket").unwrap_or("");
    let Some((uid, opener)) = shared.shell.core.peers.redeem_desktop_opening(ticket, now_ms()) else {
        shared.limiter.failed(ip, key, now);
        battalion_host::oslog::line(format!("web: a desktop sign-in ticket from {ip} was refused (wrong, spent or expired)"));
        return ticket_page(again);
    };
    shared.limiter.succeeded(ip, key);
    let sys = shared.shell.core.paths.system();
    let who = (|| {
        let users = battalion_host::userreg::load_users(&sys).ok()?;
        let roles = battalion_host::userreg::load_roles(&sys).ok()?;
        Principal::of(&users, &roles, &UserId::new(&uid).ok()?, PEER_METHOD).ok()
    })();
    let (Some(who), Some(created)) = (who, user_created(shared, &uid)) else {
        if !shared.gate() {
            return Reply::redirect("/");
        }
        return ticket_page("The person who paired this computer is no longer on it.");
    };
    // PAIR-NOW-1: that window names itself to nobody, so it may not show the desktop: say so, and sign nobody in.
    if let Some(o) = opener.as_ref().filter(|o| o.origin.is_none() && for_a_frame(req) && !crate::tunnel::tunneled(req, shared)) {
        let name = shared.shell.core.peers.get(&o.peer).map_or_else(|| "your computer".to_string(), |p| p.name);
        battalion_host::oslog::line(format!("web: paired computer {} is too old to show this desktop in its window (it must be updated)", o.peer));
        return outdated_page(&name);
    }
    match shared.sessions.create_in(who.uid.as_str(), created, PEER_METHOD, opener, shared.sessions.now()) {
        Ok((sid, _)) => {
            battalion_host::oslog::line(format!("web: '{uid}' signed in from a paired computer (desktop ticket)"));
            Reply::redirect("/").with_header("Set-Cookie", framed_cookie(shared, &sid))
        }
        Err(e) => ticket_page(&format!("The session could not start: {e}")),
    }
}

/// TUNNEL-APPS-1: who may frame this server's own pages (the desktop, sign-in, unlock): itself, and, for a request of a session a
/// paired computer's window opened, that window, while the pairing lets it ([`battalion_host::peers::Peers::opener_origin`]). A locked
/// session counts: its window shows the unlock page.
pub(crate) fn framers(req: &Request, shared: &Shared) -> String {
    let window = (|| {
        let now = shared.sessions.now();
        let row = cookie_sids(req).find_map(|sid| shared.sessions.peek_hash(&sessions::hash_of(&sid), now))?;
        resolve(shared, &row)?;
        let o = row.opener.as_ref()?;
        let peers = &shared.shell.core.peers;
        match o.origin {
            Some(_) => peers.opener_origin(&row.uid, o),
            // Through the link, an older computer names no window; the host its tunnel hangs under is that window's.
            None if crate::tunnel::tunneled(req, shared) && peers.lets_open(&row.uid, o) => crate::apps::near_window(req.header("host")?),
            None => None,
        }
    })();
    window.map_or_else(|| FRAME_SELF.to_string(), |w| format!("{FRAME_SELF} {w}"))
}

/// Nobody but this server's own pages may frame the answer.
pub(crate) const FRAME_SELF: &str = "frame-ancestors 'self'";

/// TUNNEL-APPS-1: is this a page asked for a frame by a browser that is signed out here? The paired computer's window then gets
/// [`ticket_page`] (it offers "Try again") instead of a sign-in page: that one is for nobody to frame.
pub(crate) fn signed_out_frame(req: &Request, shared: &Shared) -> bool {
    shared.gate() && for_a_frame(req) && signed(req, shared).is_err()
}

/// Does the browser ask for this page to show it in a frame?
fn for_a_frame(req: &Request) -> bool {
    req.header("sec-fetch-dest").is_some_and(|d| d == "iframe" || d == "frame")
}

/// SWITCH-1: the method of a session a paired computer's desktop ticket opened.
pub const PEER_METHOD: &str = "peer";

fn callback_url(shared: &Shared, req: &Request, id: &str) -> String {
    let host = req.header("host").unwrap_or("localhost");
    let scheme = if secure_cookie(shared, req) { "https" } else { "http" };
    format!("{scheme}://{host}/v1/auth/{id}/callback")
}

/// `GET /v1/auth/<id>/<step>`.
pub(crate) fn redirect_route(req: &Request, id: &str, step: &str, shared: &Shared) -> Reply {
    let Some(p) = shared.redirects.iter().find(|r| r.id() == id) else {
        return if shared.shell.core.auth.get(id).is_ok() {
            Reply::error("not_available", format!("'{id}' has no redirect sign-in; use POST /v1/login"))
        } else {
            Reply::error("not_found", format!("no sign-in method '{id}'"))
        };
    };
    if !shared.gate() || shared.setup_pending() {
        return Reply::error("not_available", "web sign-in is not open on this server now");
    }
    let callback = callback_url(shared, req, id);
    let now = shared.sessions.now();
    match step {
        "start" => {
            let state = match sessions::random_token(shared.settings.token_bytes) {
                Ok(s) => s,
                Err(e) => return Reply::error("failed", e),
            };
            match p.start(&state, &callback) {
                Ok(url) => {
                    shared.add_state(&state, id, now);
                    Reply::redirect(&url)
                }
                Err(e) => Reply::error("failed", format!("'{id}' could not start: {e}")),
            }
        }
        "callback" => {
            let fail = || Reply::error("sign_in_failed", "the sign-in did not complete");
            let Some(state) = req.query("state") else { return fail() };
            if !shared.take_state(state, id, now) {
                return fail();
            }
            let uid = match p.finish(&req.query, &callback) {
                Ok(u) => u,
                Err(e) => {
                    battalion_host::oslog::line(format!("web: '{id}' sign-in did not complete: {e}"));
                    return fail();
                }
            };
            let sys = shared.shell.core.paths.system();
            let who = (|| {
                let users = battalion_host::userreg::load_users(&sys).ok()?;
                let roles = battalion_host::userreg::load_roles(&sys).ok()?;
                Principal::of(&users, &roles, &UserId::new(&uid).ok()?, id).ok()
            })();
            match who {
                Some(who) => open_session(shared, req, &who, id, |_| Reply::redirect("/")),
                None => fail(),
            }
        }
        _ => Reply::error("not_found", format!("/v1/auth/{id}/{step} is not a route")),
    }
}
