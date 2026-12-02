// SPDX-License-Identifier: MPL-2.0
//! PCREPO-1 and PCREPO-2: share this PC's "My apps" local repo with paired phones, read-only, over HTTPS
//! (design: PCREPO-0 DESIGN.md).
//!
//! ```text
//! <home>/pc-repo/share.json         {"enabled": false, "lan": false}   the share switch (off by default)
//! <home>/pc-repo/tls-{cert,key}.der the self-signed P-256 identity; the phone pins sha256(cert DER)
//! <home>/pc-repo/devices.json       paired devices: {id, name, hash, pairedAt, lastSeen}; sha256(secret) only
//! os.json "pcRepo": {...}           port (18994), limits, peer ranges: [`Settings`]
//! ```
//!
//! - Off: nothing listens. On: binds `127.0.0.1:<port>`. LAN opt-in: binds `0.0.0.0:<port>` and drops, before TLS, any
//!   peer outside `pcRepo.allowPeers` (loopback, private, link-local, Tailscale). A port in use is reported, never
//!   swapped for another (paired phones hold the endpoint).
//! - Routes (contract v1): `POST /v1/pair` (the one-time code), then with `Authorization: Bearer <deviceId>.<secret>`:
//!   `GET /v1/hello`, `/v1/catalog.json` (ETag), `/v1/apps/<id>/<channel>.json`, `/v1/apps/<id>/<file>.bosapp|.minisig|.sig`.
//! - Pairing QR (PCREPO-8, short): `battalion://pair?v=2&e=<host[:port]>,..&c=<pin, base64url>&k=<code, no dashes>`. The port
//!   is left out when it is [`DEFAULT_PORT`]. No name and no publisher key: the phone pins the certificate from the QR, then
//!   reads both from `GET /v1/hello` over that pinned TLS. Phones still read the long v1 form
//!   (`?v=1&name=..&ep=..&cert=<hex pin>&pub=<key>&code=..`), which this PC no longer makes.
//! - Revoke deletes the device and closes its connections at once; reset deletes every device and re-makes the
//!   certificate. The publisher (device) key is never touched here.
//!
//! - PUSH-1 notices (`notices.rs`): `GET /v1/notices` and `POST /v1/notices/ack {ids}` with the same bearer; a copy per
//!   paired device, held in `<home>/pc-repo/notices.json`. [`PcRepo::notify`] queues one (the share switch `notices` must be
//!   on); while sharing is on, a watcher queues "New from your PC" when "My apps" gains an app or a version.
//!
//! The firewall is never changed by this module. It does not run on Android (the desktop host starts it).

pub mod pairing;
pub mod peers;
pub mod repo;
pub mod server;
pub mod tls;
pub mod notices;

use crate::paths::Paths;
use pairing::{DeviceView, Devices, PairCodes};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub const DEFAULT_PORT: u16 = 18994;
pub const QR_SCHEME: &str = "battalion://pair";

/// `os.json` -> `"pcRepo": { ... }`. Missing keys take the default.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// The listening port. 0 = any free port (tests).
    pub port: u16,
    /// The local repo served (only a repo under `<home>/local-repos/` or os.json's list; never a linked one).
    pub repo: String,
    /// How long a pairing code lives.
    pub pair_code_ttl_ms: u64,
    pub max_connections: usize,
    /// Per paired device.
    pub requests_per_minute: u32,
    /// All devices together.
    pub pair_attempts_per_minute: u32,
    /// Peer address ranges accepted (CIDR). Applies in both modes; loopback must stay in for the loopback mode.
    pub allow_peers: Vec<String>,
    pub io_timeout_ms: u64,
    pub max_header_bytes: usize,
    /// The PC's name shown on the phone; empty = the computer name.
    pub name: String,
    /// PUSH-1: the most notices one phone keeps waiting (the oldest go first).
    pub notices_per_device: usize,
    /// PUSH-1: a notice the phone has not fetched by then is dropped.
    pub notice_ttl_ms: u64,
    /// PUSH-1: how often, while sharing is on, "My apps" is looked at for a new app or version.
    pub notice_scan_ms: u64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            port: DEFAULT_PORT,
            repo: crate::armory::DEFAULT_REPO.to_string(),
            pair_code_ttl_ms: 10 * 60_000,
            max_connections: 8,
            requests_per_minute: 120,
            pair_attempts_per_minute: 5,
            allow_peers: peers::default_allow(),
            io_timeout_ms: 30_000,
            max_header_bytes: 16 << 10,
            name: String::new(),
            notices_per_device: 100,
            notice_ttl_ms: 7 * 24 * 60 * 60_000,
            notice_scan_ms: 60_000,
        }
    }
}

