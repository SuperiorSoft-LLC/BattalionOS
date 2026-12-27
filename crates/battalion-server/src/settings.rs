// SPDX-License-Identifier: MPL-2.0
//! WEB-2: the gateway's settings, the os.json `web` section. Every number of the gateway is here, named, with its default
//! (`tests/limits_guard.rs` fails on a bare number anywhere else in `src`).

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};

/// os.json `web`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebSettings {
    /// Where the gateway listens. Loopback by default; anything else is refused while login is off ([`check_listen`]).
    pub listen: String,
    /// The folder of static files served at `/` (the shell bundle, WEB-4). Relative to the home. Empty: no static files.
    pub root: String,
    /// Host names a request may name besides the loopback ones (`localhost`, `127.0.0.1`, `[::1]`): the server's public name.
    pub allowed_hosts: Vec<String>,
    /// How many connections are served at once (a WebSocket counts); one more is answered `busy`.
    pub max_connections: usize,
    /// The largest request head (request line and headers), bytes.
    pub max_header_bytes: usize,
    /// The most headers one request may carry.
    pub max_headers: usize,
    /// The largest request body (`POST /v1/call`), bytes.
    pub max_body_bytes: usize,
    /// The largest WebSocket message (and frame), bytes.
    pub max_frame_bytes: usize,
    /// How many calls one WebSocket runs at once; one more is answered `busy`.
    pub max_calls_per_connection: usize,
    /// How long the gateway waits for a request's head and body.
    pub read_timeout_ms: u64,
    /// PROC-CALL-1: how long an app's process part may be silent while a page waits for it through the gateway: before its answer
    /// begins, and between two parts of a streamed one. A browser that goes away ends the call at once, whatever this says.
    pub proc_call_ms: u64,
    /// PROC-CALL-1: how many requests and sockets to process parts one person has open at once; one more is answered `busy`. Never
    /// more than half of `maxConnections`, so one person's slow calls cannot take the server from the others.
    pub proc_max_per_person: usize,
    /// How many shell sockets (`/v1/ws`, one per open browser tab) one person has at once, over all their sessions; one more is
    /// answered `busy`. Never more than a quarter of `maxConnections`, so with `procMaxPerPerson` (at most half) one person
    /// always leaves connections for the others.
    pub ws_max_per_person: usize,
    /// SEC-REVIEW-2: how many downloads, uploads and shell calls (`/v1/files`, `/v1/upload`, `/v1/call`) one person has open at once,
    /// over all their sessions; one more is answered `busy`. Never more than an eighth of `maxConnections`: with `wsMaxPerPerson` (a
    /// quarter) and `procMaxPerPerson` (half) one person always leaves connections for the others.
    pub requests_max_per_person: usize,
    /// SEC-REVIEW-2: how many requests one address has unfinished at once before anyone signed in: a head still coming, or the body of
    /// a sign-in, an unlock, the first-run setup or a pairing until it is answered. One more is answered `busy`. Never more than half of
    /// `maxConnections`.
    pub unsigned_max_per_address: usize,
    /// SEC-REVIEW-2: the largest body of those routes, bytes. All of it must come within `readTimeoutMs`.
    pub unsigned_max_body_bytes: usize,
    /// How long a write may block before the peer is taken as gone.
    pub write_timeout_ms: u64,
    /// How often a WebSocket looks for new events and finished calls (the longest an event waits to be sent).
    pub poll_ms: u64,
    /// How often a WebSocket pings its peer (a dead peer is found by the failed write).
    pub ping_ms: u64,
    // ---- WEB-3: web sign-in (doc 3.3, 3.5) ----
    /// The origins (`https://os.example`) a browser page may sign in, post and open the socket from. Empty: the origin must be
    /// this server's own host (before the first-run setup records the first entry).
    pub public_origins: Vec<String>,
    /// `Secure` on the session cookie: `auto` (unless the host is a loopback name), `always` or `never`.
    pub cookie_secure: String,
    /// A session ends after this long without a request.
    pub session_idle_ms: u64,
    /// A session ends this long after its sign-in, however busy.
    pub session_max_ms: u64,
    /// The most sessions kept; a sign-in past it ends the least recently used one.
    pub max_sessions: usize,
    /// Random bytes in a session id.
    pub token_bytes: usize,
    /// Failed sign-ins one (client address, user) may make per `loginWindowMs` before it waits.
    pub login_max_per_min: u32,
    /// The window `loginMaxPerMin` counts in.
    pub login_window_ms: u64,
    /// The first wait after the limit; it doubles with each further failure, up to `loginBackoffMaxMs`.
    pub login_backoff_ms: u64,
    pub login_backoff_max_ms: u64,
    /// The most (client address, user) pairs the limiter tracks; the oldest is forgotten past it.
    pub login_track_max: usize,
    /// How often the sessions with an open connection are checked: one that ended, or whose person was removed, has its
    /// connections closed (a sign-out closes them at once).
    pub revalidate_ms: u64,
    /// How long a redirect sign-in (`/v1/auth/<provider>/start` to `.../callback`) may take.
    pub auth_state_ms: u64,
    /// Addresses of proxies whose `X-Forwarded-For` names the client (doc 3.4). Empty: the socket's address is the client's.
    pub trusted_proxies: Vec<String>,
    /// SEC-FRONT-ADDRESS: a file that names more of them, one exact address a line, read again at each request: a front in a container
    /// gets another address when it is started again or replaced. Missing or empty: it adds nobody. `bos-server` takes it from
    /// [`TRUSTED_PROXIES_FILE`] too. Whoever can write it decides who a visitor is: it must belong to root.
    pub trusted_proxies_file: String,
    /// First run (doc 3.5): on a home whose owner has no sign-in method, wait for the first person to create the account.
    pub first_run_setup: bool,
    // ---- WEB-5: app pages (doc 1.4, 9.2) ----
    /// Where app pages are served: `subdomain` (each (user, app) its own origin `<app>--<uid>.<host>`: browser storage kept apart,
    /// the session cookie never sent there; needs a wildcard DNS name, or `*.localhost` on this PC), `sandbox` (under
    /// `<host>/apps/<uid>/<app>/` in an opaque-origin iframe: no browser storage, an app that declares `ui.storage` is refused with
    /// a message), or `auto` (subdomain when the shell's host is a loopback name, else sandbox until the wildcard DNS exists).
    pub app_origins: String,
    /// REMOTE-APPS-1: a paired computer's apps, opened here through the link, each have an address of their own too
    /// (`peer-<id>--<app>--<uid>.<host>`, [`crate::apphost`]). Off: they are `sandbox` pages below a path, as before (no browser storage, no
    /// cookies, no addresses that start with `/`).
    pub link_app_hosts: bool,
}

