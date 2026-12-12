// SPDX-License-Identifier: MPL-2.0
//! UNIFY-WEB-1: "Browser access". The desktop serves the browser version of ITSELF: the same gateway as `bos-server`
//! ([`battalion_server::Gateway`]: `/v1/ws`, `/v1/call`, `/v1/login`, `/v1/lock`, `/v1/unlock`, `/v1/upload`, `/v1/files`) started in
//! this process over the desktop's own [`ShellApi`], so a browser on another device signs in to the same home, apps and Files the
//! screen shows. No second implementation: this module only decides where the gateway listens and starts or stops it.
//!
//! The setting is os.json `browserAccess` ([`BrowserAccessSettings`]): off by default; on, it listens on `port` (default
//! [`DEFAULT_PORT`]) on 127.0.0.1, or on every address with `lan`. Sign-in is always required (login must be on in this home), with
//! the gateway's CSRF, origin and per-session lock rules unchanged, and the desktop's own screen lock is kept
//! ([`battalion_server::Gateway::start_in_host`]). The gateway's limits are os.json `web` as on a server.
//!
//! Who may change it: a person with `os.settings`, at the desktop only (`os_browser_access_set` refuses a browser).

use battalion_host::shell::{ShellApi, ShellError};
use battalion_server::{Gateway, Options, WebSettings};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::{IpAddr, UdpSocket};
use std::sync::{Arc, Mutex};

/// The os.json section.
pub const SECTION: &str = "browserAccess";
/// The port browser access listens on unless the person picks another.
pub const DEFAULT_PORT: u16 = 8812;
/// The folder of the browser shell (`vite build --mode web`) beside the program, when `root` names none.
pub const WEB_DIR: &str = "web";
/// UNIFY-WEB-2: where `vite build --mode web` writes the browser shell, under this crate (a dev run's fallback, debug builds only).
pub const DEV_WEB_DIR: &str = "ui/dist-web";
/// An address of the documentation range (RFC 5737): a UDP "connect" to it sends nothing and only asks the system which local
/// address faces the network, the address to show for LAN access.
const ROUTE_PROBE: &str = "192.0.2.1:9";

/// os.json `browserAccess`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrowserAccessSettings {
    /// Serve the browser version. Off by default.
    pub enabled: bool,
    /// The port it listens on.
    pub port: u16,
    /// Listen on every address (other devices on this network) instead of 127.0.0.1 only.
    pub lan: bool,
    /// The browser shell's folder (relative to the home). Empty: [`WEB_DIR`] beside the program, if it is there.
    pub root: String,
}

impl Default for BrowserAccessSettings {
    fn default() -> Self {
        BrowserAccessSettings { enabled: false, port: DEFAULT_PORT, lan: false, root: String::new() }
    }
}

impl BrowserAccessSettings {
    pub fn load(paths: &battalion_host::Paths) -> BrowserAccessSettings {
        battalion_app_api::settings::section(&paths.os_json(), SECTION)
    }

    /// Write the section into os.json (the other sections stay).
    pub fn save(&self, paths: &battalion_host::Paths) -> Result<(), String> {
        let file = paths.os_json();
        let mut doc: Value = battalion_host::store::read_json(&file).map_err(|e| e.to_string())?.unwrap_or_else(|| json!({}));
        let root = doc.as_object_mut().ok_or("os.json is not an object")?;
        root.insert(SECTION.into(), serde_json::to_value(self).map_err(|e| e.to_string())?);
        battalion_host::store::write_json(&file, &doc).map_err(|e| e.to_string())
    }
}

/// The running gateway and what it was started with.
struct Running {
    gateway: Gateway,
    settings: BrowserAccessSettings,
}

/// Browser access of one desktop: at most one gateway at a time.
#[derive(Default)]
pub struct BrowserAccess {
    running: Mutex<Option<Running>>,
    /// Why the last start failed (shown in Settings), cleared by the next start or stop.
    error: Mutex<Option<String>>,
}

/// The desktop's one browser access (the shell hook's).
pub fn global() -> &'static BrowserAccess {
    static ACCESS: std::sync::OnceLock<BrowserAccess> = std::sync::OnceLock::new();
    ACCESS.get_or_init(BrowserAccess::default)
}

