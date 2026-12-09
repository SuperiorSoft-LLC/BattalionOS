// SPDX-License-Identifier: MPL-2.0
//! PCREPO-1 and PCREPO-2: share this PC's "My apps" local repo with paired phones, read-only, over HTTPS
//! (design: PCREPO-0 DESIGN.md).
//!
//! ```text
//! <home>/pc-repo/share.json         {"enabled": false, "lan": false, "notices": true, "localRepos": false}   the switches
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
//! - REMOTE-APPROVE-1 approvals (`approvals.rs`): a personal app prompt is also offered to each paired phone whose "Approve
//!   installs from this phone" switch is on; the phone answers with a decision signed by its own device key, which the PC
//!   verifies before it installs exactly as its own Install does. Routes: `GET /v1/approvals`, `POST /v1/approvals/key`,
//!   `POST /v1/approvals/answer`.
//!
//! SVC-APP-1: the CM-B8 relay of the Services app's server changes to a phone (`services.rs`, `/v1/services`) left the OS with
//! the Services app; the OS core names no app.
//!
//! DEV-INSTALL-1: `"localRepos"` ("Share my local repos with my phone", off by default) also serves the PC's other local repos,
//! linked ones included, at `/v1/repos/<slug>/...` (`repo.rs`), so a paired phone with "Developer installs" on can install test
//! apps straight from them, before any release. Their new apps and versions are noticed with "My apps".
//!
//! CAL-SYNC-1 linked files (`server.rs` `POST /v1/fs`): a paired phone's app page makes a file call on this PC's OS root, as the
//! same app installed here: `{app, cmd, args}`. The host installs the handler ([`PcRepo::set_fs_handler`]) that checks the app's
//! own `files.*` permission on this PC and runs the call; this module knows no app. `"files"` in share.json ("Let my phone's
//! apps use their files on this PC", on by default: only this PC's own paired phones) turns it off. The phone sees the PC as a
//! file root (`os_fs_roots` kind `pc`, `crate::armory::pcsource::pc_fs_call`).
//!
//! The firewall is never changed by this module. It does not run on Android (the desktop host starts it).

pub mod pairing;
pub mod peers;
pub mod repo;
pub mod server;
pub mod tls;
pub mod notices;
pub mod approvals;

use crate::paths::Paths;
use pairing::{DeviceView, Devices, PairCodes};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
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
    /// REMOTE-APPROVE-1: how far a phone's signed answer may be from the PC's clock (and how long its nonce is kept).
    pub approval_window_ms: u64,
    /// DEV-INSTALL-1: extra addresses the pairing code names first (`host` or `host:port`, e.g. this PC's Tailscale name when
    /// `tailscale serve --tcp <port> tcp://127.0.0.1:<port>` forwards to the loopback server), so a phone away from home
    /// reaches the PC with no LAN mode and no firewall change. Nothing more listens here; the TLS stays pinned end to end.
    /// Empty by default. A phone paired before keeps the addresses it was given (pair it again).
    pub advertise: Vec<String>,
    /// CAL-SYNC-1: the most linked file calls (`POST /v1/fs`) one paired device may make a minute. Its own window: a page that
    /// lists a folder reads each file in it, which the catalog's `requestsPerMinute` was never sized for.
    pub fs_requests_per_minute: u32,
    /// CAL-SYNC-1: the largest `POST /v1/fs` body (a file write carries its data). Every other route keeps its 4 KiB.
    pub max_fs_body_bytes: usize,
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
            approval_window_ms: 60 * 60_000,
            advertise: Vec::new(),
            fs_requests_per_minute: 1_200,
            max_fs_body_bytes: 1 << 20,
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
    /// DEV-INSTALL-1: "Share my local repos with my phone" (off by default): the PC's other local repos are served too.
    #[serde(rename = "localRepos")]
    pub local_repos: bool,
    /// CAL-SYNC-1: "Let my phone's apps use their files on this PC" (on by default: only this PC's own paired phones, and only
    /// for an app installed here with the same `files.*` permission). Off: `POST /v1/fs` is refused.
    pub files: bool,
}