impl Settings {
    pub fn load(paths: &Paths) -> Settings {
        battalion_app_api::settings::section(&paths.os_json(), "pcRepo")
    }
}

/// The share switch, kept in `<home>/pc-repo/share.json`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Share {
    pub enabled: bool,
    pub lan: bool,
    /// PUSH-1: "Send notifications to my phone" (on by default: only this PC's own paired phones get them).
    pub notices: bool,
}

impl Default for Share {
    fn default() -> Share {
        Share { enabled: false, lan: false, notices: true }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub enabled: bool,
    pub lan: bool,
    pub port: u16,
    /// The bound address while listening.
    pub listening: Option<String>,
    /// Why it is not listening although enabled (port in use, ...).
    pub error: Option<String>,
    pub cert_pin: Option<String>,
    pub publisher_key: Option<String>,
    pub devices: usize,
    /// While a pairing code is live: its expiry (ms since the epoch).
    pub pair_code_until: Option<u64>,
    /// PUSH-1: "Send notifications to my phone".
    pub notices: bool,
    /// PUSH-1: notices waiting for a phone to fetch them (all devices).
    pub queued_notices: usize,
}

/// The answer of [`PcRepo::pair`]: the QR text and its parts.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PairOffer {
    pub payload: String,
    pub code: String,
    pub expires_at: u64,
    pub endpoints: Vec<String>,
    pub cert_pin: String,
    pub publisher_key: String,
    pub name: String,
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

struct Conn {
    stream: TcpStream,
    device: Option<String>,
}

/// State shared with the server threads.
pub(crate) struct Shared {
    paths: Paths,
    settings: Settings,
    devices: Mutex<Devices>,
    codes: Mutex<PairCodes>,
    tls: Mutex<Arc<rustls::ServerConfig>>,
    conns: Mutex<HashMap<u64, Conn>>,
    next_conn: AtomicU64,
    active: AtomicUsize,
    rate: Mutex<HashMap<String, VecDeque<u64>>>,
    notices: Mutex<notices::Queue>,
}

impl Shared {
    fn register(&self, stream: TcpStream) -> u64 {
        let id = self.next_conn.fetch_add(1, Ordering::SeqCst);
        self.conns.lock().unwrap().insert(id, Conn { stream, device: None });
        id
    }

    fn unregister(&self, id: u64) {
        self.conns.lock().unwrap().remove(&id);
    }

    fn tag(&self, id: u64, device: &str) {
        if let Some(c) = self.conns.lock().unwrap().get_mut(&id) {
            c.device = Some(device.to_string());
        }
    }

    /// Shuts the sockets of the connections `which` picks (by their device), so their threads end at once.
    fn close_connections(&self, which: impl Fn(Option<&str>) -> bool) {
        for c in self.conns.lock().unwrap().values() {
            if which(c.device.as_deref()) {
                let _ = c.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }

    fn allow_request(&self, device: &str, now: u64) -> bool {
        let mut rate = self.rate.lock().unwrap();
        server::window_allows(rate.entry(device.to_string()).or_default(), now, self.settings.requests_per_minute)
    }

    fn name(&self) -> String {
        if !self.settings.name.trim().is_empty() {
            return self.settings.name.trim().to_string();
        }
        std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "BattalionOS PC".into())
    }
}

/// The share service. One per OS host; dropping it stops the server.
pub struct PcRepo {
    shared: Arc<Shared>,
    running: Mutex<Option<server::Running>>,
    error: Mutex<Option<String>>,
    /// PUSH-1: the "My apps" watcher; dropping the sender ends it.
    watcher: Mutex<Option<(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>)>>,
}

fn dir_of(paths: &Paths) -> PathBuf {
    paths.root().join("pc-repo")
}

fn placeholder_tls() -> Arc<rustls::ServerConfig> {
    // Replaced by the real identity before anything listens; never served.
    Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("TLS 1.3")
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(NoCert)),
    )
}

