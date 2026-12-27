// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPS-1: an app's own address, the same thing wherever the app is opened from (docs/remote-apps.md). At that address is what
//! a web app expects of its server: its page's files, and everything else (`/api/...`, `/ws`, a POST, a download) is answered by its
//! own program. So an app is written as for any web host and does not know where it is opened.
//!
//! - In a browser at this server: `<app>--<uid>.<host>` ([`crate::apps`]).
//! - Through a paired computer's link: `peer-<id>--<app>--<uid>.<near host>`, on the near computer ([`crate::tunnel`]), which carries it
//!   here. One label, so the wildcard name and certificate a server has for its apps cover it.
//! - On this computer's own screen the desktop's page server does the same at the app's `127.0.0.1` port ([`crate::pass`]).
//!
//! **Who may.** The address alone lets nobody in. `os_app_page` gives a one-time ticket along ([`ENTER_FIELD`], alive for
//! `peers.desktopTicketTtlMs`); the first request trades it for a cookie of that address alone ([`COOKIE`], `HttpOnly`) and is sent on to
//! the address without it, before any script runs. The cookie is two halves as in [`crate::apps::LinkPath`]: `near`, checked by the near
//! computer against its sign-in (empty without a link), and `far`, checked here against the session. Nothing is kept for it, and it is
//! over with either. An app's files at this server's own address are served without it, as before: they are the same for everyone.
//! - The cookie is set twice, [`KEPT`]: `Partitioned`, which a browser that blocks other sites' cookies still keeps in the desktop's
//!   frame, and without, the only kind Chromium (159, measured) sends with what a service worker asks. The app's own cookies get the same,
//!   and the program hears each once.
//! - A page of any other origin gets nothing: `Origin` must be this address, and a request the browser marks as another site's
//!   (`Sec-Fetch-Site`) is refused unless it opens a page.
//! - The program hears the same address from everywhere: `Host` and `Origin` are the one the OS named for the app. It never hears the
//!   OS's cookies, and cannot set one for another host.

use crate::apps;
use crate::gateway::{host_allowed, Registered, Shared};
use crate::http::{Reply, Request};
use crate::procproxy::{self, Outcome};
use battalion_host::peertunnel;
use std::net::TcpStream;
use std::sync::Mutex;

/// The query field with the one-time ticket: `<near>.<ticket>`.
pub(crate) const ENTER_FIELD: &str = "bos-enter";
/// The cookie it is traded for: `<near>.<far>`.
pub(crate) const COOKIE: &str = "bos_app";
/// Cookies of the OS on the way: never the app's to hear or to set.
pub(crate) const OS_COOKIES: [&str; 3] = [COOKIE, crate::signin::COOKIE, peertunnel::COOKIE];

/// How a cookie is kept for a page that is in a frame of another site, the desktop's: one line of `Set-Cookie` each (module text).
pub(crate) const KEPT: [&str; 2] = ["Secure; SameSite=None; Partitioned", "Secure; SameSite=None"];

/// What an app's service worker begins with: the address with a ticket goes to the OS, whatever the app's own worker does with a page
/// it has kept. Else an app that opens from its cache would never sign in again.
const WORKER_JS: &str = "addEventListener(\"fetch\",(e)=>{if(new URL(e.request.url).searchParams.has(\"bos-enter\"))e.stopImmediatePropagation()});\n";