impl Default for WebSettings {
    fn default() -> Self {
        // limits:begin
        WebSettings {
            listen: "127.0.0.1:8080".into(),
            root: String::new(),
            allowed_hosts: Vec::new(),
            max_connections: 64,
            max_header_bytes: 16 * 1024,
            max_headers: 64,
            max_body_bytes: 4 * 1024 * 1024,
            max_frame_bytes: 4 * 1024 * 1024,
            max_calls_per_connection: 8,
            read_timeout_ms: 10_000,
            proc_call_ms: 10 * 60 * 1000,
            proc_max_per_person: 32,
            ws_max_per_person: 16,
            requests_max_per_person: 8,
            unsigned_max_per_address: 16,
            unsigned_max_body_bytes: 16 * 1024,
            write_timeout_ms: 10_000,
            poll_ms: 50,
            ping_ms: 30_000,
            public_origins: Vec::new(),
            cookie_secure: "auto".into(),
            session_idle_ms: 12 * 60 * 60 * 1000,
            session_max_ms: 7 * 24 * 60 * 60 * 1000,
            max_sessions: 1024,
            token_bytes: 32,
            login_max_per_min: 5,
            login_window_ms: 60_000,
            login_backoff_ms: 1_000,
            login_backoff_max_ms: 15 * 60 * 1000,
            login_track_max: 4096,
            revalidate_ms: 1_000,
            auth_state_ms: 10 * 60 * 1000,
            trusted_proxies: Vec::new(),
            trusted_proxies_file: String::new(),
            first_run_setup: false,
            app_origins: "auto".into(),
            link_app_hosts: true,
        }
        // limits:end
    }
}

/// The environment variable that replaces os.json `web.trustedProxiesFile` for this start (the unit install.sh writes sets it).
pub const TRUSTED_PROXIES_FILE: &str = "BOS_TRUSTED_PROXIES_FILE";

impl WebSettings {
    /// The proxies trusted now: `web.trustedProxies` and the lines of `web.trustedProxiesFile`. Exact addresses only: a range, a name
    /// or anything else that is not one address is nobody.
    pub(crate) fn proxies_now(&self) -> Vec<IpAddr> {
        let file = self.trusted_proxies_file.trim();
        let more = if file.is_empty() { String::new() } else { std::fs::read_to_string(file).unwrap_or_default() };
        self.trusted_proxies.iter().map(String::as_str).chain(more.lines()).filter_map(|a| a.trim().parse::<IpAddr>().ok()).map(|a| a.to_canonical()).collect()
    }

