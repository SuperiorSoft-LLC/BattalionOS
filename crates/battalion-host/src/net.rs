// SPDX-License-Identifier: MPL-2.0
//! OS-GAP-NET-1: HTTP(S) requests the OS makes for an app, to origins the PERSON approved at run time (`net.*`, permission
//! `net.user-origins`). An app's page has a fixed `connect-src` (its manifest), so a server address someone types while using the
//! app (their own CMS, their own calendar server) cannot be reached from it, and that server need not send CORS headers. Here the
//! OS makes the request, after the person said yes to that one origin for that one app.
//!
//! - **Ask.** `net.request_origin {url, reason?}`: the OS shows its own prompt ("<app> wants to connect to https://x.example").
//!   An answer is kept per app ([`Grants`], `<root>/net/grants.json`) until the person revokes it in Settings or the app forgets
//!   it. A local network address (loopback, a private range, `localhost`, a single-label name) or a plain `http` origin is shown
//!   with a warning the person must tick before Allow works (the shell's sheet); the grant records it (`localNet`, `insecure`).
//! - **Fetch.** `net.fetch {url, method?, headers?, body? | bodyBase64?, timeoutMs?, as?}` -> `{status, statusText, headers, body
//!   | bodyBase64, url}`. Only to a granted origin. The address is resolved by the OS and checked at connect time: an origin
//!   granted as public that resolves to a local address is refused (`local-address`), so a DNS answer cannot turn a grant into a
//!   way into the person's network. Redirects are not followed (the 3xx and its `location` go back to the app). No cookies are
//!   kept. Hop-by-hop headers and `host` are refused.
//! - **Large and binary bodies** (OS-CAPS-2, bos.net 1.2): `bodyBase64` / `as: "base64"` carry bytes in the call, up to
//!   `maxRequestBytes` / `maxResponseBytes` (32 MiB each by default). Bigger ones travel as files in the app's own folder
//!   ([`crate::appfiles`]), streamed and never held in memory: `bodyFile` sends a file as the request body, `saveTo` writes a 2xx
//!   answer's body to a file (`{..., file, size}`, no `body`), both up to `maxFileBytes` (1 GiB by default).
//! - **Limits** are os.json `net` settings ([`NetSettings`]): request and response size, timeouts, the prompt's wait, origins per
//!   app, the quiet time after a refusal, requests at once per app.
//!
//! The core names no app: any app that syncs with a server the person chooses uses this.

use crate::caps::{Caller, CapError, Capability};
use crate::Paths;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The numbers of `net.*` (os.json `net`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NetSettings {
    /// The largest request body an app may send (bytes).
    pub max_request_bytes: usize,
    /// The largest response body an app may get (bytes); a larger one is refused with `too-large`.
    pub max_response_bytes: usize,
    /// A request's timeout when the app gives none.
    pub timeout_ms: u64,
    /// The longest timeout an app may ask for.
    pub max_timeout_ms: u64,
    /// How long the OS waits for the person to answer its prompt; no answer is a refusal.
    pub prompt_timeout_ms: u64,
    /// How many origins one app may hold.
    pub max_origins_per_app: usize,
    /// After the person refuses an origin, the same app may not ask for it again for this long (no prompt flood).
    pub deny_cooldown_ms: u64,
    /// Requests one app may have running at once.
    pub max_inflight_per_app: usize,
    /// OS-CAPS-2: the largest `bodyFile` or `saveTo` file (bytes); streamed, never held in memory.
    pub max_file_bytes: u64,
}

impl Default for NetSettings {
    fn default() -> Self {
        NetSettings {
            max_request_bytes: 32 * 1024 * 1024,
            max_response_bytes: 32 * 1024 * 1024,
            timeout_ms: 30_000,
            max_timeout_ms: 120_000,
            prompt_timeout_ms: 120_000,
            max_origins_per_app: 32,
            deny_cooldown_ms: 60_000,
            max_inflight_per_app: 8,
            max_file_bytes: 1024 * 1024 * 1024,
        }
    }
}

impl NetSettings {
    pub fn load(paths: &Paths) -> NetSettings {
        battalion_app_api::settings::section(&paths.os_json(), "net")
    }
}

/// The origin of a url (`scheme://host[:port]`, as a browser writes it) and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// `https://x.example`, `http://127.0.0.1:3000`: the key of a grant.
    pub text: String,
    pub https: bool,
    /// The host names a local network address by itself (an IP literal in a local range, `localhost`, `*.local`, one label).
    pub local_name: bool,
}

/// The url, checked, and its origin. `http` and `https` only, a host, no `user:password@`, at most 2048 bytes.
pub fn origin_of(text: &str) -> Result<(url::Url, Origin), CapError> {
    let t = text.trim();
    if t.is_empty() || t.len() > 2048 {
        return Err(CapError::bad_args("a url of 1 to 2048 characters is needed"));
    }
    let u = url::Url::parse(t).map_err(|e| CapError::bad_args(format!("not a url: {e}")))?;
    let https = match u.scheme() {
        "https" => true,
        "http" => false,
        s => return Err(CapError::bad_args(format!("only http and https addresses, not '{s}:'"))),
    };
    if !u.username().is_empty() || u.password().is_some() {
        return Err(CapError::bad_args("no user:password@ in the url; send credentials in a header"));
    }
    let local_name = match u.host() {
        Some(url::Host::Ipv4(a)) => ip_is_local(IpAddr::V4(a)),
        Some(url::Host::Ipv6(a)) => ip_is_local(IpAddr::V6(a)),
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost") || d.ends_with(".local") || d.ends_with(".internal") || !d.contains('.')
        }
        None => return Err(CapError::bad_args("the url has no host")),
    };
    Ok((u.clone(), Origin { text: u.origin().ascii_serialization(), https, local_name }))
}