impl BrowserAccess {
    /// Serve as `s` says: the running gateway (if any) stops first, then, when `s.enabled`, a new one starts. Refused
    /// (`login_off`) while login is off in this home: browser access always requires sign-in.
    pub fn apply(&self, shell: &Arc<ShellApi>, s: &BrowserAccessSettings) -> Result<(), ShellError> {
        let mut running = self.running.lock().unwrap_or_else(|p| p.into_inner());
        // Stop first: the new one may want the same port.
        drop(running.take());
        let out = if s.enabled { start(shell, s).map(|gateway| *running = Some(Running { gateway, settings: s.clone() })) } else { Ok(()) };
        *self.error.lock().unwrap_or_else(|p| p.into_inner()) = out.as_ref().err().map(|e| e.message.clone());
        out
    }

    /// The address it listens on, while it runs.
    pub fn addr(&self) -> Option<std::net::SocketAddr> {
        self.running.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|r| r.gateway.addr())
    }

    /// What Settings shows: the saved choice, whether it is serving and the addresses to open.
    pub fn state(&self, shell: &ShellApi) -> Value {
        let paths = &shell.core.paths;
        let saved = BrowserAccessSettings::load(paths);
        let running = self.running.lock().unwrap_or_else(|p| p.into_inner());
        let (serving, urls) = match running.as_ref() {
            Some(r) => (true, urls_of(r.gateway.addr().port(), r.settings.lan)),
            None => (false, Vec::new()),
        };
        json!({
            "enabled": saved.enabled,
            "port": saved.port,
            "lan": saved.lan,
            "running": serving,
            "url": urls.first(),
            "urls": urls,
            "loginOn": battalion_server::login_on(paths),
            "webShell": !web_root(&saved).is_empty(),
            "error": *self.error.lock().unwrap_or_else(|p| p.into_inner()),
            "defaultPort": DEFAULT_PORT,
        })
    }

    /// `os_browser_access_get` / `_set` (the shell hook). `set` takes any of `enabled`, `port`, `lan`; the choice is saved only when
    /// it starts (a failed start keeps the previous choice serving).
    pub fn call(&self, api: &ShellApi, op: &str, args: &Value) -> Result<Value, ShellError> {
        match op {
            "get" => Ok(self.state(api)),
            "set" => {
                let shell = api.arc().ok_or_else(|| ShellError::new("failed", "the shell is stopping"))?;
                let before = BrowserAccessSettings::load(&api.core.paths);
                let next = patched(&before, args)?;
                if let Err(e) = self.apply(&shell, &next) {
                    // Back to what was serving (the error stays the one shown).
                    if before.enabled {
                        let _ = self.apply(&shell, &before);
                        *self.error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e.message.clone());
                    }
                    return Err(e);
                }
                next.save(&api.core.paths).map_err(|e| ShellError::new("io", format!("browser access is on but os.json was not written: {e}")))?;
                Ok(self.state(api))
            }
            other => Err(ShellError::new("bad_request", format!("browser access has no '{other}'"))),
        }
    }
}

/// `before` with the fields of `args` that are present.
fn patched(before: &BrowserAccessSettings, args: &Value) -> Result<BrowserAccessSettings, ShellError> {
    let bad = |what: &str| ShellError::new("bad_args", what.to_string());
    let mut s = before.clone();
    if let Some(v) = args.get("enabled").filter(|v| !v.is_null()) {
        s.enabled = v.as_bool().ok_or_else(|| bad("enabled is true or false"))?;
    }
    if let Some(v) = args.get("lan").filter(|v| !v.is_null()) {
        s.lan = v.as_bool().ok_or_else(|| bad("lan is true or false"))?;
    }
    if let Some(v) = args.get("port").filter(|v| !v.is_null()) {
        s.port = v.as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0).ok_or_else(|| bad("port is a number from 1 to 65535"))?;
    }
    Ok(s)
}