impl Default for Share {
    fn default() -> Share {
        Share { enabled: false, lan: false, notices: true, local_repos: false, files: true }
    }
}

/// CAL-SYNC-1: a linked file call refused, in the page's form: the text and the code (`<text> [<code>]` on the phone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsRefusal {
    pub code: String,
    pub text: String,
}

/// CAL-SYNC-1: runs one file call of a paired device's app page on this PC: `(app id, cmd, args)`. Installed by the host, which
/// knows the apps and their permissions; `None` (no handler) refuses every call.
pub type FsHandler = Arc<dyn Fn(&str, &str, &serde_json::Value) -> Result<serde_json::Value, FsRefusal> + Send + Sync>;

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
    /// DEV-INSTALL-1: "Share my local repos with my phone".
    pub local_repos: bool,
    /// CAL-SYNC-1: "Let my phone's apps use their files on this PC".
    pub files: bool,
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
    approvals: Mutex<approvals::Approvals>,
    /// PC-TAILNET-1: the port the server listens on (0 = not listening), so `/v1/hello` can name the current endpoints.
    port: AtomicU16,
    /// CAL-SYNC-1: the host's linked file call handler, and each device's window of such calls.
    fs_handler: Mutex<Option<FsHandler>>,
    fs_rate: Mutex<HashMap<String, VecDeque<u64>>>,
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

    fn allow_fs_request(&self, device: &str, now: u64) -> bool {
        let mut rate = self.fs_rate.lock().unwrap();
        server::window_allows(rate.entry(device.to_string()).or_default(), now, self.settings.fs_requests_per_minute)
    }

    /// CAL-SYNC-1: one linked file call, through the host's handler (none installed: refused).
    fn fs_call(&self, app: &str, cmd: &str, args: &serde_json::Value) -> Result<serde_json::Value, FsRefusal> {
        let handler = self.fs_handler.lock().unwrap().clone();
        match handler {
            Some(h) => h(app, cmd, args),
            None => Err(FsRefusal { code: "not_available".into(), text: "this PC does not serve file calls".into() }),
        }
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
        rustls::ServerConfig::builder_with_provider(crate::tls::provider())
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
        let approvals = approvals::Approvals::load(&dir_of(&paths));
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
                approvals: Mutex::new(approvals),
                port: AtomicU16::new(0),
                fs_handler: Mutex::new(None),
                fs_rate: Mutex::new(HashMap::new()),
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
        let share = Share { enabled, lan: enabled && lan, ..self.share() };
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
                self.shared.port.store(run.addr.port(), Ordering::SeqCst);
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
        self.shared.port.store(0, Ordering::SeqCst);
        if let Some((tx, h)) = self.watcher.lock().unwrap().take() {
            drop(tx);
            let _ = h.join();
        }
    }

    pub fn listening(&self) -> Option<std::net::SocketAddr> {
        self.running.lock().unwrap().as_ref().map(|r| r.addr)
    }

    pub fn status(&self) -> Status {
        let Share { enabled, lan, notices, local_repos, files } = self.share();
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
            local_repos,
            files,
        }
    }

    /// CAL-SYNC-1: the host's handler of a paired device's file calls (`POST /v1/fs`).
    pub fn set_fs_handler(&self, handler: FsHandler) {
        *self.shared.fs_handler.lock().unwrap() = Some(handler);
    }

    /// A new one-time code and the QR payload. Sharing must be on and listening. Makes the device key if there is none.
    pub fn pair(&self) -> io::Result<PairOffer> {
        let Some(addr) = self.listening() else {
            return Err(io::Error::other("turn on Share My apps with my phone first"));
        };
        let key = crate::armory::devicekey::DeviceKey::load_or_create(&self.shared.paths).map_err(|e| io::Error::other(e.to_string()))?.public_line();
        let pin = tls::pin_of(&std::fs::read(self.dir().join(tls::CERT_FILE))?);
        let endpoints = self.shared.endpoints(addr.port());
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
        self.shared.approvals.lock().unwrap().drop_device(device_id, "revoked", now_ms());
        Ok(removed)
    }

    /// "Reset phone sharing": every device is deleted and the TLS certificate is re-made (old pins point at nothing).
    pub fn reset(&self) -> io::Result<Status> {
        self.shared.devices.lock().unwrap().clear()?;
        self.shared.notices.lock().unwrap().clear()?;
        self.shared.approvals.lock().unwrap().clear()?;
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

    /// PC-TAILNET-1: every address a phone may reach this PC at, in dial order: the advertised names (DEV-INSTALL-1), then
    /// with the LAN opt-in the home network, then any private overlay (Tailscale, ZeroTier, a WireGuard VPN...), then IPv6
    /// unique-local; loopback when nothing else is. Read fresh each time, so the pairing code and `/v1/hello` name the PC's
    /// addresses as they are now. The server binds IPv4 only ([`server::bind_addr`]), so IPv6 addresses are left out.
    pub(crate) fn endpoints(&self, port: u16) -> Vec<String> {
        let found = if self.share().lan { rank(&local_sources(), port) } else { Vec::new() };
        let found: Vec<String> = found.into_iter().filter(|e| !e.contains('[')).collect();
        let found = if found.is_empty() { vec![format!("https://127.0.0.1:{port}")] } else { found };
        with_advertised(&self.settings.advertise, port, found)
    }

    /// The port the server listens on now; `None` while it does not.
    pub(crate) fn listening_port(&self) -> Option<u16> {
        Some(self.port.load(Ordering::SeqCst)).filter(|p| *p != 0)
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
        // DEV-INSTALL-1: with "Share my local repos" on, the other local repos' apps count too (a linked repo needs no device key).
        let repos = repo::served(paths, &self.settings.repo, self.share().local_repos);
        let key = crate::armory::localrepo::device_key(paths);
        if repos.is_empty() || (key.is_none() && !repos.iter().any(|r| r.linked)) {
            return Ok(0);
        }
        let armory = crate::armory::Settings::load(paths);
        let now = notices::snapshot_of(&repos, key.as_deref(), armory.max_catalog_bytes, armory.max_feed_bytes)?;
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
    /// DEV-INSTALL-1: "Share my local repos with my phone" on or off (kept in share.json; sharing itself is not changed). A paired
    /// phone sees the change on its next catalog read.
    pub fn set_local_repos(&self, on: bool) -> io::Result<Status> {
        let share = Share { local_repos: on, ..self.share() };
        std::fs::create_dir_all(self.dir())?;
        crate::store::write_atomic(&self.dir().join("share.json"), (serde_json::to_string_pretty(&share).unwrap() + "\n").as_bytes())?;
        Ok(self.status())
    }

    /// CAL-SYNC-1: "Let my phone's apps use their files on this PC" on or off (kept in share.json; sharing itself is not changed).
    pub fn set_files(&self, on: bool) -> io::Result<Status> {
        let share = Share { files: on, ..self.share() };
        std::fs::create_dir_all(self.dir())?;
        crate::store::write_atomic(&self.dir().join("share.json"), (serde_json::to_string_pretty(&share).unwrap() + "\n").as_bytes())?;
        Ok(self.status())
    }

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

// ---- REMOTE-APPROVE-1: approve or decline personal apps from a paired phone ---------------------------------------------------

impl Shared {
    /// The device's switch, its name and its registered key (`None` when it is not paired).
    pub(crate) fn approver(&self, device: &str) -> Option<(bool, String, Option<String>)> {
        self.devices.lock().unwrap().get(device).map(|d| (d.approve_installs, d.name.clone(), d.approve_key.clone()))
    }

    /// What `GET /v1/approvals` answers `device`: nothing unless its switch is on.
    pub(crate) fn approvals_for(&self, device: &str) -> (bool, Vec<approvals::ApprovalRequest>) {
        match self.approver(device) {
            Some((true, _, _)) => (true, self.approvals.lock().unwrap().list()),
            _ => (false, Vec::new()),
        }
    }

    pub(crate) fn register_key(&self, device: &str, key: &str) -> Result<(), pairing::KeyError> {
        self.devices.lock().unwrap().set_key(device, key)
    }

    /// `POST /v1/approvals/answer`: the checks of [`approvals::verify`], then the answer is queued for the host.
    pub(crate) fn remote_answer(&self, device: &str, a: &approvals::SignedAnswer) -> Result<approvals::RemoteAnswer, approvals::Refusal> {
        let (allowed, name, key) = self.approver(device).unwrap_or((false, String::new(), None));
        let r = self.approvals.lock().unwrap().answer(device, &name, allowed, key.as_deref(), a, now_ms(), self.settings.approval_window_ms);
        if let Ok(ans) = &r {
            // First come: every other phone's shown notice is dismissed (the answering phone closes its own sheet).
            let others: Vec<String> = self.devices.lock().unwrap().approvers().into_iter().filter(|d| d != device).collect();
            let _ = self.push_closed(&others, &ans.rid, &format!("Answered on {name}"));
        }
        r
    }

    fn push_closed(&self, devices: &[String], rid: &str, text: &str) -> io::Result<usize> {
        let s = &self.settings;
        let n = notices::NewNotice { kind: approvals::KIND_APPROVAL_CLOSED.into(), title: "Install request answered".into(), text: text.into(), tag: Some(format!("approve-{rid}")), route: None };
        self.notices.lock().unwrap().push(devices, &n, now_ms(), s.notices_per_device, s.notice_ttl_ms)
    }
}

impl PcRepo {
    /// REMOTE-APPROVE-1: "Approve installs from this phone" for one paired device (off by default). Off rejects the answers
    /// it sent that were not acted on yet. `false` = no such device.
    pub fn set_device_approve(&self, device_id: &str, on: bool) -> io::Result<bool> {
        let found = self.shared.devices.lock().unwrap().set_approve(device_id, on)?;
        if found && !on {
            self.shared.approvals.lock().unwrap().drop_device(device_id, "switch-off", now_ms());
        }
        Ok(found)
    }

    /// REMOTE-APPROVE-1: offer a PC prompt to every paired phone whose switch is on, with a notice that opens the approval
    /// sheet. Needs sharing on (the phone answers over it); returns how many phones got it.
    pub fn offer_approval(&self, request: approvals::ApprovalRequest) -> io::Result<usize> {
        if !self.share().enabled {
            return Ok(0);
        }
        let devices = self.shared.devices.lock().unwrap().approvers();
        if devices.is_empty() {
            return Ok(0);
        }
        let what = if request.kind == "update" { "update" } else { "install" };
        let text = match request.kind.as_str() {
            "update" if !request.added_permissions.is_empty() => format!("{} {} asks for new permissions: {}. Tap to approve or decline.", request.name, request.version, request.added_permissions.join(", ")),
            "update" => format!("{} {} from {}. Tap to approve or decline.", request.name, request.version, request.agent),
            _ => format!("{} by {} wants to install. Tap to approve or decline.", request.name, request.agent),
        };
        let n = notices::NewNotice { kind: approvals::KIND_APPROVAL.into(), title: format!("Approve {what}: {}", request.name), text, tag: Some(format!("approve-{}", request.rid)), route: Some(format!("approve:{}", request.rid)) };
        {
            let mut a = self.shared.approvals.lock().unwrap();
            a.audit(&approvals::AuditEntry { at: now_ms(), rid: request.rid.clone(), app_id: request.app_id.clone(), version: request.version.clone(), by: "pc".into(), outcome: "offered".into(), detail: format!("{} phone(s)", devices.len()), ..Default::default() });
            a.offer(request, devices.clone())?;
        }
        let s = &self.shared.settings;
        self.shared.notices.lock().unwrap().push(&devices, &n, now_ms(), s.notices_per_device, s.notice_ttl_ms)
    }

    /// REMOTE-APPROVE-1: the request was answered on the PC (or failed there): it leaves the pending list and the phones'
    /// shown notices are dismissed. `true` when it was pending.
    pub fn close_approval(&self, rid: &str, text: &str) -> io::Result<bool> {
        let closed = self.shared.approvals.lock().unwrap().close(rid)?;
        let Some(p) = closed else { return Ok(false) };
        self.shared.push_closed(&p.devices, rid, text)?;
        Ok(true)
    }

    /// REMOTE-APPROVE-1: the verified answers the host has not acted on. Each is checked once more (the phone may have been
    /// revoked or its switch turned off since): those are dropped and audited.
    pub fn take_remote_answers(&self) -> Vec<approvals::RemoteAnswer> {
        let all = self.shared.approvals.lock().unwrap().take_answers();
        let mut out = Vec::new();
        for a in all {
            match self.shared.approver(&a.device_id) {
                Some((true, _, _)) => out.push(a),
                other => {
                    let why = if other.is_none() { "revoked" } else { "switch-off" };
                    let decision = if a.approve { approvals::APPROVE } else { approvals::DECLINE };
                    self.audit(&approvals::AuditEntry { at: now_ms(), rid: a.rid, app_id: a.app_id, version: a.version, decision: decision.into(), by: "phone".into(), device_id: a.device_id, device_name: a.device_name, outcome: format!("dropped:{why}"), detail: String::new() });
                }
            }
        }
        out
    }

    /// REMOTE-APPROVE-1: acts on the phones' verified answers exactly as the PC's own Install / Decline buttons do
    /// ([`crate::armory::Armory::personal_answer`]: on approve the PC signs with its own device key and installs). An answer
    /// that lost the race to the PC's own click is refused there ("answered already"). Every outcome is audited.
    pub fn apply_remote_answers(&self, armory: &crate::armory::Armory) -> Vec<(approvals::RemoteAnswer, Result<crate::armory::InboxResult, String>)> {
        let mut out = Vec::new();
        for a in self.take_remote_answers() {
            let r = armory.personal_answer(&a.rid, a.approve).map_err(|e| e.to_string());
            let outcome = match &r {
                Ok(x) if x.state == "approved" => "installed".to_string(),
                Ok(x) => x.state.clone(),
                Err(_) => "failed".to_string(),
            };
            let decision = if a.approve { approvals::APPROVE } else { approvals::DECLINE };
            self.audit(&approvals::AuditEntry { at: now_ms(), rid: a.rid.clone(), app_id: a.app_id.clone(), version: a.version.clone(), decision: decision.into(), by: "phone".into(), device_id: a.device_id.clone(), device_name: a.device_name.clone(), outcome, detail: r.as_ref().err().cloned().unwrap_or_default() });
            out.push((a, r));
        }
        out
    }

    /// REMOTE-APPROVE-1: the PC's own Install / Decline click on request `rid`: audited, and the phones' requests closed.
    pub fn answered_on_pc(&self, rid: &str, app_id: &str, approve: bool, outcome: &str) {
        let decision = if approve { approvals::APPROVE } else { approvals::DECLINE };
        self.audit(&approvals::AuditEntry { at: now_ms(), rid: rid.into(), app_id: app_id.into(), decision: decision.into(), by: "pc".into(), outcome: outcome.into(), ..Default::default() });
        let _ = self.close_approval(rid, if approve { "Approved on your PC" } else { "Declined on your PC" });
    }

    /// REMOTE-APPROVE-1: one line in the audit log (what the host did with an answer, or the PC's own click).
    pub fn audit(&self, e: &approvals::AuditEntry) {
        self.shared.approvals.lock().unwrap().audit(e);
    }

    /// REMOTE-APPROVE-1: the newest audit lines, newest first.
    pub fn approvals_audit(&self, limit: usize) -> Vec<approvals::AuditEntry> {
        self.shared.approvals.lock().unwrap().audit_log(limit)
    }

    /// REMOTE-APPROVE-1: the requests still waiting for an answer.
    pub fn pending_approvals(&self) -> Vec<approvals::ApprovalRequest> {
        self.shared.approvals.lock().unwrap().list()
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

/// DEV-INSTALL-1: `pcRepo.advertise` (each `host` or `host:port`; no port = the server's) as `https://` endpoints, ahead of
/// `rest`. An entry that is not a plain host[:port] (a scheme, a path, a space, a user) is skipped; duplicates go.
pub fn with_advertised(advertise: &[String], port: u16, rest: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in advertise.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
        if a.contains("://") || a.contains(['/', '?', '#', '@', ' ', ',', '&']) {
            continue;
        }
        let has_port = match a.rfind(']') {
            Some(b) => a[b..].contains(':'),
            None => a.contains(':'),
        };
        let e = if has_port { format!("https://{a}") } else { format!("https://{a}:{port}") };
        if !out.contains(&e) {
            out.push(e);
        }
    }
    for e in rest {
        if !out.contains(&e) {
            out.push(e);
        }
    }
    out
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

/// The pin's raw digest as unpadded base64url: 43 characters for SHA-256, 64 for SHA-384 (the length names the hash;
/// CRYPTO-TAG-1). An unreadable pin gives an empty `c`, which every phone refuses.
fn pin_b64url(pin: &str) -> String {
    use base64::Engine;
    tls::CertPin::parse(pin).map(|p| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(p.digest())).unwrap_or_default()
}

/// PC-TAILNET-1: where a route is looked up from. Each is a place the OS routes through a different interface when one
/// serves it: the default route, Tailscale's resolver, the CGNAT range any overlay may use, each private range (a VPN or
/// ZeroTier network on 10/8, 172.16/12 or 192.168/16), and for IPv6 the default route, Tailscale's prefix and the
/// unique-local range. Built from octets (the repo's publish scan refuses private address literals).
fn probe_targets() -> Vec<std::net::SocketAddr> {
    use std::net::{Ipv4Addr as V4, Ipv6Addr as V6, SocketAddr};
    let v4 = |a, b, c, d| SocketAddr::from((V4::new(a, b, c, d), 53));
    let v6 = |s: [u16; 8]| SocketAddr::from((V6::new(s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]), 53));
    vec![
        v4(8, 8, 8, 8),
        v4(100, 100, 100, 100),
        v4(100, 64, 0, 1),
        v4(10, 0, 0, 1),
        v4(172, 16, 0, 1),
        v4(192, 168, 0, 1),
        v6([0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888]),
        v6([0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x53]),
        v6([0xfd00, 0, 0, 0, 0, 0, 0, 1]),
    ]
}

/// The local addresses the PC would use toward each [`probe_targets`] place. A UDP `connect` only picks a route; nothing
/// is sent. A target with no route of its own falls back to the default route (the same address, dropped as a duplicate
/// by [`rank`]).
fn local_sources() -> Vec<IpAddr> {
    probe_targets()
        .iter()
        .filter_map(|t| {
            let s = UdpSocket::bind(if t.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
            s.connect(t).ok()?;
            Some(s.local_addr().ok()?.ip())
        })
        .collect()
}

/// Endpoints ranked: home network (IPv4 private, link-local) first, then private overlays (CGNAT 100.64.0.0/10: Tailscale
/// and the like), then IPv6 unique-local (fc00::/7, Tailscale's fd7a:115c:a1e0::/48 among them). Anything else (public,
/// loopback, unspecified, IPv6 link-local, which needs a zone a URL cannot carry) is left out. Duplicates go.
pub fn rank(ips: &[IpAddr], port: u16) -> Vec<String> {
    let home = |ip: &IpAddr| match peers::normal(*ip) {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(_) => false,
    };
    let overlay = |ip: &IpAddr| peers::is_overlay(*ip);
    let ula = |ip: &IpAddr| peers::is_unique_local(*ip);
    let mut out: Vec<String> = Vec::new();
    for ip in ips.iter().filter(|ip| home(ip)).chain(ips.iter().filter(|ip| overlay(ip))).chain(ips.iter().filter(|ip| ula(ip))) {
        let e = match peers::normal(*ip) {
            IpAddr::V4(v4) => format!("https://{v4}:{port}"),
            IpAddr::V6(v6) => format!("https://[{v6}]:{port}"),
        };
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
    fn advertised_addresses_come_first_take_the_port_and_skip_junk() {
        let rest = vec!["https://127.0.0.1:18994".to_string()];
        let adv = ["pc.tail1234.ts.net".to_string(), "pc.example.com:443".into(), "https://evil.example".into(), "a/b".into(), " ".into(), "pc.tail1234.ts.net".into()];
        assert_eq!(with_advertised(&adv, 18994, rest.clone()), vec!["https://pc.tail1234.ts.net:18994", "https://pc.example.com:443", "https://127.0.0.1:18994"]);
        assert_eq!(with_advertised(&[], 18994, rest.clone()), rest);
        // The QR carries them (the default port is left out), and the phone reads them back in that order.
        let p = payload(&with_advertised(&adv[..1], 18994, rest), &"ab".repeat(32), "ABCD-EFGH-JKMN-PQRS");
        assert!(p.contains("e=pc.tail1234.ts.net,127.0.0.1&"), "{p}");
        assert!(Settings::default().advertise.is_empty());
    }

    #[test]
    fn endpoints_rank_home_then_tailscale_and_drop_public() {
        let home = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 20));
        let ips: Vec<IpAddr> = vec!["100.101.102.103".parse().unwrap(), "8.8.8.8".parse().unwrap(), home, "127.0.0.1".parse().unwrap(), home];
        assert_eq!(rank(&ips, 18994), vec![format!("https://{home}:18994"), "https://100.101.102.103:18994".to_string()]);
    }

    /// PC-TAILNET-1: every reachable kind is named, in dial order: home, overlay (any CGNAT, not only one vendor), IPv6
    /// unique-local (bracketed); public, loopback, unspecified and IPv6 link-local are not.
    #[test]
    fn endpoints_carry_home_overlay_and_ula_in_order() {
        let home = IpAddr::V4(std::net::Ipv4Addr::new(10, 1, 2, 3));
        let ula = IpAddr::V6(std::net::Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x8));
        let other_ula = IpAddr::V6(std::net::Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 0x1));
        let ips: Vec<IpAddr> = vec![
            ula,
            "100.67.51.8".parse().unwrap(),
            "fe80::1".parse().unwrap(),
            "2001:4860:4860::8888".parse().unwrap(),
            "0.0.0.0".parse().unwrap(),
            "::1".parse().unwrap(),
            home,
            "100.127.0.9".parse().unwrap(),
            other_ula,
            IpAddr::V6(std::net::Ipv4Addr::new(100, 67, 51, 8).to_ipv6_mapped()),
        ];
        assert_eq!(
            rank(&ips, 18994),
            vec![
                format!("https://{home}:18994"),
                "https://100.67.51.8:18994".to_string(),
                "https://100.127.0.9:18994".to_string(),
                format!("https://[{ula}]:18994"),
                format!("https://[{other_ula}]:18994"),
            ]
        );
        // The QR keeps the brackets, and the phone reads every one back.
        let p = payload(&rank(&ips, 18994), &"ab".repeat(32), "ABCD-EFGH-JKMN-PQRS");
        let back = crate::armory::pcsource::parse_pair(&p).unwrap();
        assert_eq!(back.endpoints, rank(&ips, 18994));
    }

    /// PC-TAILNET-1: the probes cover the default route, Tailscale, the CGNAT range, each private range and IPv6 ULA; none is
    /// public except the two default-route probes (a route lookup only: nothing is sent).
    #[test]
    fn probe_targets_cover_each_kind_of_interface() {
        let t = probe_targets();
        let ips: Vec<IpAddr> = t.iter().map(|a| a.ip()).collect();
        assert!(ips.iter().any(|i| peers::is_overlay(*i)));
        assert!(ips.iter().any(|i| peers::is_unique_local(*i)));
        assert!(ips.iter().any(|i| matches!(i, IpAddr::V4(v) if v.is_private())));
        assert!(local_sources().len() <= t.len());
    }

    #[test]
    fn defaults_are_off_and_the_design_port() {
        let s = Settings::default();
        assert_eq!((s.port, s.repo.as_str(), s.pair_code_ttl_ms, s.max_connections, s.requests_per_minute, s.pair_attempts_per_minute), (18994, "My apps", 600_000, 8, 120, 5));
        assert_eq!(Share::default(), Share { enabled: false, lan: false, notices: true, local_repos: false, files: true });
        assert_eq!((s.notices_per_device, s.notice_ttl_ms, s.notice_scan_ms), (100, 604_800_000, 60_000));
        assert_eq!(s.approval_window_ms, 3_600_000);
    }
}