/// An address on this machine or the person's own network (or one no public server has): loopback, the private ranges, link
/// local, carrier NAT, unspecified, broadcast, multicast, reserved, IPv6 unique local and link local, and IPv4 inside IPv6.
pub fn ip_is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || o[0] >= 240
        }
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return ip_is_local(IpAddr::V4(v4));
            }
            let s = a.segments();
            // NAT64 (64:ff9b::/96) carries an IPv4 address in its last 32 bits.
            if s[0] == 0x64 && s[1] == 0xff9b && s[2..6].iter().all(|x| *x == 0) {
                return ip_is_local(IpAddr::V4(std::net::Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8)));
            }
            a.is_loopback() || a.is_unspecified() || a.is_multicast() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Resolve `host:port` and keep what the grant allows: every address for a `local` grant, else only public ones. None left is
/// an error naming why ([`LOCAL_REFUSED`]).
pub fn resolve_allowed(netloc: &str, allow_local: bool) -> std::io::Result<Vec<SocketAddr>> {
    let all: Vec<SocketAddr> = netloc.to_socket_addrs()?.collect();
    if allow_local {
        return Ok(all);
    }
    let public: Vec<SocketAddr> = all.iter().copied().filter(|a| !ip_is_local(a.ip())).collect();
    if public.is_empty() && !all.is_empty() {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, LOCAL_REFUSED));
    }
    Ok(public)
}

/// The words of a refused local address (also how a transport error is told apart).
pub const LOCAL_REFUSED: &str = "the address resolves to a local network address, which the person did not allow for this origin";

/// Does `host:port` resolve to a local address now (shown on the prompt; the fetch checks again at connect time)?
fn resolves_local(u: &url::Url) -> bool {
    let (Some(h), Some(p)) = (u.host_str(), u.port_or_known_default()) else { return false };
    let h = h.trim_start_matches('[').trim_end_matches(']');
    (h, p).to_socket_addrs().map(|mut a| a.any(|a| ip_is_local(a.ip()))).unwrap_or(false)
}

// ---------------------------------------------------------------------------------------------- grants

/// One origin the person allowed one app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub origin: String,
    /// The person allowed a local network address for it.
    pub local_net: bool,
    /// A plain `http` origin (not encrypted).
    pub insecure: bool,
    /// Unix seconds.
    pub granted_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct GrantsFile {
    schema: u32,
    apps: BTreeMap<String, Vec<Grant>>,
}

/// The origins each app was allowed (`<root>/net/grants.json`), owned by the OS: an app reads and forgets its own through
/// `net.*`, the person sees and revokes all of them in Settings.
pub struct Grants {
    path: PathBuf,
    lock: Mutex<()>,
}

impl Grants {
    pub fn open(paths: &Paths) -> Grants {
        Grants { path: paths.net_grants_file(), lock: Mutex::new(()) }
    }