#[derive(Debug)]
struct NoCert;
impl rustls::server::ResolvesServerCert for NoCert {
    fn resolve(&self, _: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        None
    }
}

impl PcRepo {
    pub fn new(paths: Paths) -> PcRepo {
        let settings = Settings::load(&paths);
        Self::with_settings(paths, settings)
    }

    pub fn with_settings(paths: Paths, settings: Settings) -> PcRepo {
        let devices = Devices::load(&dir_of(&paths));
        let codes = PairCodes::new(settings.pair_code_ttl_ms, settings.pair_attempts_per_minute as usize);
        let queue = notices::Queue::load(&dir_of(&paths));
        PcRepo {
            shared: Arc::new(Shared {
                paths,
                settings,
                devices: Mutex::new(devices),
                codes: Mutex::new(codes),
                tls: Mutex::new(placeholder_tls()),
                conns: Mutex::new(HashMap::new()),
                next_conn: AtomicU64::new(1),
                active: AtomicUsize::new(0),
                rate: Mutex::new(HashMap::new()),
                notices: Mutex::new(queue),
            }),
            running: Mutex::new(None),
            error: Mutex::new(None),
            watcher: Mutex::new(None),
        }
    }

    fn dir(&self) -> PathBuf {
        dir_of(&self.shared.paths)
    }

    pub fn share(&self) -> Share {
        self.shared.share()
    }

    /// Starts the server when the share switch is on (the desktop host calls this once at start).
    pub fn start_if_enabled(&self) -> Status {
        let share = self.share();
        if share.enabled {
            self.restart(share);
        }
        self.status()
    }

    /// Turns sharing on or off (and the LAN opt-in), saves the switch, and starts or stops the server to match.
    pub fn set_sharing(&self, enabled: bool, lan: bool) -> io::Result<Status> {
        let share = Share { enabled, lan: enabled && lan, notices: self.share().notices };
        std::fs::create_dir_all(self.dir())?;
        crate::store::write_atomic(&self.dir().join("share.json"), (serde_json::to_string_pretty(&share).unwrap() + "\n").as_bytes())?;
        if enabled {
            self.restart(share);
        } else {
            self.stop();
            self.shared.codes.lock().unwrap().cancel();
            *self.error.lock().unwrap() = None;
        }
        Ok(self.status())
    }

