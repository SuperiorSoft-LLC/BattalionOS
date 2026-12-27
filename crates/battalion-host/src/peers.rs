// SPDX-License-Identifier: MPL-2.0
//! PAIR-1: the computers this OS is paired with (docs/pairing.md). Two installs pair once with a one-time code; afterwards one
//! of them (the **dialer**) opens a link to the other (the **listener**) and calls cross it both ways (PAIR-2). This module is
//! the store, the code, the grants and the dialer's pairing call; it carries no traffic.
//!
//! ```text
//! <home>/peers/peers.json   {schema, peers: [{id, name, remoteName, side, uid, url?, hash?, alg?, grants, pairedAt, lastSeen?}]}
//! ```
//!
//! - **The code** is the shared one ([`crate::pairing::PairCodes`]): 80 bits, spent by the first try, `peers.pairCodeTtlMs`
//!   (10 minutes), `peers.pairAttemptsPerMinute`. It carries the person who opened it: the pairing's calls run as them.
//! - **Secrets.** The listener keeps `sha256(secret)` only. The dialer keeps the secret in the pairing person's keyvault under
//!   the OS's own scope (`os/peers/<id>`), never in `os.json`, this file, an answer, an error or an event.
//! - **Grants** say what the *other* computer may do on *this* one, per capability. The link is generic (any OS capability call
//!   can cross it); each call is checked against the grants of the peer it came from ([`Peers::allows`]). In this series only
//!   `files` (the `os_fs_*` commands, on the pairing person's own Files) can be turned on, and a new pairing has it on with
//!   changes allowed (owner decision 1, 2026-12-13). Nothing else is reachable; a capability the code does not know is refused.
//! - **Who.** Pairing and managing peers needs the right `os.peers.manage` (owner only by default: role data). A person sees and
//!   changes only the pairings they made.
//! - **Unpair** removes the record on this side at once; the dialer also forgets its secret. The other side learns on its next
//!   connect (refused) or from the link's `bye` (PAIR-2).

use crate::pairing::{self, PairCodes, PairError};
use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

pub const PEERS_FILE: &str = "peers.json";
/// The scheme of a pairing link: `battalion://peer?v=1&e=<listener url>&k=<code>`.
pub const LINK_PREFIX: &str = "battalion://peer";
/// The link and pairing wire version. A newer side must keep answering `v: 1`.
pub const WIRE_VERSION: u64 = 1;
/// The listener's pairing route (PAIR-2 serves it on the gateway).
pub const PAIR_ROUTE: &str = "/v1/peer/pair";
/// The vault scope of the dialer's secrets (`os/peers/<id>`).
pub const VAULT_SCOPE: &str = "peers";
/// The right that pairs and manages computers.
pub const RIGHT: &str = "os.peers.manage";
/// The fallback name of a computer that sent none.
const UNNAMED: &str = "BattalionOS computer";

/// `os.json` `peers`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// How long a pairing code lives.
    pub pair_code_ttl_ms: u64,
    /// Pairing attempts per minute, all callers together.
    pub pair_attempts_per_minute: u64,
    /// PAIR-2: how long one call over the link may take.
    pub call_timeout_ms: u64,
    /// PAIR-2: the link's ping period (two missed = offline).
    pub ping_ms: u64,
    /// PAIR-2: the longest wait between the dialer's reconnects.
    pub reconnect_max_ms: u64,
    /// PAIR-2: the first wait between the dialer's reconnects (doubled up to `reconnect_max_ms`), and how often a locked
    /// keystore is looked at again.
    pub reconnect_min_ms: u64,
    /// PAIR-2: the longest a link's read waits before it looks at its queue, its ping and its close flag again.
    pub poll_ms: u64,
    /// PAIR-2: the calls the other computer may have running here at once on one link.
    pub max_calls_per_link: usize,
    /// PAIR-2: the largest frame a link takes (a file read's answer travels in one).
    pub max_frame_bytes: usize,
    /// PAIR-FU: how often a live link's "last seen" is written to disk (it is kept fresh in memory at every frame).
    pub last_seen_save_ms: u64,
    /// The address other computers reach this one at (`https://...`), put in the pairing link. Empty: the caller passes it
    /// (Browser access knows the address the page was opened at), else the link carries no address.
    pub public_url: String,
    /// The name this computer gives itself when pairing. Empty: the device name.
    pub name: String,
    /// SWITCH-1: how long a one-time desktop sign-in ticket lives (minted here for a paired computer that opens this desktop).
    pub desktop_ticket_ttl_ms: u64,
    /// SWITCH-1: the most desktop sign-in tickets alive at once (the oldest is dropped first).
    pub max_desktop_tickets: usize,
    /// SWITCH-2: the desktop streams (one browser request or socket each) a link carries at once, each way.
    pub tunnel_max_streams: usize,
    /// SWITCH-2: the bytes a desktop stream may have in flight before the other end says it wrote them (flow control).
    pub tunnel_window_bytes: u64,
    /// SWITCH-2: the largest piece of a desktop stream sent in one frame.
    pub tunnel_chunk_bytes: usize,
    /// SWITCH-2: the largest request body a browser may send through the tunnel (a socket is not counted).
    pub tunnel_max_body_bytes: u64,
    /// SWITCH-2: a desktop stream with no byte either way for this long is closed.
    pub tunnel_idle_ms: u64,
    /// SWITCH-2: the tunnel sign-ins (browser cookies) kept at once on the near side (the oldest is dropped first).
    pub tunnel_max_cookies: usize,
    /// PEER-UPDATE-1: the largest update package this computer takes from a paired one.
    pub update_max_bytes: u64,
    /// PEER-UPDATE-1: the piece of a package sent in one call.
    pub update_chunk_bytes: usize,
    /// PEER-UPDATE-1: how long a transfer waits for a dropped link before it gives up (the pieces sent stay there).
    pub update_resume_ms: u64,
    /// PEER-UPDATE-1: how long the other computer may take to apply an update and say how it ended.
    pub update_wait_ms: u64,
    /// PEER-UPDATE-1: the pause between two questions about a running update.
    pub update_poll_ms: u64,
    /// SEC-LAND-1: how long a package that stopped arriving stays in staging before it is deleted.
    pub update_keep_ms: u64,
    /// SESSION-END-2: how long a desktop opened on a paired computer is remembered here, to end it there at a sign-out. At least that
    /// computer's `web.sessionMaxMs` (7 days by default): its session has run out by itself after that.
    pub opening_keep_ms: u64,
    /// SEC-REVIEW-2: the desktops a paired computer opened here end when it was not heard from for this long. If it unpaired while this
    /// computer was off or out of reach, nothing else tells.
    pub opener_lost_ms: u64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { pair_code_ttl_ms: 10 * 60_000, pair_attempts_per_minute: 5, call_timeout_ms: 30_000, ping_ms: 15_000, reconnect_max_ms: 60_000, reconnect_min_ms: 1_000, poll_ms: 50, max_calls_per_link: 16, max_frame_bytes: 16 << 20, last_seen_save_ms: 60_000, public_url: String::new(), name: String::new(), desktop_ticket_ttl_ms: 60_000, max_desktop_tickets: 16, tunnel_max_streams: 32, tunnel_window_bytes: 1 << 20, tunnel_chunk_bytes: 64 << 10, tunnel_max_body_bytes: 64 << 20, tunnel_idle_ms: 300_000, tunnel_max_cookies: 64, update_max_bytes: 1 << 30, update_chunk_bytes: 1 << 20, update_resume_ms: 300_000, update_wait_ms: 1_200_000, update_poll_ms: 1_000, update_keep_ms: 86_400_000, opening_keep_ms: 8 * 86_400_000, opener_lost_ms: 3_600_000 }
    }
}

impl Settings {
    pub fn load(paths: &Paths) -> Settings {
        battalion_app_api::settings::section(&paths.os_json(), "peers")
    }
}

/// Which end of the link this computer is for a pairing.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// It showed the code; the other computer dials it (it keeps the secret's hash).
    Listener,
    /// It entered the code; it dials the other computer (it keeps the secret, in the vault).
    Dialer,
}