    pub fn load(paths: &battalion_host::Paths) -> WebSettings {
        battalion_app_api::settings::section(&paths.os_json(), "web")
    }

    /// The shell sockets one person may have open: `web.wsMaxPerPerson`, and never more than a quarter of the connections.
    pub(crate) fn ws_per_person(&self) -> usize {
        self.ws_max_per_person.min(self.max_connections / 4).max(1)
    }

    /// The files and shell calls one person may have under way: `web.requestsMaxPerPerson`, and never more than an eighth of the
    /// connections.
    pub(crate) fn requests_per_person(&self) -> usize {
        self.requests_max_per_person.min(self.max_connections / 8).max(1)
    }

    /// The unfinished requests one address may have before a sign-in: `web.unsignedMaxPerAddress`, and never more than half of the
    /// connections.
    pub(crate) fn unsigned_per_address(&self) -> usize {
        self.unsigned_max_per_address.min(self.max_connections / 2).max(1)
    }
}

/// Where to listen, if this start may: an address that is not loopback is refused while login is off, because a request would
/// act as the signed-in owner with no sign-in at all (web sign-in is WEB-3). A name is resolved; every address it names must be
/// loopback.
pub fn check_listen(listen: &str, login_on: bool) -> Result<SocketAddr, String> {
    let addrs: Vec<SocketAddr> = listen.to_socket_addrs().map_err(|e| format!("web.listen '{listen}' is not an address: {e}"))?.collect();
    let first = *addrs.first().ok_or_else(|| format!("web.listen '{listen}' names no address"))?;
    if !login_on && addrs.iter().any(|a| !a.ip().is_loopback()) {
        return Err(format!(
            "web.listen '{listen}' is not a loopback address, and login is off: anyone who reaches it would act as the owner. Turn login on, or listen on 127.0.0.1"
        ));
    }
    Ok(first)
}

/// Is login on in this home? A registry that does not read signs the owner in at start ([`battalion_host::auth::start`]), so it
/// counts as off here: the stricter answer for [`check_listen`].
pub fn login_on(paths: &battalion_host::Paths) -> bool {
    battalion_host::userreg::load_users(&paths.system()).map(|u| u.login.enabled).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loopback_listen_is_always_allowed_and_another_only_with_login_on() {
        assert!(check_listen("127.0.0.1:0", false).is_ok());
        assert!(check_listen("[::1]:0", false).is_ok());
        let e = check_listen("0.0.0.0:0", false).unwrap_err();
        assert!(e.contains("login is off"), "{e}");
        assert!(check_listen("0.0.0.0:0", true).is_ok());
        assert!(check_listen("not an address", false).is_err());
    }

    #[test]
    fn one_persons_sockets_never_fill_the_server() {
        let n = |max_connections, ws_max_per_person| WebSettings { max_connections, ws_max_per_person, ..WebSettings::default() }.ws_per_person();
        assert_eq!((n(64, 16), n(64, 5), n(64, 1000), n(8, 16), n(2, 16), n(64, 0)), (16, 5, 16, 2, 1, 1));
    }

    #[test]
    fn one_persons_shares_together_never_fill_the_server() {
        for max_connections in [8, 64, 1000] {
            let all = usize::MAX;
            let s = WebSettings { max_connections, ws_max_per_person: all, proc_max_per_person: all, requests_max_per_person: all, unsigned_max_per_address: all, ..WebSettings::default() };
            assert!(s.ws_per_person() + s.requests_per_person() + crate::procproxy::per_person(&s) < max_connections, "{max_connections}");
            assert!(s.unsigned_per_address() < max_connections);
        }
        let d = WebSettings::default();
        assert_eq!((d.requests_per_person(), d.unsigned_per_address()), (8, 16));
    }

    #[test]
    fn the_settings_read_from_os_json_with_defaults_for_the_rest() {
        let d = tempfile::tempdir().unwrap();
        let paths = battalion_host::Paths::new(d.path().join("os"));
        paths.ensure().unwrap();
        assert_eq!(WebSettings::load(&paths), WebSettings::default());
        std::fs::write(paths.os_json(), r#"{"web": {"listen": "127.0.0.1:0", "maxConnections": 2}}"#).unwrap();
        let s = WebSettings::load(&paths);
        assert_eq!((s.listen.as_str(), s.max_connections, s.poll_ms), ("127.0.0.1:0", 2, WebSettings::default().poll_ms));
    }
}
