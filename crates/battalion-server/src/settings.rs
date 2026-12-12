// SPDX-License-Identifier: MPL-2.0
//! WEB-2: the gateway's settings, the os.json `web` section. Every number of the gateway is here, named, with its default
//! (`tests/limits_guard.rs` fails on a bare number anywhere else in `src`).

use serde::{Deserialize, Serialize};
use std::net::{SocketAddr, ToSocketAddrs};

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
    /// Random bytes in a session id (and in a first-run setup token).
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
    /// How often an open socket checks its person is still in the registry with the same rights (removed: the socket closes).
    pub revalidate_ms: u64,
    /// How long a redirect sign-in (`/v1/auth/<provider>/start` to `.../callback`) may take.
    pub auth_state_ms: u64,
    /// Addresses of proxies whose `X-Forwarded-For` names the client (doc 3.4). Empty: the socket's address is the client's.
    pub trusted_proxies: Vec<String>,
    /// First run (doc 3.5): on a home whose owner has no sign-in method, write a one-time setup token and wait for it.
    pub first_run_setup: bool,
    // ---- WEB-5: app pages (doc 1.4, 9.2) ----
    /// Where app pages are served: `subdomain` (each (user, app) its own origin `<app>--<uid>.<host>`: browser storage kept apart,
    /// the session cookie never sent there; needs a wildcard DNS name, or `*.localhost` on this PC), `sandbox` (under
    /// `<host>/apps/<uid>/<app>/` in an opaque-origin iframe: no browser storage, an app that declares `ui.storage` is refused with
    /// a message), or `auto` (subdomain when the shell's host is a loopback name, else sandbox until the wildcard DNS exists).
    pub app_origins: String,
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
            first_run_setup: false,
            app_origins: "auto".into(),
        }
        // limits:end
    }
}

impl WebSettings {
    pub fn load(paths: &battalion_host::Paths) -> WebSettings {
        battalion_app_api::settings::section(&paths.os_json(), "web")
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