/// One capability the other computer may use here.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Grant {
    pub on: bool,
    /// The capability's changing calls (for `files`: write, mkdir, rename, copy, trash, delete). Off = they answer `permission`.
    pub write: bool,
}

/// A capability a link may carry: an id, the commands it covers and which of them change something.
pub struct Capability {
    pub id: &'static str,
    /// Every command starting with this belongs to the capability.
    pub prefix: &'static str,
    pub write_commands: &'static [&'static str],
    /// Whether it may be turned on in this build. A capability is listed before its ticket turns it on, so grants stay one shape.
    pub available: bool,
    /// What a pairing with no grant row for it has on a **server** ([`grant_of`]). On a person's own computer (a desktop, a phone)
    /// that is always off.
    pub on_server: Missing,
    /// SITE-3: served by the installed app whose manifest names this capability (`peer.capability`), not by the OS. The OS
    /// checks `on`; the grant's `write` goes to the app with each call and the app refuses its own changing calls.
    pub by_app: bool,
}

/// SEC-LAND-1: what a missing grant row means on a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    Off,
    On,
    /// As this other capability is (its own row, or what a missing one means).
    As(&'static str),
}

/// FILES: the person's own Files, through the `os_fs_*` commands (PAIR-3 adds the root that uses it).
pub const FILES: &str = "files";

/// SWITCH-1: open this computer's own desktop from the paired one (`os_desktop_ticket`: a one-time sign-in ticket for the person
/// who paired). On a server on unless turned off: only a person who holds `os.peers.manage` (the owner by default) pairs, and the
/// desktop opened is theirs (owner decision 2026-12-13). On a desktop or phone off until turned on (SEC-LAND-1): a server someone
/// broke into must not sign in to the owner's own computer.
pub const DESKTOP: &str = "desktop";
/// What a paired computer asks to open this desktop: a one-time sign-in ticket for this computer's gateway.
pub const DESKTOP_TICKET: &str = "os_desktop_ticket";
/// SESSION-END-2: the other `desktop` call: `{openings: [id]}`, the person signed out over there, so the desktops that computer opened
/// here under these names end. It can name only openings of its own pairing.
pub const DESKTOP_END: &str = "os_desktop_end";
/// SWITCH-2: the name a desktop stream is checked under (the `desktop` grant): the other computer opens this desktop through the
/// link (`crate::peertunnel`), because this one has no address it can reach.
pub const DESKTOP_TUNNEL: &str = "os_desktop_tunnel";

/// SITE-3: the container engine of the app that serves it (`os_services_*`): a paired server's sites and services, driven from
/// the desktop. Off for every pairing until its owner turns it on (`os_peer_set {grants: {services: {on}}}`).
pub const SERVICES: &str = "services";

/// The capabilities a link knows (owner direction 2026-12-13: files first; SWITCH-1 adds the desktop; SITE-3 `services`, served by
/// an app).
pub const CAPABILITIES: &[Capability] = &[
    Capability { id: FILES, prefix: "os_fs_", write_commands: crate::fs::WRITE_COMMANDS, available: true, on_server: Missing::Off, by_app: false },
    Capability { id: DESKTOP, prefix: "os_desktop_", write_commands: &[], available: true, on_server: Missing::On, by_app: false },
    Capability { id: SERVICES, prefix: "os_services_", write_commands: &[], available: true, on_server: Missing::Off, by_app: true },
    // SERVER-SETUP-1: get this computer ready for a job from the paired one (`crate::peersetup`). Like `desktop`,
    // with which the person who paired could do each step by hand. One switch: no separate "changes" part.
    Capability { id: crate::peersetup::SETUP, prefix: "os_setup_", write_commands: &[], available: true, on_server: Missing::On, by_app: false },
    // PEER-UPDATE-1: take signed updates from the paired computer (`crate::peerupdate`): only packages signed by a key this
    // computer already trusts are taken, never a command or a file. A server's new pairing gets its own row ([`default_grants`]); one
    // made before the capability existed follows `setup`, so an owner who said no to that is not updated either (SEC-LAND-1).
    Capability { id: crate::peerupdate::UPDATE, prefix: crate::peerupdate::PREFIX, write_commands: &[], available: true, on_server: Missing::As(crate::peersetup::SETUP), by_app: false },
];

/// SITE-3: the capability a command belongs to.
pub fn capability_of(cmd: &str) -> Option<&'static Capability> {
    CAPABILITIES.iter().find(|c| cmd.starts_with(c.prefix))
}

/// The grants of a new pairing: files on, changes as asked (on by default); on a server also updates.
pub fn default_grants(server: bool, allow_write: bool) -> BTreeMap<String, Grant> {
    let mut g = BTreeMap::from([(FILES.to_string(), Grant { on: true, write: allow_write })]);
    if server {
        g.insert(crate::peerupdate::UPDATE.to_string(), Grant { on: true, write: false });
    }
    g
}

/// SEC-LAND-1: what a pairing's `grants` say about `cap` on this kind of host: its row, or what a missing one means. On a person's
/// own computer only a row turns a capability on, whatever the other computer is and whichever side dialed.
pub fn grant_of(server: bool, grants: &BTreeMap<String, Grant>, cap: &Capability) -> Grant {
    if let Some(g) = grants.get(cap.id) {
        return *g;
    }
    let on = server
        && match cap.on_server {
            Missing::Off => false,
            Missing::On => true,
            Missing::As(other) => CAPABILITIES.iter().find(|c| c.id == other).is_some_and(|c| grant_of(server, grants, c).on),
        };
    Grant { on, write: false }
}

/// Every capability with its grant as it counts on this kind of host.
pub fn grants_now(server: bool, grants: &BTreeMap<String, Grant>) -> BTreeMap<String, Grant> {
    CAPABILITIES.iter().map(|c| (c.id.to_string(), grant_of(server, grants, c))).collect()
}

/// One pairing as stored (never the secret).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    /// The pairing's id (the listener made it; both sides use the same one).
    pub id: String,
    /// What this side calls the other computer (renamable here).
    pub name: String,
    /// What the other computer called itself when pairing.
    #[serde(default)]
    pub remote_name: String,
    pub side: Side,
    /// The person on this side who paired: the other computer's calls run as them, on their Files.
    pub uid: String,
    /// Dialer: the listener's address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Listener: `sha256(secret)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    #[serde(default)]
    pub grants: BTreeMap<String, Grant>,
    pub paired_at: u64,
    #[serde(default)]
    pub last_seen: Option<u64>,
}

/// What a list shows (no hash).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PeerView {
    pub id: String,
    pub name: String,
    pub remote_name: String,
    pub side: Side,
    pub url: Option<String>,
    pub grants: BTreeMap<String, Grant>,
    pub paired_at: u64,
    pub last_seen: Option<u64>,
}

impl Peer {
    pub fn view(&self) -> PeerView {
        PeerView { id: self.id.clone(), name: self.name.clone(), remote_name: self.remote_name.clone(), side: self.side, url: self.url.clone(), grants: self.grants.clone(), paired_at: self.paired_at, last_seen: self.last_seen }
    }
}

/// A refusal: `<message> [<code>]` is the shell's error form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerError {
    pub code: &'static str,
    pub message: String,
}

impl PeerError {
    pub fn new(code: &'static str, message: impl Into<String>) -> PeerError {
        PeerError { code, message: message.into() }
    }
}

impl std::fmt::Display for PeerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} [{}]", self.message, self.code)
    }
}

impl From<crate::keyvault::VaultError> for PeerError {
    fn from(e: crate::keyvault::VaultError) -> PeerError {
        let code = match e {
            crate::keyvault::VaultError::Locked => "locked",
            crate::keyvault::VaultError::NoVault => "no_vault",
            _ => "io",
        };
        PeerError::new(code, format!("the keystore refused the pairing secret: {e}"))
    }
}

fn io_err(e: std::io::Error) -> PeerError {
    PeerError::new("io", format!("could not save the paired computers: {e}"))
}

/// What a listener hands the dialer for a right code.
#[derive(Debug, Clone, PartialEq)]
pub struct Accepted {
    pub id: String,
    pub secret: String,
}