/// Start the gateway for `s` over `shell`.
fn start(shell: &Arc<ShellApi>, s: &BrowserAccessSettings) -> Result<Gateway, ShellError> {
    let paths = &shell.core.paths;
    if !battalion_server::login_on(paths) {
        return Err(ShellError::new("login_off", "browser access needs sign-in: turn login on and give the owner a password (Settings > Users) first"));
    }
    let mut web = WebSettings::load(paths);
    web.listen = format!("{}:{}", if s.lan { "0.0.0.0" } else { "127.0.0.1" }, s.port);
    web.root = web_root(s);
    if s.lan {
        // Other devices name this PC by its address or its name: the gateway answers only the Hosts it knows.
        for h in lan_hosts() {
            if !web.allowed_hosts.iter().any(|a| a.eq_ignore_ascii_case(&h)) {
                web.allowed_hosts.push(h);
            }
        }
        // Plain HTTP on the LAN (TLS is not part of browser access): a `Secure` cookie would never be sent back, so `auto`
        // (Secure unless loopback) would make sign-in impossible. `always` is kept when the person set it (behind their own TLS).
        if web.cookie_secure == "auto" {
            web.cookie_secure = "never".into();
        }
    }
    Gateway::start_in_host(shell.clone(), web, Options { sign_in: true, ..Options::default() }).map_err(|e| {
        let code = if e.kind() == std::io::ErrorKind::AddrInUse { "port_in_use" } else { "failed" };
        ShellError::new(code, format!("browser access could not listen on port {}: {e}", s.port))
    })
}

/// The browser shell's folder: `s.root`, else [`WEB_DIR`] beside the program when it holds an `index.html` (UNIFY-WEB-2: the MSI
/// lays `ui/dist-web` down there, `packaging/tauri.msi.conf.json` `bundle.resources`), else, in a debug build (a dev run from the
/// repository), this crate's `ui/dist-web` (`scripts/ui-dist.*` builds it). Empty: none (the `/v1` routes still serve; `/`
/// answers not found).
pub fn web_root(s: &BrowserAccessSettings) -> String {
    if !s.root.trim().is_empty() {
        return s.root.clone();
    }
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(WEB_DIR)));
    let dev = cfg!(debug_assertions).then(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(DEV_WEB_DIR));
    [beside, dev].into_iter().flatten().find(|d| d.join("index.html").is_file()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The addresses to open: this PC's network address first with LAN, then the loopback one.
fn urls_of(port: u16, lan: bool) -> Vec<String> {
    let mut out = Vec::new();
    if lan {
        if let Some(ip) = lan_ip() {
            out.push(format!("http://{ip}:{port}/"));
        }
    }
    out.push(format!("http://127.0.0.1:{port}/"));
    out
}

/// The local address that faces the network (no packet is sent), if there is one.
fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect(ROUTE_PROBE).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// The Host names a device on the LAN may use: this PC's address and its name.
fn lan_hosts() -> Vec<String> {
    let mut out: Vec<String> = lan_ip().map(|ip| ip.to_string()).into_iter().collect();
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(n) = std::env::var(var) {
            let n = n.trim().to_ascii_lowercase();
            if !n.is_empty() && !out.contains(&n) {
                out.push(n);
            }
        }
    }
    out
}

/// At the desktop's start: serve as os.json says (a failure is logged and shown in Settings; the desktop starts either way).
pub fn start_saved(shell: &Arc<ShellApi>) {
    let s = BrowserAccessSettings::load(&shell.core.paths);
    if !s.enabled {
        return;
    }
    match global().apply(shell, &s) {
        Ok(()) => battalion_host::oslog::line(format!("browser access: serving on port {}{}", s.port, if s.lan { " (LAN)" } else { "" })),
        Err(e) => battalion_host::oslog::line(format!("browser access: not started: {}", e.message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_on_the_default_port_and_loopback() {
        let s = BrowserAccessSettings::default();
        assert_eq!((s.enabled, s.port, s.lan), (false, DEFAULT_PORT, false));
    }

    #[test]
    fn a_patch_changes_only_what_it_names_and_refuses_a_bad_port() {
        let before = BrowserAccessSettings::default();
        let s = patched(&before, &json!({"enabled": true})).unwrap();
        assert_eq!((s.enabled, s.port, s.lan), (true, DEFAULT_PORT, false));
        assert_eq!(patched(&before, &json!({"port": 0})).unwrap_err().code, "bad_args");
        assert_eq!(patched(&before, &json!({"port": 70000})).unwrap_err().code, "bad_args");
        assert_eq!(patched(&before, &json!({"lan": "yes"})).unwrap_err().code, "bad_args");
        assert_eq!(patched(&before, &json!({"port": 9000, "lan": true})).unwrap().port, 9000);
    }

    #[test]
    fn the_loopback_url_is_always_listed_last() {
        assert_eq!(urls_of(8812, false), vec!["http://127.0.0.1:8812/".to_string()]);
        assert_eq!(urls_of(8812, true).last().unwrap(), "http://127.0.0.1:8812/");
    }
}