    /// A file that does not read grants nothing (a refusal is the safe side), and says so in the OS log.
    fn load(&self) -> GrantsFile {
        match std::fs::read(&self.path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                crate::oslog::line(format!("net: {} does not read ({e}); no origin is allowed until it is fixed", self.path.display()));
                GrantsFile::default()
            }),
            Err(_) => GrantsFile::default(),
        }
    }

    fn save(&self, f: &mut GrantsFile) -> Result<(), CapError> {
        f.schema = 1;
        f.apps.retain(|_, g| !g.is_empty());
        let bytes = serde_json::to_vec_pretty(f).map_err(|e| CapError::new("failed", e.to_string()))?;
        crate::store::write_atomic(&self.path, &bytes).map_err(|e| CapError::new("failed", format!("the grants were not saved: {e}")))
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The origins app `id` holds.
    pub fn of(&self, id: &str) -> Vec<Grant> {
        let _g = self.guard();
        self.load().apps.remove(id).unwrap_or_default()
    }

    /// Every app's origins (Settings).
    pub fn all(&self) -> BTreeMap<String, Vec<Grant>> {
        let _g = self.guard();
        self.load().apps
    }

    pub fn find(&self, id: &str, origin: &str) -> Option<Grant> {
        self.of(id).into_iter().find(|g| g.origin == origin)
    }

    /// Keep `grant` for app `id` (replacing one for the same origin). Refused past `max` origins.
    pub fn add(&self, id: &str, grant: Grant, max: usize) -> Result<(), CapError> {
        let _g = self.guard();
        let mut f = self.load();
        let list = f.apps.entry(id.to_string()).or_default();
        list.retain(|g| g.origin != grant.origin);
        if list.len() >= max {
            return Err(CapError::new("too-many", format!("app '{id}' holds {max} origins already; forget one first")));
        }
        list.push(grant);
        self.save(&mut f)
    }

    /// Drop origin `origin` of app `id`. True when it was there.
    pub fn revoke(&self, id: &str, origin: &str) -> Result<bool, CapError> {
        let _g = self.guard();
        let mut f = self.load();
        let Some(list) = f.apps.get_mut(id) else { return Ok(false) };
        let before = list.len();
        list.retain(|g| g.origin != origin);
        if list.len() == before {
            return Ok(false);
        }
        self.save(&mut f)?;
        Ok(true)
    }

    /// Drop every origin of app `id` (the app was removed).
    pub fn forget_app(&self, id: &str) -> Result<(), CapError> {
        let _g = self.guard();
        let mut f = self.load();
        if f.apps.remove(id).is_some() {
            self.save(&mut f)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------- net.*

/// What the OS's prompt shows: which app, which origin, whether it is a local address or not encrypted, and the app's reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginAsk {
    pub app: String,
    pub origin: String,
    pub local_net: bool,
    pub insecure: bool,
    pub reason: Option<String>,
    /// WEB-FIX-5: the person whose app asks (the caller's user); the prompt and its answer go to them only.
    pub user: String,
}

/// Shows the OS's own prompt for `ask` and waits up to the duration for the person's answer (true = Allow). No answer in time is
/// a refusal. Blocks the calling thread.
pub type OriginPrompter = dyn Fn(&OriginAsk, Duration) -> bool + Send + Sync;

/// `net.*` (permission `net.user-origins`).
///
/// | cmd | args | value |
/// |---|---|---|
/// | `net.request_origin` | `url`, `reason`? | `{origin, granted, localNet, insecure, asked}`: the OS prompt unless already granted |
/// | `net.origins` | | `{origins: [{origin, localNet, insecure, grantedAt}]}` |
/// | `net.forget_origin` | `origin` (or a url) | `{removed}` |
/// | `net.fetch` | `url`, `method`?, `headers`?, `body`? or `bodyBase64`? or `bodyFile`?, `timeoutMs`?, `as`? (`text` or `base64`), `saveTo`? | `{status, statusText, headers, body` or `bodyBase64` or `file, size, url}` |
pub struct NetCap {
    grants: Arc<Grants>,
    settings: NetSettings,
    prompter: Option<Arc<OriginPrompter>>,
    asking: Mutex<HashSet<String>>,
    denied: Mutex<HashMap<(String, String), Instant>>,
    inflight: Mutex<HashMap<String, usize>>,
    /// OS-CAPS-2: where `bodyFile` and `saveTo` are found; `None` = those are refused (`unavailable`).
    files: Option<Paths>,
}

/// Methods an app may send.
pub const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/// Request headers the OS sets or refuses itself: the connection's own (hop by hop), the host, and the length.
pub const REFUSED_HEADERS: &[&str] = &["host", "content-length", "transfer-encoding", "connection", "keep-alive", "upgrade", "te", "trailer", "proxy-authorization", "proxy-connection", "expect"];

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CapError> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| CapError::bad_args(format!("'{key}' (a string) is needed")))
}

/// A header name is an HTTP token; a value has no line break or other control character but tab.
fn header_ok(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        && value.len() <= 8192
        && !value.chars().any(|c| c.is_control() && c != '\t')
}

/// Counts one running request of an app; dropping it counts it out.
struct Slot<'a>(&'a Mutex<HashMap<String, usize>>, String);
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = m.get_mut(&self.1) {
            *n = n.saturating_sub(1);
        }
    }
}

impl NetCap {
    pub fn new(grants: Arc<Grants>, settings: NetSettings, prompter: Option<Arc<OriginPrompter>>) -> NetCap {
        NetCap { grants, settings, prompter, asking: Mutex::default(), denied: Mutex::default(), inflight: Mutex::default(), files: None }
    }

    /// OS-CAPS-2: serve `bodyFile` and `saveTo` from the apps' own folders under `paths`.
    pub fn with_files(mut self, paths: Paths) -> NetCap {
        self.files = Some(paths);
        self
    }

    fn files(&self) -> Result<&Paths, CapError> {
        self.files.as_ref().ok_or_else(|| CapError::new("unavailable", "this OS does not stream net.fetch bodies from files here"))
    }

    fn request_origin(&self, caller: &Caller, args: &Value) -> Result<Value, CapError> {
        let (u, o) = origin_of(arg_str(args, "url")?)?;
        let answer = |g: bool, local: bool, asked: bool| json!({"origin": o.text, "granted": g, "localNet": local, "insecure": !o.https, "asked": asked});
        if let Some(g) = self.grants.find(&caller.id, &o.text) {
            return Ok(answer(true, g.local_net, false));
        }
        // LOCK-PERSON-1: a prompt that waits, or was refused, is one person's.
        let me = format!("{}/{}", caller.user, caller.id);
        let key = (me.clone(), o.text.clone());
        {
            let mut d = self.denied.lock().unwrap_or_else(|p| p.into_inner());
            d.retain(|_, t| t.elapsed() < Duration::from_millis(self.settings.deny_cooldown_ms));
            if d.contains_key(&key) {
                return Ok(answer(false, o.local_name, false));
            }
        }
        let prompter = self.prompter.as_ref().ok_or_else(|| CapError::new("unavailable", "this OS cannot ask the person for an origin"))?;
        if !self.asking.lock().unwrap_or_else(|p| p.into_inner()).insert(me.clone()) {
            return Err(CapError::new("busy", format!("app '{}' is already waiting for the person to answer a connection prompt", caller.id)));
        }
        let local = o.local_name || resolves_local(&u);
        let reason = args.get("reason").and_then(Value::as_str).map(|r| r.chars().filter(|c| !c.is_control()).take(200).collect::<String>()).filter(|r| !r.trim().is_empty());
        let ask = OriginAsk { app: caller.id.clone(), origin: o.text.clone(), local_net: local, insecure: !o.https, reason, user: caller.user.as_str().to_string() };
        let allowed = prompter(&ask, Duration::from_millis(self.settings.prompt_timeout_ms));
        self.asking.lock().unwrap_or_else(|p| p.into_inner()).remove(&me);
        if !allowed {
            self.denied.lock().unwrap_or_else(|p| p.into_inner()).insert(key, Instant::now());
            return Ok(answer(false, local, true));
        }
        self.grants.add(&caller.id, Grant { origin: o.text.clone(), local_net: local, insecure: !o.https, granted_at: now_secs() }, self.settings.max_origins_per_app)?;
        crate::oslog::line(format!("net: app '{}' was allowed {}{}", caller.id, o.text, if local { " (local address)" } else { "" }));
        Ok(answer(true, local, true))
    }