/// PAIR-FIX-1: the window a paired computer opens this desktop in: the pairing, and the one page origin it named over the link (none
/// through the link, and from an older computer). The session lasts no longer than the pairing lets it ([`Peers::lets_open`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opener {
    pub peer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// SESSION-END-2: the name both computers know this opening by ([`opening_id`] of its ticket): that computer ends it by name
    /// when its person signs out there ([`DESKTOP_END`]). Set by [`Peers::mint_desktop_ticket_for`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening: Option<String>,
}

/// SESSION-END-2: the name of the opening that desktop ticket `ticket` began: its SHA-256, which signs nobody in.
pub fn opening_id(ticket: &str) -> String {
    pairing::hex(&pairing::sha256(ticket.trim()))
}

/// The page origin of the BattalionOS desktop app's own window: Windows and Android, then Linux and macOS.
const APP_ORIGINS: [&str; 2] = ["http://tauri.localhost", "tauri://localhost"];

/// The page origin of this computer's own desktop window.
pub fn app_origin() -> &'static str {
    APP_ORIGINS[usize::from(!cfg!(any(windows, all(bos_mobile, not(target_os = "ios")))))]
}

/// PAIR-FIX-1: `origin` when it is exactly one page origin a BattalionOS has (docs/pairing.md section 10): the desktop app's own,
/// `https://<name or IPv4>[:port]` (a server), or `http://localhost[:port]` / `http://127.0.0.1[:port]` (a server on this machine).
/// It goes into a Content-Security-Policy header, so it is rebuilt here from its parsed parts and must come out as it went in: no
/// wildcard, path, separator, space or control character survives, and nothing is corrected.
pub fn page_origin(origin: &str) -> Option<String> {
    if let Some(app) = APP_ORIGINS.iter().find(|o| **o == origin) {
        return Some(app.to_string());
    }
    let u = url::Url::parse(origin).ok()?;
    let host = match u.host()? {
        url::Host::Domain(d) => {
            let label = |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            d.split('.').all(label).then(|| d.to_string())?
        }
        url::Host::Ipv4(a) => a.to_string(),
        // Chromium accepts no IPv6 address in `frame-ancestors`.
        url::Host::Ipv6(_) => return None,
    };
    match u.scheme() {
        "https" => {}
        "http" if host == "localhost" || host == "127.0.0.1" => {}
        _ => return None,
    }
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    let rebuilt = format!("{}://{host}{port}", u.scheme());
    (rebuilt == origin).then_some(rebuilt)
}

/// A parsed pairing link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    pub code: String,
}

/// PAIR-FIX-1: an address that cannot be paired, and what to do about it.
const NEEDS_HTTPS: &str = "pairing with another computer needs an https address (plain http works only between BattalionOS copies on this same computer, at localhost). Give this server an https address (its installer: --public-url https://<name>), open it there, then pair again";

/// The listener address a dialer may use: `https://<host>[:port][/path]`, or `http://` only on loopback (the two-sandbox test;
/// the same rule as remote roots). Returned without a trailing `/`. PAIR-FIX-1: `http://localhost` is loopback too (a server prints
/// it as its address) and becomes `127.0.0.1`, so the link, the dial and the page all name one address. A name under `.localhost`
/// is this computer's own (the desktop's pages, its apps and sites), never another computer.
pub fn check_url(url: &str) -> Result<String, PeerError> {
    let bad = || PeerError::new("bad_args", NEEDS_HTTPS);
    let mut u = url::Url::parse(url.trim()).map_err(|_| bad())?;
    if u.scheme() == "http" && matches!(u.host(), Some(url::Host::Domain(d)) if d.eq_ignore_ascii_case("localhost")) {
        u.set_host(Some("127.0.0.1")).map_err(|_| bad())?;
    }
    if matches!(u.host(), Some(url::Host::Domain(d)) if d.trim_end_matches('.').ends_with(".localhost")) {
        return Err(bad());
    }
    if u.username() != "" || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return Err(bad());
    }
    let loopback = matches!(u.host(), Some(url::Host::Ipv4(a)) if a.is_loopback()) || matches!(u.host(), Some(url::Host::Ipv6(a)) if a.is_loopback());
    match u.scheme() {
        "https" if u.host().is_some() => {}
        "http" if loopback => {}
        _ => return Err(bad()),
    }
    Ok(u.as_str().trim_end_matches('/').to_string())
}

/// The link a listener shows (`url` is checked; without one the code is shown alone).
pub fn make_link(url: &str, code: &str, name: &str) -> String {
    let mut u = url::Url::parse(LINK_PREFIX).expect("constant url");
    // `n` is the listener's own name: the other side's confirm names it ("Pair with <name> (<url>)?"). A reader may ignore it.
    u.query_pairs_mut().append_pair("v", &WIRE_VERSION.to_string()).append_pair("e", url).append_pair("k", code);
    if !name.trim().is_empty() {
        u.query_pairs_mut().append_pair("n", name.trim());
    }
    u.to_string()
}

/// Reads a pairing link. A newer `v` is refused with a clear message (update this computer).
pub fn parse_link(link: &str) -> Result<Link, PeerError> {
    let bad = || PeerError::new("bad_args", "that is not a BattalionOS pairing link (battalion://peer?...)");
    let link = link.trim();
    if !link.starts_with(LINK_PREFIX) {
        return Err(bad());
    }
    let u = url::Url::parse(link).map_err(|_| bad())?;
    let q: BTreeMap<String, String> = u.query_pairs().into_owned().collect();
    match q.get("v").map(String::as_str) {
        Some("1") => {}
        Some(_) => return Err(PeerError::new("unsupported", "that pairing link is from a newer BattalionOS; update this computer first")),
        None => return Err(bad()),
    }
    let url = check_url(q.get("e").ok_or_else(bad)?)?;
    let code = q.get("k").map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).ok_or_else(bad)?;
    Ok(Link { url, code })
}

#[derive(Serialize, Deserialize, Default)]
struct PeersFile {
    schema: u32,
    peers: Vec<Peer>,
}

struct Inner {
    list: Vec<Peer>,
    /// When each pairing's `last_seen` was last written to disk (in memory only).
    seen_saved: std::collections::HashMap<String, u64>,
    /// The live code and the person who opened it.
    codes: PairCodes<String>,
    /// SWITCH-1: the live desktop sign-in tickets (in memory only): `(sha256 of the ticket, uid, expires, who opens it)`.
    tickets: Vec<(String, String, u64, Option<Opener>)>,
}

/// The paired computers of one OS home. One per host.
pub struct Peers {
    path: PathBuf,
    settings: Settings,
    /// SEC-LAND-1: this host is a server ([`Peers::set_server`]); until it says so, the stricter rules of a person's own computer hold.
    server: std::sync::atomic::AtomicBool,
    inner: Mutex<Inner>,
    /// SESSION-END-2: the desktops opened on them from here.
    pub openings: crate::peeropenings::Openings,
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Peers {
    /// `<home>/peers/peers.json` with the settings of `os.json`. A missing or unreadable file is an empty list.
    pub fn open(paths: &Paths) -> Peers {
        Self::open_with(paths, Settings::load(paths))
    }

    pub fn open_with(paths: &Paths, settings: Settings) -> Peers {
        let path = paths.peers_dir().join(PEERS_FILE);
        let list = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<PeersFile>(&b).ok()).map(|f| f.peers).unwrap_or_default();
        let codes = PairCodes::with_ttl(settings.pair_code_ttl_ms, settings.pair_attempts_per_minute as usize);
        let openings = crate::peeropenings::Openings::open(paths.peers_dir().join(crate::peeropenings::FILE));
        Peers { openings, path, settings, server: Default::default(), inner: Mutex::new(Inner { list, seen_saved: Default::default(), codes, tickets: Vec::new() }) }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// SEC-LAND-1: the shell says once, at start, whether its host is a server (`ShellHooks::host_kind`).
    pub fn set_server(&self, server: bool) {
        self.server.store(server, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn is_server(&self) -> bool {
        self.server.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, list: &[Peer]) -> Result<(), PeerError> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d).map_err(io_err)?;
        }
        let f = PeersFile { schema: 1, peers: list.to_vec() };
        crate::store::write_atomic(&self.path, (serde_json::to_string_pretty(&f).unwrap() + "\n").as_bytes()).map_err(io_err)
    }