    fn restart(&self, share: Share) {
        let Share { lan, .. } = share;
        self.stop();
        self.start_watcher();
        let r = tls::Identity::load_or_create(&self.dir()).and_then(|id| id.server_config()).and_then(|cfg| {
            *self.shared.tls.lock().unwrap() = cfg;
            server::start(self.shared.clone(), lan, self.shared.settings.port)
        });
        match r {
            Ok(run) => {
                *self.running.lock().unwrap() = Some(run);
                *self.error.lock().unwrap() = None;
            }
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                *self.error.lock().unwrap() = Some(format!("port {} is in use by another program; free it or change pcRepo.port (paired phones keep the old port)", self.shared.settings.port));
            }
            Err(e) => *self.error.lock().unwrap() = Some(format!("cannot share My apps: {e}")),
        }
    }

    /// Stops listening and closes every connection (the switch is not changed).
    pub fn stop(&self) {
        if let Some(run) = self.running.lock().unwrap().take() {
            run.stop(&self.shared);
        }
        if let Some((tx, h)) = self.watcher.lock().unwrap().take() {
            drop(tx);
            let _ = h.join();
        }
    }

    pub fn listening(&self) -> Option<std::net::SocketAddr> {
        self.running.lock().unwrap().as_ref().map(|r| r.addr)
    }

    pub fn status(&self) -> Status {
        let Share { enabled, lan, notices } = self.share();
        let pin = std::fs::read(self.dir().join(tls::CERT_FILE)).ok().map(|c| tls::pin_of(&c));
        Status {
            enabled,
            lan,
            port: self.listening().map(|a| a.port()).unwrap_or(self.shared.settings.port),
            listening: self.listening().map(|a| a.to_string()),
            error: self.error.lock().unwrap().clone(),
            cert_pin: pin,
            publisher_key: crate::armory::localrepo::device_key(&self.shared.paths),
            devices: self.shared.devices.lock().unwrap().views().len(),
            pair_code_until: self.shared.codes.lock().unwrap().live_until(now_ms()),
            notices,
            queued_notices: self.shared.notices.lock().unwrap().queued(),
        }
    }

    /// A new one-time code and the QR payload. Sharing must be on and listening. Makes the device key if there is none.
    pub fn pair(&self) -> io::Result<PairOffer> {
        let Some(addr) = self.listening() else {
            return Err(io::Error::other("turn on Share My apps with my phone first"));
        };
        let key = crate::armory::devicekey::DeviceKey::load_or_create(&self.shared.paths).map_err(|e| io::Error::other(e.to_string()))?.public_line();
        let pin = tls::pin_of(&std::fs::read(self.dir().join(tls::CERT_FILE))?);
        let lan = self.share().lan;
        let endpoints = if lan { rank(&route_sources(), addr.port()) } else { Vec::new() };
        let endpoints = if endpoints.is_empty() { vec![format!("https://127.0.0.1:{}", addr.port())] } else { endpoints };
        let (code, expires_at) = self.shared.codes.lock().unwrap().issue(now_ms());
        let name = self.shared.name();
        let payload = payload(&endpoints, &pin, &code);
        Ok(PairOffer { payload, code, expires_at, endpoints, cert_pin: pin, publisher_key: key, name })
    }

    /// Drops the live pairing code (the dialog closed).
    pub fn cancel_pair(&self) {
        self.shared.codes.lock().unwrap().cancel();
    }

    pub fn devices(&self) -> Vec<DeviceView> {
        self.shared.devices.lock().unwrap().views()
    }

    /// Deletes the device and closes its connections; its next request is refused. `false` = no such device.
    pub fn revoke(&self, device_id: &str) -> io::Result<bool> {
        let removed = self.shared.devices.lock().unwrap().remove(device_id)?;
        self.shared.close_connections(|d| d == Some(device_id));
        self.shared.rate.lock().unwrap().remove(device_id);
        self.shared.notices.lock().unwrap().drop_device(device_id)?;
        Ok(removed)
    }

    /// "Reset phone sharing": every device is deleted and the TLS certificate is re-made (old pins point at nothing).
    pub fn reset(&self) -> io::Result<Status> {
        self.shared.devices.lock().unwrap().clear()?;
        self.shared.notices.lock().unwrap().clear()?;
        self.shared.codes.lock().unwrap().cancel();
        self.shared.close_connections(|_| true);
        let was_running = self.listening().is_some();
        self.stop();
        tls::Identity::remake(&self.dir())?;
        if was_running {
            self.restart(self.share());
        }
        Ok(self.status())
    }
}

// ---- PUSH-1: notices for the paired phones ----------------------------------------------------------------------------------

/// Sent when "Send notifications to my phone" is off.
pub const NOTICES_OFF: &str = "Send notifications to my phone is off; turn it on in Settings > Your phone";
/// Sent when no phone is paired.
pub const NO_PHONE: &str = "No phone is paired with this PC; pair one in Settings > Your phone first";