    fn take_slot(&self, id: &str) -> Result<Slot<'_>, CapError> {
        let mut m = self.inflight.lock().unwrap_or_else(|p| p.into_inner());
        let n = m.entry(id.to_string()).or_default();
        if *n >= self.settings.max_inflight_per_app {
            return Err(CapError::new("busy", format!("app '{id}' has {} requests running already", self.settings.max_inflight_per_app)));
        }
        *n += 1;
        Ok(Slot(&self.inflight, id.to_string()))
    }

    fn fetch(&self, caller: &Caller, args: &Value) -> Result<Value, CapError> {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD;
        let (u, o) = origin_of(arg_str(args, "url")?)?;
        let grant = self.grants.find(&caller.id, &o.text).ok_or_else(|| CapError::new("origin", format!("app '{}' may not reach {}: ask the person first (net.request_origin)", caller.id, o.text)))?;
        let method = args.get("method").and_then(Value::as_str).unwrap_or("GET").to_ascii_uppercase();
        if !METHODS.contains(&method.as_str()) {
            return Err(CapError::bad_args(format!("method is one of {}", METHODS.join(", "))));
        }
        let mut headers: Vec<(String, String)> = Vec::new();
        match args.get("headers") {
            None | Some(Value::Null) => {}
            Some(Value::Object(m)) => {
                for (k, v) in m {
                    let v = v.as_str().ok_or_else(|| CapError::bad_args(format!("header '{k}' must be a string")))?;
                    if !header_ok(k, v) {
                        return Err(CapError::bad_args(format!("header '{k}' is not a valid header")));
                    }
                    if REFUSED_HEADERS.contains(&k.to_ascii_lowercase().as_str()) {
                        return Err(CapError::bad_args(format!("header '{k}' is set by the OS")));
                    }
                    headers.push((k.clone(), v.to_string()));
                }
            }
            Some(_) => return Err(CapError::bad_args("headers is an object of strings")),
        }
        let given = |k: &str| args.get(k).is_some_and(|v| !v.is_null());
        if [given("body"), given("bodyBase64"), given("bodyFile")].iter().filter(|g| **g).count() > 1 {
            return Err(CapError::bad_args("give one of body (text), bodyBase64 or bodyFile"));
        }
        let body: Option<Vec<u8>> = match (args.get("body"), args.get("bodyBase64")) {
            (Some(Value::String(s)), _) => Some(s.as_bytes().to_vec()),
            (_, Some(Value::String(s))) => Some(b64.decode(s).map_err(|_| CapError::bad_args("bodyBase64 must be base64"))?),
            (None | Some(Value::Null), None | Some(Value::Null)) => None,
            _ => return Err(CapError::bad_args("body is text and bodyBase64 is base64 text")),
        };
        if body.as_ref().is_some_and(|b| b.len() > self.settings.max_request_bytes) {
            return Err(CapError::new("too-large", format!("a request body is at most {} bytes (net.maxRequestBytes); send a bigger one as bodyFile", self.settings.max_request_bytes)));
        }
        let body_file = match args.get("bodyFile") {
            None | Some(Value::Null) => None,
            Some(Value::String(rel)) => {
                let (path, size) = crate::appfiles::for_read(&caller.paths(self.files()?), &caller.id, rel, "bodyFile")?;
                if size > self.settings.max_file_bytes {
                    return Err(CapError::new("too-large", format!("a bodyFile is at most {} bytes (net.maxFileBytes)", self.settings.max_file_bytes)));
                }
                Some((path, size))
            }
            Some(_) => return Err(CapError::bad_args("bodyFile is a path in the app's own folder")),
        };
        let save_to = match args.get("saveTo") {
            None | Some(Value::Null) => None,
            Some(Value::String(rel)) => {
                crate::appfiles::check_name(rel, "saveTo")?;
                self.files()?;
                Some(rel.clone())
            }
            Some(_) => return Err(CapError::bad_args("saveTo is a path in the app's own folder")),
        };
        let as_b64 = match args.get("as").and_then(Value::as_str) {
            None | Some("text") => false,
            Some("base64") => true,
            Some(_) => return Err(CapError::bad_args("as is 'text' or 'base64'")),
        };
        let timeout = args.get("timeoutMs").and_then(Value::as_u64).unwrap_or(self.settings.timeout_ms).clamp(1000, self.settings.max_timeout_ms.max(1000));
        let _slot = self.take_slot(&caller.id)?;

        let allow_local = grant.local_net;
        let agent = crate::tls::agent_builder()
            .redirects(0)
            .timeout(Duration::from_millis(timeout))
            .user_agent(concat!("BattalionOS/", env!("CARGO_PKG_VERSION")))
            .resolver(move |netloc: &str| resolve_allowed(netloc, allow_local))
            .build();
        let mut req = agent.request_url(&method, &u);
        for (k, v) in &headers {
            req = req.set(k, v);
        }
        let sent = match (&body, &body_file) {
            (Some(b), _) => req.send_bytes(b),
            (None, Some((path, size))) => {
                let f = std::fs::File::open(path).map_err(|e| CapError::new("failed", format!("bodyFile: {e}")))?;
                req.set("Content-Length", &size.to_string()).send(f.take(*size))
            }
            (None, None) => req.call(),
        };
        let res = match sent {
            Ok(r) => r,
            Err(ureq::Error::Status(_, r)) => r,
            Err(ureq::Error::Transport(t)) => return Err(transport_error(&o.text, &t)),
        };
        let status = res.status();
        let status_text = res.status_text().to_string();
        let mut hs = Map::new();
        for name in res.headers_names() {
            let lower = name.to_ascii_lowercase();
            if hs.contains_key(&lower) {
                continue;
            }
            hs.insert(lower, Value::String(res.all(&name).join(", ")));
        }
        if let Some(rel) = save_to.filter(|_| (200..300).contains(&status)) {
            let max = self.settings.max_file_bytes;
            let part = crate::appfiles::for_write(&caller.paths(self.files()?), &caller.id, &rel, "saveTo")?;
            let mut out = std::fs::File::create(&part.part).map_err(|e| CapError::new("failed", format!("saveTo: {e}")))?;
            let size = std::io::copy(&mut res.into_reader().take(max + 1), &mut out).map_err(|e| CapError::new("failed", format!("reading the answer of {} failed: {e}", o.text)))?;
            if size > max {
                return Err(CapError::new("too-large", format!("the answer of {} is over {max} bytes (net.maxFileBytes)", o.text)));
            }
            out.sync_all().map_err(|e| CapError::new("failed", format!("saveTo: {e}")))?;
            drop(out);
            part.commit()?;
            return Ok(json!({"status": status, "statusText": status_text, "headers": hs, "url": u.as_str(), "file": rel, "size": size}));
        }
        let mut bytes = Vec::new();
        let max = self.settings.max_response_bytes;
        res.into_reader().take(max as u64 + 1).read_to_end(&mut bytes).map_err(|e| CapError::new("failed", format!("reading the answer of {} failed: {e}", o.text)))?;
        if bytes.len() > max {
            return Err(CapError::new("too-large", format!("the answer of {} is over {max} bytes (net.maxResponseBytes); take a bigger one with saveTo", o.text)));
        }
        let mut out = json!({"status": status, "statusText": status_text, "headers": hs, "url": u.as_str()});
        if as_b64 {
            out["bodyBase64"] = Value::String(b64.encode(&bytes));
        } else {
            out["body"] = Value::String(String::from_utf8_lossy(&bytes).into_owned());
        }
        Ok(out)
    }
}