    /// The name this computer gives itself when pairing.
    pub fn own_name(&self) -> String {
        let n = self.settings.name.trim();
        if !n.is_empty() {
            return pairing::clean_name_or(n, UNNAMED);
        }
        let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
        pairing::clean_name_or(&host, UNNAMED)
    }

    // ---- the listener -----------------------------------------------------------------------------------------------------

    /// A new code for `uid` (replacing any live one) and its expiry.
    pub fn start_pair(&self, uid: &str, now: u64) -> (String, u64) {
        self.lock().codes.issue_for(uid.to_string(), now)
    }

    pub fn cancel_pair(&self) {
        self.lock().codes.cancel();
    }

    pub fn pair_live_until(&self, now: u64) -> Option<u64> {
        self.lock().codes.live_until(now)
    }

    /// PAIR-2's `POST /v1/peer/pair`: spends the code (every try does). Right: a new listener record (the hash only), owned by
    /// the person who opened the code, with the default grants. The secret goes back to the dialer and is not kept.
    pub fn accept(&self, code: &str, remote_name: &str, now: u64) -> Result<Accepted, PairError> {
        let mut g = self.lock();
        let uid = g.codes.redeem_for(code, now)?;
        let mut id = pairing::new_id('p');
        while g.list.iter().any(|p| p.id == id) {
            id = pairing::new_id('p');
        }
        let (secret, hash) = pairing::new_secret();
        let remote = pairing::clean_name_or(remote_name, UNNAMED);
        let peer = Peer { id: id.clone(), name: remote.clone(), remote_name: remote, side: Side::Listener, uid, url: None, hash: Some(hash), alg: Some(pairing::HASH_ALG_SHA256.into()), grants: default_grants(self.is_server(), true), paired_at: now, last_seen: None };
        let mut list = g.list.clone();
        list.push(peer);
        // A store that cannot be written is a refusal the dialer sees as a spent code (it pairs again).
        if self.save(&list).is_err() {
            return Err(PairError::NoLiveCode);
        }
        g.list = list;
        Ok(Accepted { id, secret })
    }

    /// PAIR-2: the listener record a bearer (`<id>.<secret>`) names, when the secret is right. Marks it seen (in memory).
    pub fn authenticate(&self, bearer: &str, now: u64) -> Option<Peer> {
        let (id, secret) = bearer.trim().split_once('.')?;
        if !pairing::secret_shaped(secret) {
            return None;
        }
        let mut g = self.lock();
        let p = g.list.iter_mut().find(|p| p.id == id && p.side == Side::Listener)?;
        if !pairing::secret_matches(secret, p.hash.as_deref()?, p.alg.as_deref()) {
            return None;
        }
        p.last_seen = Some(now);
        Some(p.clone())
    }

    /// PAIR-FU: the other side of pairing `id` unpaired (it said `bye`): this listener's record goes at once, with its grants.
    /// Only a listener record: a dialer keeps its row as "unpaired" so the person sees why (and its secret is theirs to remove).
    pub fn forget_listener(&self, id: &str) -> bool {
        let mut g = self.lock();
        if !g.list.iter().any(|p| p.id == id && p.side == Side::Listener) {
            return false;
        }
        let list: Vec<Peer> = g.list.iter().filter(|q| q.id != id).cloned().collect();
        if self.save(&list).is_err() {
            return false;
        }
        g.list = list;
        g.seen_saved.remove(id);
        drop(g);
        self.openings.forget_peer(id);
        true
    }

    /// PAIR-FU: a frame came over pairing `id`'s link: it was seen `now`. Kept in memory at once; written to disk at most every
    /// `peers.lastSeenSaveMs`.
    pub fn touch_seen(&self, id: &str, now: u64) {
        let mut g = self.lock();
        let Some(p) = g.list.iter_mut().find(|p| p.id == id) else { return };
        p.last_seen = Some(now);
        let due = g.seen_saved.get(id).is_none_or(|t| now.saturating_sub(*t) >= self.settings.last_seen_save_ms);
        if due {
            let list = g.list.clone();
            if self.save(&list).is_ok() {
                g.seen_saved.insert(id.to_string(), now);
            }
        }
    }

    // ---- SWITCH-1: desktop sign-in tickets (this computer is the one being opened) -------------------------------------------

    /// A one-time sign-in ticket for `uid` on this computer's gateway and when it expires (`peers.desktopTicketTtlMs`). Only its
    /// hash is kept, in memory; the gateway trades it once for a normal session ([`Peers::redeem_desktop_ticket`]).
    pub fn mint_desktop_ticket(&self, uid: &str, now: u64) -> (String, u64) {
        self.mint_desktop_ticket_for(uid, None, now)
    }

    /// PAIR-FIX-1: [`Peers::mint_desktop_ticket`] for the window `opener` names; the session made from the ticket keeps it.
    pub fn mint_desktop_ticket_for(&self, uid: &str, opener: Option<Opener>, now: u64) -> (String, u64) {
        let ticket = pairing::random_symbols(pairing::SECRET_ALPHABET, pairing::SECRET_SIZE);
        let expires = now.saturating_add(self.settings.desktop_ticket_ttl_ms);
        let mut g = self.lock();
        g.tickets.retain(|t| t.2 > now);
        let max = self.settings.max_desktop_tickets.max(1);
        while g.tickets.len() >= max {
            g.tickets.remove(0);
        }
        let id = opening_id(&ticket);
        let opener = opener.map(|o| Opener { opening: Some(id.clone()), ..o });
        g.tickets.push((id, uid.to_string(), expires, opener));
        (ticket, expires)
    }

    /// SESSION-END-2: pairing `peer`'s other computer ended its openings `ids`: their tickets that nobody traded yet are void.
    pub fn void_tickets(&self, peer: &str, ids: &[String]) {
        self.lock().tickets.retain(|t| !(ids.contains(&t.0) && t.3.as_ref().is_some_and(|o| o.peer == peer)));
    }

    /// PAIR-FIX-1: the origin that may frame `uid`'s app pages for a session `opener` opened, now: the pairing is still theirs and its
    /// `desktop` switch still on. The origin is checked again (it was kept in a file).
    pub fn opener_origin(&self, uid: &str, opener: &Opener) -> Option<String> {
        self.lets_open(uid, opener).then(|| page_origin(opener.origin.as_deref()?)).flatten()
    }

    /// May the paired computer of `opener` still open `uid`'s desktop: the pairing is theirs, its `desktop` switch on.
    pub fn lets_open(&self, uid: &str, opener: &Opener) -> bool {
        self.get(&opener.peer).is_some_and(|p| p.uid == uid) && self.allows(&opener.peer, DESKTOP_TICKET).is_ok()
    }

    /// Trade a desktop sign-in ticket: the person it was minted for, once. A ticket is gone after its first try, right or not
    /// expired; an unknown or expired one is `None`.
    pub fn redeem_desktop_ticket(&self, ticket: &str, now: u64) -> Option<String> {
        self.redeem_desktop_opening(ticket, now).map(|(uid, _)| uid)
    }

    /// [`Peers::redeem_desktop_ticket`] with the window it was minted for, when that computer named one.
    pub fn redeem_desktop_opening(&self, ticket: &str, now: u64) -> Option<(String, Option<Opener>)> {
        if !pairing::secret_shaped(ticket.trim()) {
            return None;
        }
        let hash = pairing::hex(&pairing::sha256(ticket.trim()));
        let mut g = self.lock();
        let i = g.tickets.iter().position(|t| pairing::same(t.0.as_bytes(), hash.as_bytes()))?;
        let (_, uid, expires, opener) = g.tickets.remove(i);
        g.tickets.retain(|t| t.2 > now);
        (expires > now).then_some((uid, opener))
    }

    // ---- the dialer -------------------------------------------------------------------------------------------------------

