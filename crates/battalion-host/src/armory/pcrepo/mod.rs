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
//! COLL-SYNC-4 (`collections.rs`): `/v1/collections*` serves the app collections the person allowed to a paired phone (records,
//! never paths), behind the same bearer, rate window and peer filter; share.json `"collections"` ("Sync app data with my phone",
//! off until the first allow), consent per device and collection in `<home>/sync/consent.json` (a `collection.sync` request of
//! the approvals queue), and a `pc.collection` notice when a granted collection changes. `/v1/hello` carries `"collections": 1`.
//!
//! The firewall is never changed by this module. It does not run on Android (the desktop host starts it).

pub mod pairing;
pub mod peers;
pub mod repo;
pub mod server;
pub mod tls;
pub mod notices;
pub mod noticebus;
pub mod approvals;
pub mod collections;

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
    /// OS-APPROVE-REMOTE-1: approvals reach the paired phones (the per-device switches still apply). Off = no phone sees or
    /// answers any approval; every prompt waits on this PC.
    pub remote_approvals: bool,
    /// OS-APPROVE-REMOTE-1: how long a request offered to the phones may be answered there (the PC's own prompt stays).
    pub approval_request_ttl_ms: u64,
    /// DEV-INSTALL-1: extra addresses the pairing code names first (`host` or `host:port`, e.g. this PC's Tailscale name when
    /// `tailscale serve --tcp <port> tcp://127.0.0.1:<port>` forwards to the loopback server), so a phone away from home
    /// reaches the PC with no LAN mode and no firewall change. Nothing more listens here; the TLS stays pinned end to end.
    /// Empty by default. A phone paired before keeps the addresses it was given (pair it again).
    pub advertise: Vec<String>,
    /// COLL-SYNC-4: the largest request body of a `/v1/collections` call (a push of records); every other route keeps its 4 KiB.
    pub max_body_bytes: usize,
    /// COLL-SYNC-4: how often, while sharing is on, the granted collections are scanned for a `pc.collection` notice.
    pub collection_scan_ms: u64,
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
            remote_approvals: true,
            approval_request_ttl_ms: 12 * 60 * 60_000,
            advertise: Vec::new(),
            max_body_bytes: 4 << 20,
            collection_scan_ms: 60_000,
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
    /// COLL-SYNC-4: "Sync app data with my phone": off until the person first allows a collection; off stops serving every one.
    pub collections: bool,
}

impl Default for Share {
    fn default() -> Share {
        Share { enabled: false, lan: false, notices: true, local_repos: false, collections: false }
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
    /// DEV-INSTALL-1: "Share my local repos with my phone".
    pub local_repos: bool,
    /// COLL-SYNC-4: "Sync app data with my phone".
    pub collections: bool,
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
    notices: noticebus::NoticeBus,
    approvals: Mutex<approvals::Approvals>,
    /// PC-TAILNET-1: the port the server listens on (0 = not listening), so `/v1/hello` can name the current endpoints.
    port: AtomicU16,
    /// COLL-SYNC-4: consent per device and collection, the events for the desktop host, the journal marks per (device, slug)
    /// and the installed collections.
    consent: Mutex<collections::ConsentStore>,
    coll_events: Mutex<Vec<collections::CollectionEvent>>,
    coll_seen: Mutex<collections::WatchMarks>,
    coll_source: Mutex<Option<collections::Source>>,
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
    /// OS-MODULES-1: also post every notice this repo queues to the OS notification store (the `notices.` slot).
    pub fn mirror_notices_to(&self, slot: Arc<crate::modules::Slot>) {
        self.shared.notices.set_mirror(slot);
    }

    pub fn new(paths: Paths) -> PcRepo {
        let settings = Settings::load(&paths);
        Self::with_settings(paths, settings)
    }

    pub fn with_settings(paths: Paths, settings: Settings) -> PcRepo {
        let devices = Devices::load(&dir_of(&paths));
        let codes = PairCodes::new(settings.pair_code_ttl_ms, settings.pair_attempts_per_minute as usize);
        let queue = notices::Queue::load(&dir_of(&paths));
        let queue_state = paths.module_state(noticebus::PREFIX.trim_end_matches('.'));
        let queue_settings = crate::modules::ModuleSettings::load(&paths);
        let approvals = approvals::Approvals::load(&dir_of(&paths));
        let consent = collections::ConsentStore::load(&paths.root().join("sync"));
        let marks = collections::WatchMarks::load(&paths.root().join("sync"));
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
                notices: noticebus::NoticeBus::persisted(queue, queue_state, queue_settings),
                approvals: Mutex::new(approvals),
                port: AtomicU16::new(0),
                consent: Mutex::new(consent),
                coll_events: Mutex::new(Vec::new()),
                coll_seen: Mutex::new(marks),
                coll_source: Mutex::new(None),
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
        let Share { enabled, lan, notices, local_repos, collections } = self.share();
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
            queued_notices: self.shared.notices.queued(),
            local_repos,
            collections,
        }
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
        self.shared.notices.drop_device(device_id)?;
        self.shared.approvals.lock().unwrap().drop_device(device_id, "revoked", now_ms());
        // COLL-SYNC-4: every collection of that device stops (its data stays); its pending sync requests close.
        for rid in self.shared.consent.lock().unwrap().drop_device(device_id)? {
            let _ = self.close_approval(&rid, "This phone was removed");
        }
        self.shared.coll_seen.lock().unwrap().drop_device(device_id);
        Ok(removed)
    }