/// The tickets not used yet: the ticket's hash, what it opens, until when.
#[derive(Default)]
pub(crate) struct Enters(Mutex<Vec<(String, Enter, u64)>>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Enter {
    uid: String,
    app: String,
    /// The cookie it is traded for.
    cookie: String,
}

impl Enters {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(String, Enter, u64)>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn mint(&self, e: Enter, ttl: u64, max: usize, now: u64) -> Option<String> {
        let t = crate::tunnel::new_key().ok()?;
        let mut g = self.lock();
        g.retain(|x| x.2 > now);
        while g.len() >= max.max(1) {
            g.remove(0);
        }
        g.push((crate::sessions::hash_of(&t), e, now.saturating_add(ttl)));
        Some(t)
    }
    /// Gone after its first try.
    fn spend(&self, t: &str, now: u64) -> Option<Enter> {
        let h = crate::sessions::hash_of(t);
        let mut g = self.lock();
        let i = g.iter().position(|x| crate::sessions::same(x.0.as_bytes(), h.as_bytes()))?;
        let (_, e, until) = g.remove(i);
        (until > now).then_some(e)
    }
}

/// What the near half of a ticket is made of, in place of the app's id: it is good with this ticket only.
pub(crate) fn enter_scope(app: &str, ticket: &str) -> String {
    format!("{app}\0{ticket}")
}

/// The ticket field for the address of `uid`'s app `app`, for the caller's session. `app_key`: the near computer's, through a link.
pub(crate) fn enter_field(shared: &Shared, app_key: Option<&str>, session: Option<&str>, uid: &str, app: &str) -> Option<String> {
    let near = |scope: &str| app_key.map(|k| peertunnel::app_token(k, uid, scope)).unwrap_or_default();
    let cookie = format!("{}.{}", near(app), session.map(|h| apps::cookie_token(h, app)).unwrap_or_default());
    let e = Enter { uid: uid.into(), app: app.into(), cookie };
    let t = shared.app_enters.mint(e, shared.shell.core.peer_links.settings().desktop_ticket_ttl_ms, shared.settings.max_sessions, crate::signin::now_ms())?;
    Some(format!("{ENTER_FIELD}={}.{t}", near(&enter_scope(app, &t))))
}

/// The app host a request names: `<app>--<uid>`, the name the shell is under, its port, and whether it came through the link.
pub(crate) struct Named<'a> {
    pub label: String,
    pub base: String,
    pub port: &'a str,
    pub link: bool,
}

pub(crate) fn named<'a>(req: &'a Request, shared: &Shared) -> Option<Named<'a>> {
    let (name, port) = apps::split_host(req.header("host")?);
    let (label, base) = name.split_once('.')?;
    let (label, link) = match peertunnel::label_app(label).filter(|_| crate::tunnel::tunneled(req, shared)) {
        Some((_, rest)) => (rest, true),
        None => (label, false),
    };
    label.contains(apps::SEP).then(|| Named { label: label.to_string(), base: base.to_string(), port, link })
}

/// The two halves of each [`COOKIE`] sent: the two kinds of it can be of two openings.
pub(crate) fn halves(req: &Request) -> impl Iterator<Item = (&str, &str)> {
    let all = req.header("cookie").unwrap_or("").split(';').filter_map(|kv| kv.trim().split_once('='));
    all.filter(|(k, _)| *k == COOKIE).filter_map(|(_, v)| v.trim().split_once('.'))
}