    /// Store a pairing the listener accepted: the secret into `vault` (the pairing person's) first, then the record. A record
    /// that cannot be written takes its secret back out.
    #[allow(clippy::too_many_arguments)]
    pub fn add_dialer(&self, vault: &crate::keyvault::KeyVault, uid: &str, url: &str, accepted: &Accepted, remote_name: &str, allow_write: bool, now: u64) -> Result<PeerView, PeerError> {
        let url = check_url(url)?;
        if !valid_id(&accepted.id) || !pairing::secret_shaped(&accepted.secret) {
            return Err(PeerError::new("pair_refused", "the other computer answered without a usable pairing id and secret"));
        }
        vault_ready(vault)?;
        let mut g = self.lock();
        if g.list.iter().any(|p| p.id == accepted.id) {
            return Err(PeerError::new("exists", "this computer is already paired under that id"));
        }
        let store = vault.os_scope(VAULT_SCOPE)?;
        store.value_put(&accepted.id, accepted.secret.as_bytes())?;
        let remote = pairing::clean_name_or(remote_name, UNNAMED);
        let peer = Peer { id: accepted.id.clone(), name: remote.clone(), remote_name: remote, side: Side::Dialer, uid: uid.to_string(), url: Some(url), hash: None, alg: None, grants: default_grants(self.is_server(), allow_write), paired_at: now, last_seen: None };
        let mut list = g.list.clone();
        list.push(peer.clone());
        if let Err(e) = self.save(&list) {
            let _ = store.remove(&accepted.id);
            return Err(e);
        }
        g.list = list;
        Ok(peer.view())
    }

    /// PAIR-2: the dialer's bearer for `id` (`<id>.<secret>`), read from `vault`. Never logged, answered or put in an event.
    pub fn dialer_bearer(&self, vault: &crate::keyvault::KeyVault, id: &str) -> Result<crate::keyvault::Zeroizing<String>, PeerError> {
        if !self.lock().list.iter().any(|p| p.id == id && p.side == Side::Dialer) {
            return Err(PeerError::new("not_found", "no such paired computer"));
        }
        let secret = vault.os_scope(VAULT_SCOPE)?.value_get(id)?;
        let secret = std::str::from_utf8(&secret).map_err(|_| PeerError::new("io", "the stored pairing secret is damaged; pair again"))?;
        Ok(crate::keyvault::Zeroizing::new(format!("{id}.{secret}")))
    }

    /// The whole pairing from the dialer's side: send the code to the listener, then store what it answered.
    pub fn pair_with(&self, vault: &crate::keyvault::KeyVault, uid: &str, link: &Link, allow_write: bool) -> Result<PeerView, PeerError> {
        // The code is spent by the first try: the secret must have somewhere to go before it is tried.
        vault_ready(vault)?;
        let answer = post_pair(&link.url, &link.code, &self.own_name(), Duration::from_millis(self.settings.call_timeout_ms))?;
        self.add_dialer(vault, uid, &link.url, &Accepted { id: answer.id, secret: answer.secret }, &answer.name, allow_write, now_ms())
    }

    // ---- both sides -------------------------------------------------------------------------------------------------------

    /// The pairings `uid` made.
    pub fn list(&self, uid: &str) -> Vec<PeerView> {
        self.lock().list.iter().filter(|p| p.uid == uid).map(Peer::view).collect()
    }

    /// PAIR-2: the pairings this computer dials (every person's).
    pub fn dialer_ids(&self) -> Vec<String> {
        self.lock().list.iter().filter(|p| p.side == Side::Dialer).map(|p| p.id.clone()).collect()
    }

    /// A pairing by id, whoever made it (PAIR-2's dispatcher).
    pub fn get(&self, id: &str) -> Option<Peer> {
        self.lock().list.iter().find(|p| p.id == id).cloned()
    }

    /// Rename a pairing and/or change its grants. Grants are merged per capability; one the code does not know, or one not
    /// available in this build turned on, is refused and nothing changes.
    pub fn set(&self, uid: &str, id: &str, name: Option<&str>, grants: Option<&BTreeMap<String, Grant>>) -> Result<PeerView, PeerError> {
        if let Some(gs) = grants {
            for (cap, grant) in gs {
                match CAPABILITIES.iter().find(|c| c.id == cap) {
                    None => return Err(PeerError::new("bad_args", format!("unknown capability '{cap}'"))),
                    Some(c) if !c.available && grant.on => return Err(PeerError::new("unsupported", format!("'{cap}' cannot be shared with a paired computer yet"))),
                    _ => {}
                }
            }
        }
        let mut g = self.lock();
        let mut list = g.list.clone();
        let p = list.iter_mut().find(|p| p.id == id && p.uid == uid).ok_or_else(|| PeerError::new("not_found", "no such paired computer"))?;
        if let Some(n) = name {
            p.name = pairing::clean_name_or(n, if p.remote_name.is_empty() { UNNAMED } else { &p.remote_name });
        }
        if let Some(gs) = grants {
            for (cap, grant) in gs {
                p.grants.insert(cap.clone(), *grant);
            }
        }
        let view = p.view();
        self.save(&list)?;
        g.list = list;
        Ok(view)
    }

    /// Unpair: the record goes at once; a dialer also forgets its secret. `(removed, secret_removed)`: a locked vault keeps
    /// the secret until the person unlocks it and unpairs again (the record is gone either way, so nothing dials).
    pub fn remove(&self, vault: &crate::keyvault::KeyVault, uid: &str, id: &str) -> Result<(bool, bool), PeerError> {
        let mut g = self.lock();
        let Some(p) = g.list.iter().find(|p| p.id == id && p.uid == uid).cloned() else {
            // A secret left behind by an unpair while locked is cleaned up by the next unpair of the same id.
            let gone = vault.os_scope(VAULT_SCOPE).and_then(|s| s.remove(id)).unwrap_or(false);
            return Ok((false, gone));
        };
        let list: Vec<Peer> = g.list.iter().filter(|q| q.id != id).cloned().collect();
        self.save(&list)?;
        g.list = list;
        drop(g);
        self.openings.forget_peer(id);
        let secret_removed = match p.side {
            Side::Listener => true,
            Side::Dialer => vault.os_scope(VAULT_SCOPE).and_then(|s| s.remove(id)).is_ok(),
        };
        Ok((true, secret_removed))
    }

    /// PAIR-2: whether peer `id` may run `cmd` here. `Err` carries the refusal code: `not_found` (no such pairing),
    /// `permission` (the capability is off, or a changing call with changes off), `unsupported` (no capability covers it).
    pub fn allows(&self, id: &str, cmd: &str) -> Result<(), PeerError> {
        let g = self.lock();
        let p = g.list.iter().find(|p| p.id == id).ok_or_else(|| PeerError::new("not_found", "no such paired computer"))?;
        allows(self.is_server(), &p.grants, cmd)
    }
}

/// What a computer answers (`unsupported`) to a command it does not serve over a link. The calling side knows it by this exact text
/// ([`crate::peerlink::Links::call`]), also from computers that run an older BattalionOS: do not change the words.
pub fn not_callable(cmd: &str) -> String {
    format!("{cmd} cannot be called by a paired computer")
}

/// The grant check alone (see [`Peers::allows`]).
pub fn allows(server: bool, grants: &BTreeMap<String, Grant>, cmd: &str) -> Result<(), PeerError> {
    let cap = CAPABILITIES.iter().find(|c| cmd.starts_with(c.prefix)).ok_or_else(|| PeerError::new("unsupported", not_callable(cmd)))?;
    let g = grant_of(server, grants, cap);
    if !cap.available || !g.on {
        let what = if cap.id == DESKTOP {
            "this computer does not let you open its desktop (Settings > Paired computers > Can open this desktop, on it)".to_string()
        } else if cap.id == crate::peersetup::SETUP {
            "this computer does not let you set it up from another computer (Settings > Paired computers > Can set this computer up, on it)".to_string()
        } else if cap.id == crate::peerupdate::UPDATE {
            "this computer does not let you update it (Settings > Paired computers > Can update this computer, on it)".to_string()
        } else {
            format!("this computer does not share {} with you", cap.id)
        };
        return Err(PeerError::new("permission", what));
    }
    if cap.write_commands.contains(&cmd) && !g.write {
        return Err(PeerError::new("permission", format!("this computer does not allow changes to its {}", cap.id)));
    }
    Ok(())
}