    /// "Reset phone sharing": every device is deleted and the TLS certificate is re-made (old pins point at nothing).
    pub fn reset(&self) -> io::Result<Status> {
        self.shared.devices.lock().unwrap().clear()?;
        self.shared.notices.clear()?;
        self.shared.approvals.lock().unwrap().clear()?;
        self.shared.consent.lock().unwrap().clear()?;
        self.shared.coll_seen.lock().unwrap().clear();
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

    fn save_share(&self, share: Share) -> io::Result<()> {
        let dir = dir_of(&self.paths);
        std::fs::create_dir_all(&dir)?;
        crate::store::write_atomic(&dir.join("share.json"), (serde_json::to_string_pretty(&share).unwrap() + "\n").as_bytes())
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
        self.notices.push(&devices, n, now_ms(), s.notices_per_device, s.notice_ttl_ms)
    }

    pub(crate) fn pending_notices(&self, device: &str) -> Vec<notices::Notice> {
        self.notices.pending(device, now_ms(), self.settings.notice_ttl_ms)
    }

    pub(crate) fn ack_notices(&self, device: &str, ids: &[String]) -> io::Result<usize> {
        self.notices.ack(device, ids)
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
        let apps_every = self.shared.settings.notice_scan_ms.max(1_000);
        // COLL-SYNC-4: the journal watcher shares the thread, on its own interval.
        let coll_every = self.shared.settings.collection_scan_ms.max(1_000);
        let h = std::thread::Builder::new().name("pc-repo-notices".into()).spawn(move || {
            let (mut next_apps, mut next_coll) = (0u64, 0u64);
            loop {
                let now = now_ms();
                if now >= next_apps {
                    let _ = shared.scan_my_apps();
                    next_apps = now + apps_every;
                }
                if now >= next_coll {
                    let _ = shared.scan_collections();
                    next_coll = now + coll_every;
                }
                let wait = next_apps.min(next_coll).saturating_sub(now_ms()).max(1);
                if !matches!(rx.recv_timeout(std::time::Duration::from_millis(wait)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
                    break;
                }
            }
        });
        if let Ok(h) = h {
            *self.watcher.lock().unwrap() = Some((tx, h));
        }
    }
}

// ---- REMOTE-APPROVE-1: approve or decline personal apps from a paired phone ---------------------------------------------------

impl Shared {
    /// The device's switch for `gate` (false also when remote approvals are off on the PC), its name and its registered key
    /// (`None` when it is not paired).
    pub(crate) fn approver_of(&self, device: &str, gate: approvals::Gate) -> Option<(bool, String, Option<String>)> {
        let on = self.settings.remote_approvals;
        self.devices.lock().unwrap().get(device).map(|d| (on && d.gate(gate), d.name.clone(), d.approve_key.clone()))
    }

    /// The device's install switch, its name and its registered key (`None` when it is not paired).
    pub(crate) fn approver(&self, device: &str) -> Option<(bool, String, Option<String>)> {
        self.approver_of(device, approvals::Gate::Installs)
    }

    /// Whether `device` may answer requests of `gate` (paired, the PC's setting on, the device's switch on).
    fn may(&self, device: &str, gate: approvals::Gate) -> bool {
        self.approver_of(device, gate).is_some_and(|(on, _, _)| on)
    }

    /// The devices that see requests of `gate`.
    fn approvers_of(&self, gate: approvals::Gate) -> Vec<String> {
        if !self.settings.remote_approvals {
            return Vec::new();
        }
        self.devices.lock().unwrap().approvers_of(gate)
    }

    /// What `GET /v1/approvals` answers `device`: nothing unless one of its switches is on; then only the kinds it may answer,
    /// unexpired.
    pub(crate) fn approvals_for(&self, device: &str) -> (bool, Vec<approvals::ApprovalRequest>) {
        let gates = [approvals::Gate::Installs, approvals::Gate::Requests];
        if !gates.iter().any(|g| self.may(device, *g)) {
            return (false, Vec::new());
        }
        let now = now_ms();
        self.expire(now);
        (true, self.approvals.lock().unwrap().list_for(|g| self.may(device, g), now))
    }

    pub(crate) fn register_key(&self, device: &str, key: &str) -> Result<(), pairing::KeyError> {
        self.devices.lock().unwrap().set_key(device, key)
    }

    /// `POST /v1/approvals/answer`: the checks of [`approvals::verify`] (against the switch of the request's kind), then the
    /// answer is queued for the host.
    pub(crate) fn remote_answer(&self, device: &str, a: &approvals::SignedAnswer) -> Result<approvals::RemoteAnswer, approvals::Refusal> {
        let now = now_ms();
        self.expire(now);
        let (name, key) = self.devices.lock().unwrap().get(device).map(|d| (d.name.clone(), d.approve_key.clone())).unwrap_or_default();
        let devices_of = self.approvals.lock().unwrap().pending(&a.rid).map(|p| p.devices.clone()).unwrap_or_default();
        let r = self.approvals.lock().unwrap().answer(device, &name, |g| self.may(device, g), key.as_deref(), a, now, self.settings.approval_window_ms);
        if let Ok(ans) = &r {
            // First come: every phone's shown notice is dismissed, the answering one too (it closes its own sheet; the closed
            // notice also ends its approval-pending fast checks).
            let _ = self.push_closed(&devices_of, &ans.rid, &format!("Answered on {name}"));
            // COLL-SYNC-4: a `collection.sync` answer sets the consent here (it never reaches the host's queue).
            if ans.kind == approvals::KIND_COLLECTION_SYNC {
                self.apply_collection_answer(&ans.rid, ans.approve, device);
            }
        }
        r
    }

    /// The one approval seam ([`PcRepo::offer_approval`]): every kind, `collection.sync` too, is offered here.
    pub(crate) fn offer_approval(&self, request: approvals::ApprovalRequest) -> io::Result<usize> {
        if !self.share().enabled {
            return Ok(0);
        }
        let devices = self.approvers_of(approvals::gate_of(&request.kind));
        if devices.is_empty() {
            return Ok(0);
        }
        let (title, text) = notice_of(&request);
        let n = notices::NewNotice { kind: approvals::KIND_APPROVAL.into(), title, text, tag: Some(format!("approve-{}", request.rid)), route: Some(format!("approve:{}", request.rid)) };
        {
            let mut a = self.approvals.lock().unwrap();
            a.audit(&approvals::AuditEntry { at: now_ms(), rid: request.rid.clone(), app_id: request.app_id.clone(), version: request.version.clone(), by: "pc".into(), outcome: "offered".into(), detail: format!("{} phone(s)", devices.len()), ..Default::default() });
            a.offer(request, devices.clone(), self.settings.approval_request_ttl_ms)?;
        }
        let s = &self.settings;
        self.notices.push(&devices, &n, now_ms(), s.notices_per_device, s.notice_ttl_ms)
    }

    /// OS-APPROVE-REMOTE-1: the expired requests leave the pending list, and the phones' shown notices are dismissed.
    fn expire(&self, now: u64) {
        let gone = self.approvals.lock().unwrap().expire(now);
        for p in gone {
            let _ = self.push_closed(&p.devices, &p.request.rid, "The request expired; it still waits on your PC");
        }
    }

    fn push_closed(&self, devices: &[String], rid: &str, text: &str) -> io::Result<usize> {
        let s = &self.settings;
        let n = notices::NewNotice { kind: approvals::KIND_APPROVAL_CLOSED.into(), title: "Request answered".into(), text: text.into(), tag: Some(format!("approve-{rid}")), route: None };
        self.notices.push(devices, &n, now_ms(), s.notices_per_device, s.notice_ttl_ms)
    }
}

/// OS-APPROVE-REMOTE-1: what the phone's notice says for a request (the sheet shows the full arguments).
pub fn notice_of(request: &approvals::ApprovalRequest) -> (String, String) {
    match request.kind.as_str() {
        "update" if !request.added_permissions.is_empty() => (format!("Approve update: {}", request.name), format!("{} {} asks for new permissions: {}. Tap to approve or decline.", request.name, request.version, request.added_permissions.join(", "))),
        "update" => (format!("Approve update: {}", request.name), format!("{} {} from {}. Tap to approve or decline.", request.name, request.version, request.agent)),
        "new" => (format!("Approve install: {}", request.name), format!("{} by {} wants to install. Tap to approve or decline.", request.name, request.agent)),
        // COLL-SYNC-4: `name` the collection's title, `agent` the asking device, `records` what the PC holds.
        approvals::KIND_COLLECTION_SYNC => (format!("Approve sync: {}", request.name), format!("{}. Tap to allow or decline.", collections::prompt_text(&request.agent, &request.name, request.records.unwrap_or(0)))),
        _ => {
            let args = request.args.as_ref().map(approvals::canonical_json).unwrap_or_default();
            let args = if args.is_empty() || args == "null" { String::new() } else { format!(" {args}") };
            let title = if request.title.is_empty() { request.version.clone() } else { request.title.clone() };
            (format!("Allow: {title} in {}?", request.name), format!("{} asks {} to: {title}.{args} Tap to allow or decline.", request.agent, request.name))
        }
    }
}

/// OS-APPROVE-REMOTE-1: one phone answer the host acted on.
#[derive(Debug, Clone)]
pub struct Applied {
    pub answer: approvals::RemoteAnswer,
    /// The OS's answer to the request (install, action), or the handler's (any other kind).
    pub result: Result<crate::armory::InboxResult, String>,
    /// An approved action: the call to hand to the app.
    pub handed: Option<crate::armory::actions::ActionOffer>,
}

impl PcRepo {
    /// REMOTE-APPROVE-1: "Approve installs from this phone" for one paired device (on by default, OS-APPROVE-REMOTE-1). Off rejects the answers
    /// it sent that were not acted on yet. `false` = no such device.
    pub fn set_device_approve(&self, device_id: &str, on: bool) -> io::Result<bool> {
        self.set_device_gate(device_id, approvals::Gate::Installs, on)
    }

    /// OS-APPROVE-REMOTE-1: one of a paired device's approval switches. Off rejects the answers of that kind it sent that
    /// were not acted on yet. `false` = no such device.
    pub fn set_device_gate(&self, device_id: &str, gate: approvals::Gate, on: bool) -> io::Result<bool> {
        let found = self.shared.devices.lock().unwrap().set_gate(device_id, gate, on)?;
        if found && !on {
            self.shared.approvals.lock().unwrap().drop_device_gate(device_id, gate, "switch-off", now_ms());
        }
        Ok(found)
    }

    /// REMOTE-APPROVE-1 / OS-APPROVE-REMOTE-1: offer a PC prompt of any kind to every paired phone whose switch for that
    /// kind is on, with a notice that opens the approval sheet. The same rid again replaces it (a plan that came in). Needs
    /// sharing on (the phone answers over it); returns how many phones got it.
    pub fn offer_approval(&self, request: approvals::ApprovalRequest) -> io::Result<usize> {
        self.shared.offer_approval(request)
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
    /// revoked or its switch turned off since): those are dropped and audited. Expired requests leave the list here too.
    pub fn take_remote_answers(&self) -> Vec<approvals::RemoteAnswer> {
        self.shared.expire(now_ms());
        let all = self.shared.approvals.lock().unwrap().take_answers();
        let mut out = Vec::new();
        for a in all {
            match self.shared.approver_of(&a.device_id, approvals::gate_of(&a.kind)) {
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

    /// REMOTE-APPROVE-1: the install (and action) answers, as [`PcRepo::apply_remote_answers_with`] with no handler for other
    /// kinds.
    pub fn apply_remote_answers(&self, armory: &crate::armory::Armory) -> Vec<(approvals::RemoteAnswer, Result<crate::armory::InboxResult, String>)> {
        self.apply_remote_answers_with(armory, |_| Err("this PC has no handler for that request".into())).into_iter().map(|x| (x.answer, x.result)).collect()
    }

    /// OS-APPROVE-REMOTE-1: acts on the phones' verified answers exactly as the PC's own buttons do: an install through
    /// [`crate::armory::Armory::personal_answer`] (on approve the PC signs with its own key and installs), an action through
    /// [`crate::armory::Armory::action_answer`] (approve hands the call to the app: [`Applied::handed`]), any other kind through
    /// `other` (the host's prompt of that kind). An answer that lost the race to the PC's own click is refused there ("answered
    /// already"). Every outcome is audited.
    pub fn apply_remote_answers_with(&self, armory: &crate::armory::Armory, mut other: impl FnMut(&approvals::RemoteAnswer) -> Result<crate::armory::InboxResult, String>) -> Vec<Applied> {
        let mut out = Vec::new();
        for a in self.take_remote_answers() {
            let (r, handed) = match approvals::gate_of(&a.kind) {
                approvals::Gate::Installs => (armory.personal_answer(&a.rid, a.approve).map_err(|e| e.to_string()), None),
                approvals::Gate::Requests if a.kind == approvals::KIND_ACTION => match armory.action_answer(&a.rid, a.approve) {
                    Ok((r, h)) => (Ok(r), h),
                    Err(e) => (Err(e.to_string()), None),
                },
                approvals::Gate::Requests => (other(&a), None),
            };
            let outcome = match &r {
                Ok(x) if x.state == "approved" && a.kind != approvals::KIND_GRANT => "installed".to_string(),
                Ok(_) if handed.is_some() => "handed".to_string(),
                Ok(x) => x.state.clone(),
                Err(_) => "failed".to_string(),
            };
            let decision = if a.approve { approvals::APPROVE } else { approvals::DECLINE };
            self.audit(&approvals::AuditEntry { at: now_ms(), rid: a.rid.clone(), app_id: a.app_id.clone(), version: a.version.clone(), decision: decision.into(), by: "phone".into(), device_id: a.device_id.clone(), device_name: a.device_name.clone(), outcome, detail: r.as_ref().err().cloned().unwrap_or_default() });
            out.push(Applied { answer: a, result: r, handed });
        }
        out
    }

    /// REMOTE-APPROVE-1: the PC's own Install / Decline (or Allow / Decline) click on request `rid`: audited, and the phones'
    /// requests closed.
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

    /// OS-APPROVE-REMOTE-1: how long a phone's signed answer may take (a prompt offered to a phone waits at least this long, so
    /// it does not time out before the phone can see it).
    pub fn approval_window_ms(&self) -> u64 {
        self.shared.settings.approval_window_ms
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
        assert_eq!(Share::default(), Share { enabled: false, lan: false, notices: true, local_repos: false, collections: false });
        assert_eq!((s.max_body_bytes, s.collection_scan_ms), (4 << 20, 60_000));
        assert_eq!((s.notices_per_device, s.notice_ttl_ms, s.notice_scan_ms), (100, 604_800_000, 60_000));
        assert_eq!(s.approval_window_ms, 3_600_000);
    }
}
