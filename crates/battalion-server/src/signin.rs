// SPDX-License-Identifier: MPL-2.0
//! WEB-3: web sign-in (`docs/web-version.md` 3). Routes:
//!
//! - `POST /v1/login` `{user, password, provider?}` -> a session: the cookie `bos_sid` (`HttpOnly; SameSite=Strict; Path=/`, no
//!   `Domain`, `Secure` per `web.cookieSecure`) and `{user, role, method, csrf, idleMs, maxMs}`. Over the network only a real
//!   method signs in: `auto` and `guest` are refused (`denied`). A refusal says nothing about who exists (`sign_in_failed`, the
//!   same answer and cost for an unknown user and a wrong password) and counts toward the rate limit (`rate_limited`).
//! - `POST /v1/logout`: the session's row goes and its sockets close; the cookie is cleared.
//! - `GET /v1/session`: who this browser is (`signedIn`, `user`, `role`, `locked`, `csrf`), or what it may do (`login`, `setup`,
//!   `providers`).
//! - `POST /v1/lock`, `POST /v1/unlock` `{password}`: the session lock; a locked session's calls answer `locked`.
//! - `POST /v1/setup` `{token, user, password}`: the first-run setup ([`crate::firstrun`]): the person's own user name and
//!   password; the answer is a session, like `/v1/login` (SETUP-1: no second sign-in).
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

/// The session id the request's cookie holds.
pub(crate) fn cookie_sid(req: &Request) -> Option<String> {
    req.headers
        .iter()
        .filter(|(n, _)| n == "cookie")
        .flat_map(|(_, v)| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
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

/// The client's address: the socket's, or, from a proxy in `web.trustedProxies`, the nearest `X-Forwarded-For` entry that is
/// not one of them.
pub(crate) fn client_ip(req: &Request, peer: Option<std::net::IpAddr>, shared: &Shared) -> String {
    let peer_s = peer.map(|p| p.to_string()).unwrap_or_default();
    let trusted = |ip: &str| shared.settings.trusted_proxies.iter().any(|t| t.trim() == ip);
    if !trusted(&peer_s) {
        return peer_s;
    }
    req.header("x-forwarded-for")
        .and_then(|xff| xff.split(',').map(str::trim).rev().find(|ip| !ip.is_empty() && !trusted(ip)).map(str::to_string))
        .unwrap_or(peer_s)
}

/// May a page of the request's `Origin` change state here (a POST, the socket upgrade)? The origin must be sent, and be one of
/// `web.publicOrigins`; with none recorded yet (before the first-run setup), this server's own host.
pub(crate) fn origin_allowed(req: &Request, shared: &Shared) -> Result<String, Reply> {
    let refuse = |why: &str| Reply::error("origin", why.to_string());
    let origin = req.header("origin").ok_or_else(|| refuse("this request must name its Origin"))?.trim().trim_end_matches('/').to_string();
    let listed = shared.origins();
    let ok = if listed.is_empty() {
        let host = req.header("host").unwrap_or("");
        origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")).is_some_and(|o| o.eq_ignore_ascii_case(host))
    } else {
        listed.iter().any(|o| o.trim().trim_end_matches('/').eq_ignore_ascii_case(&origin))
    };
    if ok {
        Ok(origin)
    } else {
        Err(refuse("a page of this origin may not sign in or call this server (web.publicOrigins)"))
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

/// Every session of `uid` ends and their sockets close (the person was removed, or may no longer sign in).
pub(crate) fn end_user(shared: &Shared, uid: &str) {
    let gone = shared.sessions.remove_user(uid);
    shared.conns.close_user(uid);
    if !gone.is_empty() {
        battalion_host::oslog::line(format!("web: '{uid}' is no longer in the registry as signed in; {} session(s) ended", gone.len()));
    }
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
    let sid = cookie_sid(req).ok_or_else(need)?;
    let row = shared.sessions.touch(&sid, shared.sessions.now()).ok_or_else(need)?;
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
        return Reply::error("setup", "this server is not set up yet: open the setup link from the server's log to create your account");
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
    if cookie_sid(req).and_then(|sid| shared.sessions.touch(&sid, shared.sessions.now())).is_none() {
        // No live session: nothing to end; the cookie goes anyway.
        return clear(Reply::json(crate::http::OK, &json!({"ok": true, "value": null})));
    }
    let s = match signed_post(req, shared) {
        Ok(s) => s,
        Err(r) => return r,
    };
    shared.sessions.remove_hash(&s.row.hash);
    shared.conns.close_hash(&s.row.hash);
    battalion_host::oslog::line(format!("web: '{}' signed out", s.row.uid));
    clear(Reply::json(crate::http::OK, &json!({"ok": true, "value": null})))
}

/// `GET /v1/session`.
pub(crate) fn session(req: &Request, shared: &Shared) -> Reply {
    let has_cookie = cookie_sid(req).is_some();
    if shared.gate() {
        if let Ok(s) = signed(req, shared) {
            return Reply::json(crate::http::OK, &json!({"ok": true, "value": session_value(shared, &s.sid, &s.row, &s.who)}));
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
            shared.sessions.set_locked(&s.row.hash, true);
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
            shared.sessions.set_locked(&s.row.hash, false);
            Reply::json(crate::http::OK, &json!({"ok": true, "value": {"locked": false}}))
        }
        _ => {
            shared.limiter.failed(ip, &s.row.uid, now);
            Reply::error("sign_in_failed", "the password did not match")
        }
    }
}

/// `POST /v1/setup` `{token, user, password}`: the owner's account gets the person's own user name and password, and the
/// person is signed in (the answer carries the session and its cookie, as `/v1/login` does).
pub(crate) fn setup(req: &Request, body: &Value, ip: &str, shared: &Shared) -> Reply {
    let origin = match origin_allowed(req, shared) {
        Ok(o) => o,
        Err(r) => return r,
    };
    let (token, user, password) = match (str_arg(body, "token"), str_arg(body, "user"), str_arg(body, "password")) {
        (Ok(t), Ok(u), Ok(p)) => (t.to_string(), u.to_string(), zeroize::Zeroizing::new(p.to_string())),
        (Err(r), _, _) | (_, Err(r), _) | (_, _, Err(r)) => return r,
    };
    // One setup at a time: the token is used once.
    let _one = shared.setup_lock.lock().unwrap_or_else(|p| p.into_inner());
    let key = "\0setup";
    let now = shared.sessions.now();
    if let Err(wait) = shared.limiter.check(ip, key, now) {
        return rate_limited(wait);
    }
    match firstrun::complete(&shared.shell.core.paths, &token, &user, &password) {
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
        Err(SetupError::NotPending) => Reply::error("not_available", "no first-run setup is waiting"),
        Err(SetupError::WrongToken) => {
            shared.limiter.failed(ip, key, now);
            battalion_host::oslog::line(format!("web: a setup try from {ip} named a wrong token"));
            Reply::error("denied", "the setup token did not match")
        }
        Err(SetupError::Refused(e)) => Reply::error("bad_args", e),
    }
}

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