/// The vault exists and is unlocked (the dialer's secret goes there).
fn vault_ready(vault: &crate::keyvault::KeyVault) -> Result<(), PeerError> {
    let st = vault.status();
    if !st.exists {
        return Err(PeerError::new("no_vault", "create your keystore first: the pairing secret is kept there"));
    }
    if !st.unlocked {
        return Err(PeerError::new("locked", "unlock your keystore first: the pairing secret is kept there"));
    }
    Ok(())
}

/// A pairing id as the listener makes them (and as a vault name takes them).
pub fn valid_id(id: &str) -> bool {
    id.len() == pairing::ID_SIZE && id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// What the listener answers a right code: `{v, id, secret, name}`.
#[derive(Debug, Deserialize)]
pub struct PairAnswer {
    pub id: String,
    pub secret: String,
    #[serde(default)]
    pub name: String,
}

/// The dialer's pairing request: `POST <url>/v1/peer/pair {v, code, name}`. A refusal keeps the listener's text.
pub fn post_pair(url: &str, code: &str, own_name: &str, timeout: Duration) -> Result<PairAnswer, PeerError> {
    let agent = crate::tls::agent_builder().timeout(timeout).redirects(0).build();
    let body = serde_json::json!({"v": WIRE_VERSION, "code": code, "name": own_name}).to_string();
    let target = format!("{url}{PAIR_ROUTE}");
    let text = match agent.post(&target).set("Content-Type", "application/json").send_string(&body) {
        Ok(r) => r.into_string().map_err(|e| PeerError::new("pair_refused", format!("the other computer's answer was unreadable: {e}")))?,
        Err(ureq::Error::Status(status, r)) => {
            let said = r.into_string().ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string));
            let msg = said.unwrap_or_else(|| format!("the other computer refused the pairing (HTTP {status})"));
            return Err(PeerError::new(if status == 404 { "unsupported" } else { "pair_refused" }, if status == 404 { "that computer cannot be paired with yet (update it)".to_string() } else { msg }));
        }
        Err(ureq::Error::Transport(t)) => return Err(PeerError::new("unreachable", format!("could not reach {url}: {}", t.kind()))),
    };
    let a: PairAnswer = serde_json::from_str(&text).map_err(|_| PeerError::new("pair_refused", "the other computer's answer was unreadable"))?;
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyvault::{KeyVault, VaultSettings};

    fn cheap() -> VaultSettings {
        VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() }
    }

    fn home() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path());
        (d, p)
    }

    #[test]
    fn a_code_is_one_try_and_expires() {
        let (_d, paths) = home();
        let peers = Peers::open_with(&paths, Settings { pair_code_ttl_ms: 100, ..Settings::default() });
        let (code, exp) = peers.start_pair("owner", 0);
        assert_eq!(exp, 100);
        assert_eq!(peers.pair_live_until(50), Some(100));
        assert_eq!(peers.accept("WRONG", "x", 1), Err(PairError::Wrong));
        assert_eq!(peers.accept(&code, "x", 2), Err(PairError::NoLiveCode), "the wrong try spent it");
        let (code, _) = peers.start_pair("owner", 10);
        assert_eq!(peers.accept(&code, "x", 110), Err(PairError::Expired));
        let (code, _) = peers.start_pair("owner", 200);
        peers.cancel_pair();
        assert_eq!(peers.accept(&code, "x", 201), Err(PairError::NoLiveCode));
        assert!(peers.list("owner").is_empty());
    }

    #[test]
    fn the_listener_keeps_only_the_hash_and_unpair_refuses_at_once() {
        let (_d, paths) = home();
        let vault = KeyVault::open_with(&paths, &cheap());
        let peers = Peers::open(&paths);
        let (code, _) = peers.start_pair("owner", 0);
        let a = peers.accept(&code, "anthony-pc\n", 1).unwrap();
        let text = std::fs::read_to_string(paths.peers_dir().join(PEERS_FILE)).unwrap();
        assert!(!text.contains(&a.secret), "the secret is never written on the listener");
        assert!(text.contains(&pairing::hex(&pairing::sha256(&a.secret))));
        let list = peers.list("owner");
        assert_eq!((list.len(), list[0].name.as_str(), list[0].side), (1, "anthony-pc", Side::Listener));
        assert_eq!(list[0].grants, default_grants(false, true), "a new pairing: files on, changes allowed");
        assert!(peers.list("ann").is_empty(), "another person does not see it");
        let bearer = format!("{}.{}", a.id, a.secret);
        assert_eq!(peers.authenticate(&bearer, 2).unwrap().uid, "owner");
        assert!(peers.authenticate(&format!("{}.{}", a.id, "0".repeat(32)), 2).is_none());
        assert!(peers.authenticate(&a.secret, 2).is_none());
        // Another person cannot unpair it; the owner can, and the bearer is refused at once (also after a restart).
        assert_eq!(peers.remove(&vault, "ann", &a.id).unwrap().0, false);
        assert!(Peers::open(&paths).authenticate(&bearer, 3).is_some());
        assert_eq!(peers.remove(&vault, "owner", &a.id).unwrap(), (true, true));
        assert!(peers.authenticate(&bearer, 4).is_none());
        assert!(Peers::open(&paths).authenticate(&bearer, 4).is_none());
    }

    #[test]
    fn the_dialer_keeps_its_secret_in_the_vault_only() {
        let (_d, paths) = home();
        let vault = KeyVault::open_with(&paths, &cheap());
        let peers = Peers::open(&paths);
        let acc = Accepted { id: pairing::new_id('p'), secret: pairing::new_secret().0 };
        // No vault, then a locked one: refused, nothing stored.
        assert_eq!(peers.add_dialer(&vault, "owner", "https://os.example.com/", &acc, "droplet-1", true, 1).unwrap_err().code, "no_vault");
        vault.create("correct horse battery").unwrap();
        vault.lock();
        assert_eq!(peers.add_dialer(&vault, "owner", "https://os.example.com/", &acc, "droplet-1", true, 1).unwrap_err().code, "locked");
        assert!(peers.list("owner").is_empty());
        vault.unlock("correct horse battery").unwrap();
        let v = peers.add_dialer(&vault, "owner", "https://os.example.com/", &acc, "droplet-1", false, 1).unwrap();
        assert_eq!((v.side, v.url.as_deref(), v.grants.get(FILES).copied()), (Side::Dialer, Some("https://os.example.com"), Some(Grant { on: true, write: false })));
        let text = std::fs::read_to_string(paths.peers_dir().join(PEERS_FILE)).unwrap();
        assert!(!text.contains(&acc.secret), "the secret is not in peers.json");
        assert!(!std::fs::read_to_string(paths.os_json()).unwrap_or_default().contains(&acc.secret), "nor in os.json");
        assert!(!serde_json::to_string(&v).unwrap().contains(&acc.secret), "nor in an answer");
        assert_eq!(peers.dialer_bearer(&vault, &acc.id).unwrap().as_str(), format!("{}.{}", acc.id, acc.secret));
        // Unpair forgets the secret too.
        assert_eq!(peers.remove(&vault, "owner", &acc.id).unwrap(), (true, true));
        assert_eq!(vault.os_scope(VAULT_SCOPE).unwrap().value_get(&acc.id).unwrap_err().code(), "not-found");
        assert_eq!(peers.dialer_bearer(&vault, &acc.id).unwrap_err().code, "not_found");
    }

    #[test]
    fn grants_default_to_files_only_and_unknown_capabilities_are_refused() {
        let allows = |g: &BTreeMap<String, Grant>, cmd: &str| allows(false, g, cmd);
        let g = default_grants(false, true);
        assert_eq!(g.keys().collect::<Vec<_>>(), vec![FILES]);
        assert!(allows(&g, "os_fs_list").is_ok() && allows(&g, "os_fs_write").is_ok());
        for cmd in ["os_settings_set", "os_install_app", "os_terminal_open", "os_peer_list", "os_users_list"] {
            assert_eq!(allows(&g, cmd).unwrap_err().code, "unsupported", "{cmd}");
        }
        let ro = default_grants(false, false);
        assert!(allows(&ro, "os_fs_read").is_ok());
        for w in crate::fs::WRITE_COMMANDS {
            assert_eq!(allows(&ro, w).unwrap_err().code, "permission", "{w}");
        }
        let off = BTreeMap::from([(FILES.to_string(), Grant { on: false, write: true })]);
        assert_eq!(allows(&off, "os_fs_list").unwrap_err().code, "permission");
        assert_eq!(allows(&BTreeMap::new(), "os_fs_list").unwrap_err().code, "permission");
    }

    /// SWITCH-1: on a server the desktop grant is on for a pairing that has no row for it, and can be turned off; it covers only
    /// the `os_desktop_*` calls.
    #[test]
    fn a_servers_desktop_grant_is_on_unless_turned_off() {
        let allows = |g: &BTreeMap<String, Grant>, cmd: &str| allows(true, g, cmd);
        let g = default_grants(true, true);
        assert!(allows(&g, DESKTOP_TICKET).is_ok(), "a pairing made before SWITCH-1 may open the desktop");
        let off = BTreeMap::from([(DESKTOP.to_string(), Grant { on: false, write: false })]);
        assert_eq!(allows(&off, DESKTOP_TICKET).unwrap_err().code, "permission");
        assert_eq!(allows(&g, "os_settings_set").unwrap_err().code, "unsupported");
    }

    /// The calls of the three grants that reach past Files.
    const REACH: [(&str, &str); 3] = [(DESKTOP, DESKTOP_TICKET), (crate::peersetup::SETUP, crate::peersetup::INSTALL), (crate::peerupdate::UPDATE, crate::peerupdate::BEGIN)];

    /// A pairing of each side (`Listener`: the other computer dialed; `Dialer`: this one did), made now by a host of this kind.
    fn both_sides(peers: &Peers, vault: &KeyVault) -> [String; 2] {
        let (code, _) = peers.start_pair("owner", 0);
        let listener = peers.accept(&code, "other", 1).unwrap().id;
        let acc = Accepted { id: pairing::new_id('p'), secret: pairing::new_secret().0 };
        peers.add_dialer(vault, "owner", "https://os.example.com", &acc, "other", true, 1).unwrap();
        [listener, acc.id]
    }

    /// SEC-LAND-1: on the person's own computer nothing but their own click lets a paired computer open it, set it up or update it:
    /// new pairings and stored ones (no row), whichever side dialed, also after a restart.
    #[test]
    fn a_desktop_is_never_opened_set_up_or_updated_until_its_owner_says_so() {
        let (_d, paths) = home();
        let vault = KeyVault::open_with(&paths, &cheap());
        vault.create("correct horse battery").unwrap();
        // A host that has not said what it is gets the same rule.
        let peers = Peers::open(&paths);
        for id in both_sides(&peers, &vault) {
            assert_eq!(peers.get(&id).unwrap().grants.keys().collect::<Vec<_>>(), vec![FILES], "no row: the same as a stored pairing from before");
            assert!(peers.allows(&id, "os_fs_write").is_ok(), "Files as before");
            for (cap, cmd) in REACH {
                assert_eq!(peers.allows(&id, cmd).unwrap_err().code, "permission", "{cap}");
            }
            assert_eq!(peers.allows(&id, DESKTOP_TUNNEL).unwrap_err().code, "permission", "nor through the link");
            // One switch turns on one thing, and it stays.
            for (i, (cap, cmd)) in REACH.iter().enumerate() {
                peers.set("owner", &id, None, Some(&BTreeMap::from([(cap.to_string(), Grant { on: true, write: false })]))).unwrap();
                let after = Peers::open(&paths);
                assert!(after.allows(&id, cmd).is_ok(), "{cap}");
                for (_, later) in &REACH[i + 1..] {
                    assert!(after.allows(&id, later).is_err(), "{cap} does not turn on {later}");
                }
            }
        }
    }

    /// SEC-LAND-1: a server is there to be opened, set up and updated from its owner's desktop.
    #[test]
    fn a_servers_new_pairing_has_update_on_and_a_stored_one_follows_setup() {
        let (_d, paths) = home();
        let vault = KeyVault::open_with(&paths, &cheap());
        vault.create("correct horse battery").unwrap();
        let peers = Peers::open(&paths);
        peers.set_server(true);
        let off = Grant { on: false, write: false };
        let set = |id: &str, cap: &str, g: Grant| peers.set("owner", id, None, Some(&BTreeMap::from([(cap.to_string(), g)]))).unwrap();
        for id in both_sides(&peers, &vault) {
            assert_eq!(peers.get(&id).unwrap().grants.get(crate::peerupdate::UPDATE), Some(&Grant { on: true, write: false }));
            for (cap, cmd) in REACH {
                assert!(peers.allows(&id, cmd).is_ok(), "{cap}");
            }
            // Its own switch: turning setup off later leaves it.
            set(&id, crate::peersetup::SETUP, off);
            assert!(peers.allows(&id, crate::peerupdate::BEGIN).is_ok());
        }
        // Stored before `update` existed: no row for it.
        let (d, s, u) = (DESKTOP_TICKET, crate::peersetup::INSTALL, crate::peerupdate::BEGIN);
        let can = |g: &BTreeMap<String, Grant>| [d, s, u].map(|cmd| allows(true, g, cmd).is_ok());
        let mut old = default_grants(false, true);
        assert_eq!(can(&old), [true, true, true], "setup never touched: on, and update with it");
        old.insert(DESKTOP.into(), off);
        assert_eq!(can(&old), [false, true, true]);
        old.insert(crate::peersetup::SETUP.into(), off);
        assert_eq!(can(&old), [false, false, false], "the owner said no to setup: no to updates too");
        old.insert(crate::peerupdate::UPDATE.into(), Grant { on: true, write: false });
        assert_eq!(can(&old), [false, false, true], "its own switch wins");
    }

    /// SWITCH-1: a desktop ticket trades once, for the person it was minted for, and not after it expires.
    #[test]
    fn a_desktop_ticket_is_single_use_and_expires() {
        let (_d, paths) = home();
        let peers = Peers::open_with(&paths, Settings { desktop_ticket_ttl_ms: 100, max_desktop_tickets: 2, ..Settings::default() });
        let (t, exp) = peers.mint_desktop_ticket("owner", 0);
        assert_eq!(exp, 100);
        assert_eq!(peers.redeem_desktop_ticket(&t, 50).as_deref(), Some("owner"));
        assert_eq!(peers.redeem_desktop_ticket(&t, 51), None, "never reused");
        let (t, _) = peers.mint_desktop_ticket("owner", 0);
        assert_eq!(peers.redeem_desktop_ticket(&t, 100), None, "expired");
        assert_eq!(peers.redeem_desktop_ticket(&t, 10), None, "an expired try spent it");
        assert_eq!(peers.redeem_desktop_ticket("not-a-ticket", 0), None);
        let (a, _) = peers.mint_desktop_ticket("owner", 0);
        let (b, _) = peers.mint_desktop_ticket("owner", 0);
        let (c, _) = peers.mint_desktop_ticket("owner", 0);
        assert_eq!(peers.redeem_desktop_ticket(&a, 1), None, "the oldest went past peers.maxDesktopTickets");
        assert!(peers.redeem_desktop_ticket(&b, 1).is_some() && peers.redeem_desktop_ticket(&c, 1).is_some());
        let text = std::fs::read_to_string(paths.peers_dir().join(PEERS_FILE)).unwrap_or_default();
        assert!(!text.contains(&b), "a ticket is never written");
    }

    #[test]
    fn rename_and_grants_change_only_the_callers_own_pairing() {
        let (_d, paths) = home();
        let peers = Peers::open(&paths);
        let (code, _) = peers.start_pair("owner", 0);
        let a = peers.accept(&code, "droplet-1", 1).unwrap();
        assert_eq!(peers.set("ann", &a.id, Some("x"), None).unwrap_err().code, "not_found");
        let v = peers.set("owner", &a.id, Some("  Server  "), None).unwrap();
        assert_eq!((v.name.as_str(), v.remote_name.as_str()), ("Server", "droplet-1"));
        assert_eq!(peers.set("owner", &a.id, Some(""), None).unwrap().name, "droplet-1", "an empty name falls back to its own");
        let off = BTreeMap::from([(FILES.to_string(), Grant { on: true, write: false })]);
        assert_eq!(peers.set("owner", &a.id, None, Some(&off)).unwrap().grants, off);
        let bad = BTreeMap::from([("terminal".to_string(), Grant { on: true, write: true })]);
        assert_eq!(peers.set("owner", &a.id, None, Some(&bad)).unwrap_err().code, "bad_args");
        assert_eq!(Peers::open(&paths).list("owner")[0].grants, off, "kept across a restart");
        assert_eq!(Peers::open(&paths).allows(&a.id, "os_fs_write").unwrap_err().code, "permission");
    }

    /// PAIR-FIX-1: what may go into an app page's `frame-ancestors`: one origin a BattalionOS page has, character for character.
    #[test]
    fn only_a_battalionos_page_origin_passes_and_nothing_can_be_injected() {
        for ok in ["http://tauri.localhost", "tauri://localhost", "http://localhost:8080", "http://127.0.0.1:8831", "http://localhost", "https://os.example.com", "https://os.example.com:8443", "https://203.0.113.7"] {
            assert_eq!(page_origin(ok).as_deref(), Some(ok));
        }
        assert!(page_origin(app_origin()).is_some());
        for bad in [
            "", "*", "https://*", "https://*.example.com", "https:", "https://", "null", "'self'", "data:", "http://os.example.com", "http://192.168.1.5:8080", "http://tauri.localhost:80", "http://tauri.localhost.", "http://a.localhost", "tauri://evil",
            "https://os.example.com/", "https://os.example.com/x", "https://os.example.com?x", "https://os.example.com#x", "https://u@os.example.com", "https://OS.example.com", "https://os.example.com:443", "https://os..example.com", "https://[::1]:8443",
            "https://a.example https://b.example", "https://a.example;script-src *", "https://a.example,https://b.example", "https://a.example\r\nSet-Cookie: x=1", "https://a.example\n", " https://a.example", "https://a.example\t", "https://a.ex\u{0}ample", "https://a_b.example", "https://a.example'", "ftp://a.example", "javascript:alert(1)",
        ] {
            assert_eq!(page_origin(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn links_round_trip_and_only_safe_addresses_pass() {
        let link = make_link("https://os.example.com", "ABCD-EFGH-JKMN-PQRS", "droplet-1");
        assert!(link.starts_with("battalion://peer?v=1&e="));
        assert_eq!(parse_link(&link).unwrap(), Link { url: "https://os.example.com".into(), code: "ABCD-EFGH-JKMN-PQRS".into() });
        assert_eq!(parse_link("battalion://peer?v=2&e=https%3A%2F%2Fa&k=X").unwrap_err().code, "unsupported");
        assert_eq!(parse_link("https://evil.example/?k=1").unwrap_err().code, "bad_args");
        assert_eq!(parse_link("battalion://peer?v=1&e=https%3A%2F%2Fa").unwrap_err().code, "bad_args");
        assert_eq!(check_url("http://127.0.0.1:8080/").unwrap(), "http://127.0.0.1:8080");
        assert_eq!(check_url("http://[::1]:9").unwrap(), "http://[::1]:9");
        // PAIR-FIX-1: the address a fresh server prints is loopback; a name that only looks like it is not.
        assert_eq!(check_url("http://localhost:8080/").unwrap(), "http://127.0.0.1:8080");
        assert_eq!(check_url("http://LOCALHOST").unwrap(), "http://127.0.0.1");
        for bad in ["http://localhost.evil.example:8080", "http://notlocalhost", "http://192.168.1.5:8080", "http://tauri.localhost", "https://tauri.localhost", "https://a.localhost./"] {
            let e = check_url(bad).unwrap_err();
            assert!(e.code == "bad_args" && e.to_string().contains("--public-url"), "{bad}: says what to do next: {e}");
        }
        for bad in ["http://os.example.com", "ftp://a", "https://user:pw@a.example", "https://a.example/?x=1", "javascript:alert(1)", ""] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    /// The whole pairing between two homes over a stand-in for PAIR-2's route (tiny_http on port 0): the dialer's code goes
    /// to the listener, the listener keeps the hash, the dialer the secret, and each lists the other.
    #[test]
    fn two_homes_pair_end_to_end_over_the_pairing_route() {
        let (_a, listener_home) = home();
        let (_b, dialer_home) = home();
        let listener = std::sync::Arc::new(Peers::open(&listener_home));
        let dialer = Peers::open(&dialer_home);
        let vault = KeyVault::open_with(&dialer_home, &cheap());
        vault.create("correct horse battery").unwrap();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let l = listener.clone();
        let t = std::thread::spawn(move || {
            for _ in 0..2 {
                let mut rq = server.recv().unwrap();
                assert_eq!(rq.url(), PAIR_ROUTE);
                let mut body = String::new();
                rq.as_reader().read_to_string(&mut body).unwrap();
                let v: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(v["v"], 1);
                let (status, out) = match l.accept(v["code"].as_str().unwrap(), v["name"].as_str().unwrap(), now_ms()) {
                    Ok(a) => (200, serde_json::json!({"v": 1, "id": a.id, "secret": a.secret, "name": "droplet-1"})),
                    Err(e) => (401, serde_json::json!({"error": e.peer_message()})),
                };
                rq.respond(tiny_http::Response::from_string(out.to_string()).with_status_code(status)).unwrap();
            }
        });
        let (code, _) = listener.start_pair("owner", now_ms());
        let link = parse_link(&make_link(&format!("http://127.0.0.1:{port}"), &code, "listener")).unwrap();
        let v = dialer.pair_with(&vault, "owner", &link, true).unwrap();
        assert_eq!((v.name.as_str(), v.side), ("droplet-1", Side::Dialer));
        let on_listener = listener.list("owner");
        assert_eq!((on_listener.len(), on_listener[0].id.as_str(), on_listener[0].name.as_str()), (1, v.id.as_str(), dialer.own_name().as_str()));
        let bearer = dialer.dialer_bearer(&vault, &v.id).unwrap();
        assert!(listener.authenticate(&bearer, now_ms()).is_some(), "the dialer's secret opens the listener");
        // The same code again: spent.
        let e = dialer.pair_with(&vault, "owner", &link, true).unwrap_err();
        assert_eq!(e.code, "pair_refused");
        assert!(e.message.contains("no pairing code is live"), "{e}");
        t.join().unwrap();
        // Unpair on the listener: the dialer's bearer is refused at once.
        assert!(listener.remove(&vault, "owner", &v.id).unwrap().0);
        assert!(listener.authenticate(&bearer, now_ms()).is_none());
        // Nothing listening: unreachable, no wait.
        let gone = Link { url: format!("http://127.0.0.1:{port}"), code: "X".into() };
        assert_eq!(dialer.pair_with(&vault, "owner", &gone, true).unwrap_err().code, "unreachable");
    }
}

#[cfg(test)]
mod site3_tests {
    use super::*;

    #[test]
    fn services_is_known_off_by_default_and_its_write_is_the_apps() {
        let c = capability_of("os_services_apply").unwrap();
        assert_eq!((c.id, c.by_app), (SERVICES, true));
        assert_eq!(capability_of("os_fs_list").unwrap().id, FILES);
        assert!(capability_of("os_settings_get").is_none());
        let g = default_grants(true, true);
        let allows = |g: &BTreeMap<String, Grant>, cmd: &str| allows(true, g, cmd);
        assert_eq!(allows(&g, "os_services_plan").unwrap_err().code, "permission");
        let mut g = g;
        g.insert(SERVICES.into(), Grant { on: true, write: false });
        // The OS does not know which services calls change something: the app refuses those itself (it gets `write`).
        assert!(allows(&g, "os_services_apply").is_ok());
    }
}