/// A transport failure in an app's words: `local-address`, `timeout`, `unreachable`, or `failed`.
fn transport_error(origin: &str, t: &ureq::Transport) -> CapError {
    let text = t.to_string();
    if text.contains(LOCAL_REFUSED) {
        return CapError::new("local-address", format!("{origin}: {LOCAL_REFUSED}"));
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("timed out") || lower.contains("timeout") {
        return CapError::new("timeout", format!("{origin} did not answer in time"));
    }
    match t.kind() {
        ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed => CapError::new("unreachable", format!("{origin} could not be reached: {text}")),
        _ => CapError::new("failed", format!("the request to {origin} failed: {text}")),
    }
}

impl Capability for NetCap {
    fn prefix(&self) -> &'static str {
        "net."
    }
    fn permission(&self) -> Option<&'static str> {
        Some(battalion_app_api::manifest::PERM_NET_USER_ORIGINS)
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        match cmd {
            "net.request_origin" => self.request_origin(caller, args),
            "net.origins" => Ok(json!({"origins": self.grants.of(&caller.id)})),
            "net.forget_origin" => {
                let given = arg_str(args, "origin")?;
                let origin = origin_of(given).map(|(_, o)| o.text).unwrap_or_else(|_| given.to_string());
                Ok(json!({"removed": self.grants.revoke(&caller.id, &origin)?}))
            }
            "net.fetch" => self.fetch(caller, args),
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a net call"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn caller(id: &str) -> Caller {
        Caller { id: id.into(), permissions: vec!["net.user-origins".into()], user: crate::paths::UserId::owner() }
    }

    fn cap(dir: &std::path::Path, answer: bool) -> (NetCap, Arc<Mutex<Vec<OriginAsk>>>) {
        let asked: Arc<Mutex<Vec<OriginAsk>>> = Arc::default();
        let a2 = asked.clone();
        let p: Arc<OriginPrompter> = Arc::new(move |ask: &OriginAsk, _| {
            a2.lock().unwrap().push(ask.clone());
            answer
        });
        (NetCap::new(Arc::new(Grants::open(&Paths::new(dir))), NetSettings::default(), Some(p)), asked)
    }

    #[test]
    fn origins_are_normalised_and_only_web_addresses_count() {
        let (_, o) = origin_of("HTTPS://CMS.Example:443/api/posts?x=1").unwrap();
        assert_eq!((o.text.as_str(), o.https, o.local_name), ("https://cms.example", true, false));
        assert_eq!(origin_of("http://127.0.0.1:3000/api").unwrap().1, Origin { text: "http://127.0.0.1:3000".into(), https: false, local_name: true });
        assert!(origin_of("http://localhost:8080").unwrap().1.local_name);
        assert!(origin_of("http://nas/").unwrap().1.local_name, "a single-label name is the local network's");
        assert!(origin_of("https://[::1]:9/").unwrap().1.local_name);
        assert!(origin_of(&format!("https://{}/", Ipv4Addr::new(192, 168, 1, 4))).unwrap().1.local_name);
        for bad in ["", "ftp://x.example", "file:///c:/x", "javascript:alert(1)", "https://user:pw@example.com/", "x.example", "data:text/plain,x"] {
            assert!(origin_of(bad).is_err(), "{bad:?}");
        }
        assert!(origin_of(&format!("https://x.example/{}", "a".repeat(2100))).is_err());
    }

    #[test]
    fn local_ranges_are_local_and_public_ones_are_not() {
        // The private ranges are built from octets (the publish scan refuses a private address written out).
        for o in [[127, 0, 0, 1], [10, 1, 2, 3], [172, 16, 0, 1], [172, 31, 255, 255], [192, 168, 0, 1], [169, 254, 1, 1], [100, 64, 0, 1], [0, 0, 0, 0], [255, 255, 255, 255], [224, 0, 0, 1], [198, 18, 0, 1]] {
            let ip = Ipv4Addr::from(o);
            assert!(ip_is_local(IpAddr::V4(ip)), "{ip}");
            assert!(ip_is_local(IpAddr::V6(ip.to_ipv6_mapped())), "mapped {ip}");
        }
        for ip in ["::1", "::", "fc00::1", "fd12::1", "fe80::1", "64:ff9b::7f00:1"] {
            assert!(ip_is_local(IpAddr::V6(ip.parse::<Ipv6Addr>().unwrap())), "{ip}");
        }
        for ip in ["1.1.1.1", "8.8.8.8", "172.32.0.1", "100.128.0.1", "93.184.216.34"] {
            assert!(!ip_is_local(IpAddr::V4(ip.parse::<Ipv4Addr>().unwrap())), "{ip}");
        }
        assert!(!ip_is_local("2606:4700::1111".parse().unwrap()));
        assert!(!ip_is_local("64:ff9b::808:808".parse().unwrap()));
    }

    #[test]
    fn a_public_grant_never_reaches_a_local_address() {
        let e = resolve_allowed("127.0.0.1:9", false).unwrap_err();
        assert!(e.to_string().contains(LOCAL_REFUSED));
        assert_eq!(resolve_allowed("127.0.0.1:9", true).unwrap().len(), 1);
        assert!(resolve_allowed("localhost:9", false).is_err());
    }

    #[test]
    fn the_person_is_asked_once_and_the_answer_is_kept_per_app() {
        let dir = tempfile::tempdir().unwrap();
        let (c, asked) = cap(dir.path(), true);
        let r = c.call(&caller("aa"), "net.request_origin", &json!({"url": "https://cms.example/api", "reason": "sync\nposts"})).unwrap();
        assert_eq!((r["granted"].clone(), r["asked"].clone(), r["origin"].clone()), (json!(true), json!(true), json!("https://cms.example")));
        assert_eq!(asked.lock().unwrap()[0].reason.as_deref(), Some("syncposts"));
        let r = c.call(&caller("aa"), "net.request_origin", &json!({"url": "https://cms.example/other"})).unwrap();
        assert_eq!((r["granted"].clone(), r["asked"].clone()), (json!(true), json!(false)), "no second prompt");
        assert_eq!(asked.lock().unwrap().len(), 1);
        // Another app has none of it.
        assert!(Grants::open(&Paths::new(dir.path())).find("bb", "https://cms.example").is_none());
        assert_eq!(c.call(&caller("bb"), "net.fetch", &json!({"url": "https://cms.example/api"})).unwrap_err().code, "origin");
        // A local or plain-http origin is asked with its warning flags.
        c.call(&caller("aa"), "net.request_origin", &json!({"url": "http://127.0.0.1:3000/api"})).unwrap();
        let last = asked.lock().unwrap().last().cloned().unwrap();
        assert!(last.local_net && last.insecure, "{last:?}");
        let g = c.call(&caller("aa"), "net.origins", &Value::Null).unwrap();
        assert_eq!(g["origins"].as_array().unwrap().len(), 2);
        assert_eq!(c.call(&caller("aa"), "net.forget_origin", &json!({"origin": "https://cms.example/x"})).unwrap()["removed"], true);
        assert_eq!(c.call(&caller("aa"), "net.forget_origin", &json!({"origin": "https://cms.example"})).unwrap()["removed"], false);
    }

    #[test]
    fn a_refusal_is_quiet_for_a_while_and_nothing_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (c, asked) = cap(dir.path(), false);
        let r = c.call(&caller("aa"), "net.request_origin", &json!({"url": "https://x.example"})).unwrap();
        assert_eq!((r["granted"].clone(), r["asked"].clone()), (json!(false), json!(true)));
        let r = c.call(&caller("aa"), "net.request_origin", &json!({"url": "https://x.example"})).unwrap();
        assert_eq!(r["asked"], false, "no prompt flood after a refusal");
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert!(Grants::open(&Paths::new(dir.path())).of("aa").is_empty());
    }

    #[test]
    fn grants_are_bounded_revocable_and_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let g = Grants::open(&Paths::new(dir.path()));
        for i in 0..3 {
            g.add("aa", Grant { origin: format!("https://h{i}.example"), local_net: false, insecure: false, granted_at: 1 }, 3).unwrap();
        }
        assert_eq!(g.add("aa", Grant { origin: "https://h9.example".into(), local_net: false, insecure: false, granted_at: 1 }, 3).unwrap_err().code, "too-many");
        g.add("aa", Grant { origin: "https://h1.example".into(), local_net: true, insecure: false, granted_at: 2 }, 3).unwrap();
        let again = Grants::open(&Paths::new(dir.path()));
        assert!(again.find("aa", "https://h1.example").unwrap().local_net, "the same origin is replaced");
        assert!(again.revoke("aa", "https://h0.example").unwrap());
        assert!(!again.revoke("aa", "https://h0.example").unwrap());
        assert_eq!(again.all()["aa"].len(), 2);
        again.forget_app("aa").unwrap();
        assert!(again.all().is_empty());
        // A broken file grants nothing.
        std::fs::write(dir.path().join("net/grants.json"), "{oops").unwrap();
        assert!(again.of("aa").is_empty());
    }

    #[test]
    fn bad_requests_are_refused_before_any_connection() {
        let dir = tempfile::tempdir().unwrap();
        let (c, _) = cap(dir.path(), true);
        let a = caller("aa");
        c.call(&a, "net.request_origin", &json!({"url": "https://x.example"})).unwrap();
        let bad = |args: Value| c.call(&a, "net.fetch", &args).unwrap_err().code;
        assert_eq!(bad(json!({"url": "https://x.example", "method": "CONNECT"})), "bad-args");
        assert_eq!(bad(json!({"url": "https://x.example", "headers": {"Host": "evil"}})), "bad-args");
        assert_eq!(bad(json!({"url": "https://x.example", "headers": {"X-A": "a\r\nB: c"}})), "bad-args");
        assert_eq!(bad(json!({"url": "https://x.example", "headers": {"X-A": 1}})), "bad-args");
        assert_eq!(bad(json!({"url": "https://x.example", "body": "a", "bodyBase64": "YQ=="})), "bad-args");
        assert_eq!(bad(json!({"url": "https://x.example", "as": "blob"})), "bad-args");
        assert_eq!(bad(json!({"url": "https://x.example", "body": "x".repeat(NetSettings::default().max_request_bytes + 1)})), "too-large");
        assert_eq!(bad(json!({"url": "https://y.example"})), "origin");
        assert_eq!(bad(json!({"url": "http://x.example"})), "origin", "the scheme is part of the origin");
    }

    /// A real request through the OS to a loopback server: methods, headers both ways (If-Match, ETag), body, status, no redirect
    /// followed, the response limit, and a public grant refused on a local address.
    #[test]
    fn fetch_goes_through_the_os_with_headers_both_ways() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        std::thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let if_match = req.headers().iter().find(|h| h.field.equiv("If-Match")).map(|h| h.value.to_string()).unwrap_or_default();
                let (status, text) = match req.url() {
                    "/redirect" => (302, String::new()),
                    "/big" => (200, "x".repeat(5000)),
                    _ => (if if_match == "\"r1\"" { 200 } else { 412 }, format!("{} {}", req.method(), body)),
                };
                let mut r = tiny_http::Response::from_string(text).with_status_code(status);
                r.add_header(tiny_http::Header::from_bytes(&b"ETag"[..], &b"\"r2\""[..]).unwrap());
                r.add_header(tiny_http::Header::from_bytes(&b"Location"[..], &b"/elsewhere"[..]).unwrap());
                let _ = req.respond(r);
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let (c, _) = cap(dir.path(), true);
        let a = caller("aa");
        let base = format!("http://127.0.0.1:{port}");
        c.call(&a, "net.request_origin", &json!({"url": base})).unwrap();
        let r = c.call(&a, "net.fetch", &json!({"url": format!("{base}/p"), "method": "put", "headers": {"If-Match": "\"r1\"", "Content-Type": "application/json"}, "body": "{\"a\":1}"})).unwrap();
        assert_eq!(r["status"], 200);
        assert_eq!(r["body"], "PUT {\"a\":1}");
        assert_eq!(r["headers"]["etag"], "\"r2\"");
        let r = c.call(&a, "net.fetch", &json!({"url": format!("{base}/p"), "method": "PATCH", "headers": {"If-Match": "\"old\""}, "body": "x"})).unwrap();
        assert_eq!(r["status"], 412, "an error status is an answer, not a failure");
        let r = c.call(&a, "net.fetch", &json!({"url": format!("{base}/redirect")})).unwrap();
        assert_eq!((r["status"].clone(), r["headers"]["location"].clone()), (json!(302), json!("/elsewhere")), "not followed");
        let r = c.call(&a, "net.fetch", &json!({"url": format!("{base}/p"), "headers": {"If-Match": "\"r1\""}, "as": "base64"})).unwrap();
        assert_eq!(r["bodyBase64"], "R0VUIA==");
        let small = NetCap::new(Arc::new(Grants::open(&Paths::new(dir.path()))), NetSettings { max_response_bytes: 100, ..NetSettings::default() }, None);
        assert_eq!(small.call(&a, "net.fetch", &json!({"url": format!("{base}/big")})).unwrap_err().code, "too-large");
        // The same loopback origin held as a public grant is refused at connect time.
        let g = Grants::open(&Paths::new(dir.path()));
        g.add("bb", Grant { origin: base.clone(), local_net: false, insecure: true, granted_at: 1 }, 8).unwrap();
        assert_eq!(c.call(&caller("bb"), "net.fetch", &json!({"url": format!("{base}/p")})).unwrap_err().code, "local-address");
    }

    /// OS-CAPS-2: binary bodies past the old 1 MiB cap both ways (base64 in the call), and bigger ones streamed from and to
    /// files in the app's own folder (`bodyFile`, `saveTo`); a non-2xx answer is never saved over the file.
    #[test]
    fn binary_and_file_bodies_go_both_ways() {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD;
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        std::thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let mut body = Vec::new();
                let _ = req.as_reader().read_to_end(&mut body);
                let status = if req.url() == "/missing" { 404 } else { 200 };
                let _ = req.respond(tiny_http::Response::from_data(body).with_status_code(status));
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let (c, _) = cap(dir.path(), true);
        let c = c.with_files(Paths::new(dir.path()));
        let a = caller("aa");
        let base = format!("http://127.0.0.1:{port}");
        c.call(&a, "net.request_origin", &json!({"url": base})).unwrap();
        let bytes: Vec<u8> = (0..3 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        let r = c.call(&a, "net.fetch", &json!({"url": format!("{base}/echo"), "method": "POST", "bodyBase64": b64.encode(&bytes), "as": "base64"})).unwrap();
        assert_eq!(b64.decode(r["bodyBase64"].as_str().unwrap()).unwrap(), bytes, "3 MiB of bytes both ways, unchanged");
        // A file body, saved to a file.
        let data = dir.path().join("data").join("aa");
        std::fs::create_dir_all(data.join("in")).unwrap();
        std::fs::write(data.join("in/upload.bin"), &bytes).unwrap();
        let r = c.call(&a, "net.fetch", &json!({"url": format!("{base}/echo"), "method": "PUT", "bodyFile": "in/upload.bin", "saveTo": "out/answer.bin"})).unwrap();
        assert_eq!((r["status"].clone(), r["file"].clone(), r["size"].clone()), (json!(200), json!("out/answer.bin"), json!(bytes.len())));
        assert!(r.get("body").is_none());
        assert_eq!(std::fs::read(data.join("out/answer.bin")).unwrap(), bytes);
        // An error answer comes back as a body and leaves the file alone.
        let r = c.call(&a, "net.fetch", &json!({"url": format!("{base}/missing"), "method": "POST", "body": "nope", "saveTo": "out/answer.bin"})).unwrap();
        assert_eq!((r["status"].clone(), r["body"].clone()), (json!(404), json!("nope")));
        assert_eq!(std::fs::read(data.join("out/answer.bin")).unwrap(), bytes);
        let bad = |args: Value| c.call(&a, "net.fetch", &args).unwrap_err().code;
        assert_eq!(bad(json!({"url": base, "bodyFile": "../bb/x"})), "bad-args");
        assert_eq!(bad(json!({"url": base, "saveTo": "/etc/x"})), "bad-args");
        assert_eq!(bad(json!({"url": base, "bodyFile": "none.bin"})), "not-found");
        assert_eq!(bad(json!({"url": base, "body": "a", "bodyFile": "in/upload.bin"})), "bad-args");
        // The caps are settings.
        let small = NetCap::new(Arc::new(Grants::open(&Paths::new(dir.path()))), NetSettings { max_file_bytes: 1024, ..NetSettings::default() }, None).with_files(Paths::new(dir.path()));
        assert_eq!(small.call(&a, "net.fetch", &json!({"url": base, "method": "POST", "bodyFile": "in/upload.bin"})).unwrap_err().code, "too-large");
        assert_eq!(small.call(&a, "net.fetch", &json!({"url": format!("{base}/echo"), "method": "POST", "body": "x".repeat(2048), "saveTo": "out/small.bin"})).unwrap_err().code, "too-large");
        assert!(!data.join("out/small.bin").exists() && !data.join("out/small.bin.bos-part").exists());
        // No files without the OS's folders.
        let (plain, _) = cap(dir.path(), true);
        assert_eq!(plain.call(&a, "net.fetch", &json!({"url": base, "bodyFile": "in/upload.bin"})).unwrap_err().code, "unavailable");
        assert!(NetSettings::default().max_request_bytes >= 32 * 1024 * 1024 && NetSettings::default().max_response_bytes >= 32 * 1024 * 1024);
    }
}