/// Does the request come from a page of its own address `host` (or open a page there)? A browser names the origin of every change and of
/// a socket; of the rest it says whether another site asked.
pub(crate) fn own_page(req: &Request, host: &str) -> bool {
    let origin = req.header("origin").is_none_or(|o| o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")).is_some_and(|o| o.eq_ignore_ascii_case(host)));
    let elsewhere = matches!(req.header("sec-fetch-site"), Some("cross-site" | "same-site"));
    origin && (!elsewhere || (req.header("sec-fetch-mode") == Some("navigate") && matches!(req.method.as_str(), "GET" | "HEAD")))
}

/// The query without the ticket.
fn without_ticket(query: &str) -> String {
    query.split('&').filter(|kv| !kv.is_empty() && !kv.starts_with(&format!("{ENTER_FIELD}="))).collect::<Vec<_>>().join("&")
}

/// May the cookie say `Secure; SameSite=None; Partitioned`? The app is in a frame of another site (the desktop's), where no other cookie
/// is kept; a browser takes it on https and on this machine.
fn secure(shared: &Shared, n: &Named) -> bool {
    n.link || n.base == "localhost" || shared.settings.cookie_secure != "never"
}

/// A request on an app host, or None when its `Host` is not one. Nothing of it ever goes on to the shell's routes.
pub(crate) fn route(stream: &mut TcpStream, req: &Request, shared: &Shared) -> Option<Outcome> {
    let n = named(req, shared)?;
    let host = req.header("host").unwrap_or("");
    let say = |r: Reply| Some(Outcome::Reply(r));
    let s = &shared.settings;
    if !n.link {
        if !host_allowed(&format!("{}{}", n.base, n.port), s) {
            return say(Reply::error("host", format!("this server does not answer to '{host}'")));
        }
        if apps::mode(s, &n.base).ok() != Some(apps::Mode::Subdomain) {
            return say(Reply::error("host", "this server does not serve apps at addresses of their own"));
        }
    }
    // An app's page may ask its own address; a page of any other origin may not reach an app host.
    if !own_page(req, host) {
        return say(Reply::error("origin", "a page of another origin may not call this host"));
    }
    let Some((app, uid)) = apps::pair_of(shared, &n.label) else { return say(apps::no_page()) };
    let secure = secure(shared, &n);
    if let Some(t) = req.query(ENTER_FIELD) {
        let query = without_ticket(&req.query);
        let mut r = Reply::redirect(&if query.is_empty() { local(&req.path) } else { format!("{}?{query}", local(&req.path)) });
        let t = t.split_once('.').map_or(t, |(_, t)| t);
        if let Some(e) = shared.app_enters.spend(t, crate::signin::now_ms()).filter(|e| e.uid == uid && e.app == app) {
            for how in if secure { &KEPT[..] } else { &["SameSite=Lax"][..] } {
                r = r.with_header("Set-Cookie", format!("{COOKIE}={}; HttpOnly; {how}; Path=/", e.cookie));
            }
        }
        return say(r);
    }
    // The session the page was opened in (None: login off, or nobody's).
    let session = halves(req).filter(|(_, far)| !far.is_empty()).find_map(|(_, far)| apps::live_session_of(shared, &uid, &app, far));
    let signed_in = !shared.gate() || session.as_ref().is_some_and(|row| crate::signin::invited(shared, row));
    if n.link && !signed_in {
        return say(Reply::error("sign_in", "You are signed out of this computer. Go back and open it again."));
    }
    // While the session is locked nothing of it is answered.
    let locked = session.as_ref().is_some_and(|row| row.locked);
    if n.link && locked {
        return say(Reply::error("locked", "the session is locked"));
    }
    let opener = session.as_ref().filter(|r| !r.locked).and_then(|r| shared.shell.core.peers.opener_origin(&uid, r.opener.as_ref()?));
    let opener = opener.or_else(|| req.query(apps::SESSION_FIELD).and_then(|t| apps::opener_of(shared, &uid, &app, t)));
    let framers = if n.link { link_framers(host, opener) } else { apps::ancestors(s, &n.base, n.port, opener) };
    let program = apps::has_program(shared, &app);
    let reads = matches!(req.method.as_str(), "GET" | "HEAD");
    if reads && req.header("upgrade").is_none() {
        let r = if req.path == "/favicon.ico" { apps::favicon() } else { apps::serve_own(shared, &app, &req.path, &framers) };
        if r.status == crate::http::OK || !program {
            let api = !program && (req.path == "/v1" || req.path.starts_with("/v1/"));
            let r = if api { Reply::error("not_found", "an app's host serves no API: the page talks to the OS through its frame") } else { r };
            return say(with_worker(r, req).with_header("Referrer-Policy", "same-origin".into()));
        }
    }
    if !program {
        let v1 = req.path == "/v1" || req.path.starts_with("/v1/");
        return say(if v1 { Reply::error("not_found", "an app's host serves no API: the page talks to the OS through its frame") } else { Reply::error("method_not_allowed", "an app's host serves its files only (GET)") });
    }
    if !signed_in {
        return say(Reply::error("sign_in", "You are signed out. Open the app again."));
    }
    if locked {
        return say(Reply::error("locked", "the session is locked"));
    }
    let hash = session.as_ref().map(|r| r.hash.clone());
    let Ok(open): Result<Registered, _> = shared.conns.relay(hash.as_deref(), &uid, stream) else { return Some(Outcome::Relayed) };
    let Some(e) = procproxy::running(shared, hash, &uid, &app) else {
        return say(Reply::error("not_available", format!("'{app}' is not running")));
    };
    let csp = apps::own_csp(shared, &app, &framers);
    Some(procproxy::pass(stream, req, shared, &e, procproxy::Own { csp, secure }, &open))
}

/// Who frames an app's page through the link: the far desktop, at its own tunnel host, inside the near computer's window.
fn link_framers(host: &str, opener: Option<String>) -> String {
    let (name, port) = apps::split_host(host);
    let desktop = name.split_once('.').and_then(|(label, base)| {
        let (id, _) = peertunnel::label_app(label)?;
        Some(peertunnel::origin(if base == "localhost" { "http" } else { "https" }, id, base, port))
    });
    let list: Vec<String> = ["'self'".to_string()].into_iter().chain(desktop).chain(apps::near_window(host)).chain(opener).collect();
    format!("frame-ancestors {}", list.join(" "))
}

/// A path as a `Location` on the same host: `//x` would name another one.
fn local(path: &str) -> String {
    format!("/{}", path.trim_start_matches(['/', '\\']))
}

/// The app's service worker, with [`WORKER_JS`] first.
fn with_worker(mut r: Reply, req: &Request) -> Reply {
    use crate::http::Body;
    if req.header("service-worker") != Some("script") || r.status != crate::http::OK || !r.content_type.starts_with("text/javascript") {
        return r;
    }
    let mut b = WORKER_JS.as_bytes().to_vec();
    r.body = match r.body {
        Body::Bytes(own) => Body::Bytes([b, own].concat()),
        Body::File(mut f, _) => match std::io::Read::read_to_end(&mut f, &mut b) {
            Ok(_) => Body::Bytes(b),
            Err(_) => return Reply::error("io", "the file could not be read"),
        },
        other => other,
    };
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(method: &str, headers: &[(&str, &str)]) -> Request {
        Request { method: method.into(), path: "/".into(), query: String::new(), headers: headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(), rest: Vec::new() }
    }

    #[test]
    fn a_ticket_is_good_once_and_for_a_while() {
        let t = Enters::default();
        let e = Enter { uid: "sam".into(), app: "cal".into(), cookie: ".x".into() };
        let one = t.mint(e.clone(), 100, 2, 1000).unwrap();
        assert_eq!(t.spend(&one, 1050), Some(e.clone()));
        assert_eq!(t.spend(&one, 1050), None);
        let late = t.mint(e.clone(), 100, 2, 1000).unwrap();
        assert_eq!(t.spend(&late, 1100), None);
        let (first, _, _) = (t.mint(e.clone(), 100, 2, 1000).unwrap(), t.mint(e.clone(), 100, 2, 1000).unwrap(), t.mint(e, 100, 2, 1000).unwrap());
        assert_eq!(t.spend(&first, 1001), None, "the oldest goes past the cap");
    }

    #[test]
    fn only_a_page_of_the_address_itself_may_ask() {
        let h = "cal--sam.localhost:9";
        let own = "http://cal--sam.localhost:9";
        assert!(own_page(&req("GET", &[]), h) && own_page(&req("POST", &[("origin", own), ("sec-fetch-site", "same-origin")]), h));
        // The desktop opens the page in its frame.
        assert!(own_page(&req("GET", &[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "navigate")]), h));
        // Another app's picture, script, form, or opaque page.
        assert!(!own_page(&req("GET", &[("sec-fetch-site", "same-site"), ("sec-fetch-mode", "no-cors")]), h));
        assert!(!own_page(&req("GET", &[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "no-cors")]), h));
        assert!(!own_page(&req("POST", &[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "navigate")]), h));
        for o in ["null", "http://notes--sam.localhost:9", "http://localhost:9", "https://evil.example"] {
            assert!(!own_page(&req("POST", &[("origin", o)]), h), "{o}");
        }
    }

    #[test]
    fn the_ticket_leaves_the_address_and_the_rest_stays() {
        assert_eq!(without_ticket("bos-enter=a.b&bos-app=cal"), "bos-app=cal");
        assert_eq!(without_ticket("bos-in=1&bos-enter=a.b&bos-app=cal"), "bos-in=1&bos-app=cal");
        assert_eq!(without_ticket("bos-enter=a.b"), "");
        assert_eq!(local("//evil.example/x"), "/evil.example/x");
        assert_eq!(local("/ui/index.html"), "/ui/index.html");
    }

    #[test]
    fn the_link_frames_are_the_far_desktop_and_the_near_window() {
        let f = link_framers("peer-pabcdefghijk--cal--sam.localhost:9", Some("http://tauri.localhost".into()));
        assert_eq!(f, "frame-ancestors 'self' http://peer-pabcdefghijk.localhost:9 http://localhost:9 http://127.0.0.1:9 http://tauri.localhost");
        let f = link_framers("peer-pabcdefghijk--cal--sam.os.example.com", None);
        assert_eq!(f, "frame-ancestors 'self' https://peer-pabcdefghijk.os.example.com https://os.example.com");
    }
}