impl Shared {
    fn share(&self) -> Share {
        std::fs::read(dir_of(&self.paths).join("share.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Queues `n` for every paired device when sharing and notices are on; how many devices got it.
    fn notify(&self, n: &notices::NewNotice) -> io::Result<usize> {
        let share = self.share();
        if !share.enabled || !share.notices {
            return Ok(0);
        }
        let devices: Vec<String> = self.devices.lock().unwrap().views().into_iter().map(|d| d.id).collect();
        let s = &self.settings;
        self.notices.lock().unwrap().push(&devices, n, now_ms(), s.notices_per_device, s.notice_ttl_ms)
    }

    pub(crate) fn pending_notices(&self, device: &str) -> Vec<notices::Notice> {
        self.notices.lock().unwrap().pending(device, now_ms(), self.settings.notice_ttl_ms)
    }

    pub(crate) fn ack_notices(&self, device: &str, ids: &[String]) -> io::Result<usize> {
        self.notices.lock().unwrap().ack(device, ids)
    }

    /// One look at "My apps": a notice for each new app or version since the last look. The first look (no
    /// catalog-seen.json yet) only records what is there.
    fn scan_my_apps(&self) -> io::Result<usize> {
        let paths = &self.paths;
        let (Some(dir), Some(key)) = (repo::find(paths, &self.settings.repo), crate::armory::localrepo::device_key(paths)) else { return Ok(0) };
        let armory = crate::armory::Settings::load(paths);
        let now = notices::snapshot(&dir, &key, armory.max_catalog_bytes, armory.max_feed_bytes)?;
        let pc = dir_of(paths);
        let mut sent = 0;
        if let Some(before) = notices::load_seen(&pc) {
            if before == now {
                return Ok(0);
            }
            for n in notices::changes(&before, &now) {
                sent += self.notify(&n)?;
            }
        }
        notices::save_seen(&pc, &now)?;
        Ok(sent)
    }
}

impl PcRepo {
    /// PUSH-1: "Send notifications to my phone" on or off (kept in share.json; sharing itself is not changed).
    pub fn set_notices(&self, on: bool) -> io::Result<Status> {
        let share = Share { notices: on, ..self.share() };
        std::fs::create_dir_all(self.dir())?;
        crate::store::write_atomic(&self.dir().join("share.json"), (serde_json::to_string_pretty(&share).unwrap() + "\n").as_bytes())?;
        Ok(self.status())
    }

    /// PUSH-1: queues `n` for every paired phone, when sharing and "Send notifications to my phone" are on. Returns how many
    /// phones will get it (0 when off or none is paired).
    pub fn notify(&self, n: &notices::NewNotice) -> io::Result<usize> {
        self.shared.notify(n)
    }

    /// PUSH-1: "Send a test to your phone". Refused, in a plain sentence, when it would reach no phone.
    pub fn send_test(&self) -> io::Result<usize> {
        let share = self.share();
        if !share.enabled {
            return Err(io::Error::other("turn on Share My apps with my phone first"));
        }
        if !share.notices {
            return Err(io::Error::other(NOTICES_OFF));
        }
        if self.devices().is_empty() {
            return Err(io::Error::other(NO_PHONE));
        }
        let name = self.shared.name();
        self.notify(&notices::NewNotice {
            kind: notices::KIND_TEST.into(),
            title: format!("Test from {name}"),
            text: "Notifications from your PC reach this phone, even while BattalionOS is closed.".into(),
            tag: Some("pc-test".into()),
            route: None,
        })
    }

    /// The notices waiting for `device` (what `GET /v1/notices` answers it).
    pub fn pending_notices(&self, device: &str) -> Vec<notices::Notice> {
        self.shared.pending_notices(device)
    }

    /// One look at "My apps" now (the watcher does this every `pcRepo.noticeScanMs` while sharing is on).
    pub fn scan_my_apps(&self) -> io::Result<usize> {
        self.shared.scan_my_apps()
    }

    fn start_watcher(&self) {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let shared = self.shared.clone();
        let every = std::time::Duration::from_millis(self.shared.settings.notice_scan_ms.max(1_000));
        let h = std::thread::Builder::new().name("pc-repo-notices".into()).spawn(move || loop {
            let _ = shared.scan_my_apps();
            if !matches!(rx.recv_timeout(every), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
                break;
            }
        });
        if let Ok(h) = h {
            *self.watcher.lock().unwrap() = Some((tx, h));
        }
    }
}

impl Drop for PcRepo {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `%XX` for everything but the unreserved characters.
fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The short `battalion://pair?v=2` text (PCREPO-8; module doc). `cert_pin` is the hex pin; the QR carries it as base64url.
pub fn payload(endpoints: &[String], cert_pin: &str, code: &str) -> String {
    // `:` and `[ ]` stay as they are (a host:port, or a bracketed IPv6 address); anything else is %-encoded.
    let eps: Vec<String> = endpoints.iter().map(|e| enc(&short_endpoint(e)).replace("%3A", ":").replace("%5B", "[").replace("%5D", "]")).collect();
    let code: String = code.chars().filter(|c| *c != '-').collect();
    format!("{QR_SCHEME}?v=2&e={}&c={}&k={}", eps.join(","), pin_b64url(cert_pin), enc(&code))
}

/// `https://host:18994` -> `host`; another port is kept (`host:port`).
fn short_endpoint(e: &str) -> String {
    let rest = e.trim().trim_end_matches('/').trim_start_matches("https://");
    rest.strip_suffix(&format!(":{DEFAULT_PORT}")).unwrap_or(rest).to_string()
}

/// The hex SHA-256 pin as unpadded base64url (43 characters).
fn pin_b64url(hex: &str) -> String {
    use base64::Engine;
    let bytes: Vec<u8> = (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The local addresses the PC would use toward the home network and toward Tailscale. A UDP `connect` only picks a
/// route; nothing is sent.
fn route_sources() -> Vec<IpAddr> {
    ["8.8.8.8:53", "100.100.100.100:53"]
        .iter()
        .filter_map(|t| {
            let s = UdpSocket::bind("0.0.0.0:0").ok()?;
            s.connect(t).ok()?;
            Some(s.local_addr().ok()?.ip())
        })
        .collect()
}

/// Endpoints ranked home network (private, link-local) first, then Tailscale; anything else (public, loopback,
/// unspecified) is left out.
pub fn rank(ips: &[IpAddr], port: u16) -> Vec<String> {
    let home = |ip: &IpAddr| match peers::normal(*ip) {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(_) => false,
    };
    let mut out: Vec<String> = Vec::new();
    for ip in ips.iter().filter(|ip| home(ip)).chain(ips.iter().filter(|ip| peers::is_tailscale(**ip))) {
        let e = format!("https://{}:{port}", peers::normal(*ip));
        if !out.contains(&e) {
            out.push(e);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_is_short_versioned_and_carries_no_name_or_key() {
        let home = std::net::Ipv4Addr::new(192, 168, 1, 20);
        let p = payload(&[format!("https://{home}:18994"), "https://100.101.102.103:18995".into()], &"ff".repeat(32), "ABCD-EFGH-JKMN-PQRS");
        assert_eq!(p, format!("battalion://pair?v=2&e={home},100.101.102.103:18995&c=__________________________________________8&k=ABCDEFGHJKMNPQRS"));
        assert!(p.len() <= 150, "{} chars: {p}", p.len());
    }

    #[test]
    fn endpoints_rank_home_then_tailscale_and_drop_public() {
        let home = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 20));
        let ips: Vec<IpAddr> = vec!["100.101.102.103".parse().unwrap(), "8.8.8.8".parse().unwrap(), home, "127.0.0.1".parse().unwrap(), home];
        assert_eq!(rank(&ips, 18994), vec![format!("https://{home}:18994"), "https://100.101.102.103:18994".to_string()]);
    }

    #[test]
    fn defaults_are_off_and_the_design_port() {
        let s = Settings::default();
        assert_eq!((s.port, s.repo.as_str(), s.pair_code_ttl_ms, s.max_connections, s.requests_per_minute, s.pair_attempts_per_minute), (18994, "My apps", 600_000, 8, 120, 5));
        assert_eq!(Share::default(), Share { enabled: false, lan: false, notices: true });
        assert_eq!((s.notices_per_device, s.notice_ttl_ms, s.notice_scan_ms), (100, 604_800_000, 60_000));
    }
}
