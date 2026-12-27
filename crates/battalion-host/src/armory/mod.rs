// SPDX-License-Identifier: MPL-2.0
//! The Armory engine: a catalog of apps, a signed package check, install, update with rollback,
//! and remove. It knows no app by name; everything it installs is data in a catalog.
//!
//! ```text
//! catalog   sources (os.json) -> catalog v2 (lenient) -> offline cache <home>/catalog/
//! package   download -> size + sha256 -> minisign (pinned key) -> unzip (path, size, count) -> app.json
//! install   journaled: download, verify, unpack, place, init  (a crash is undone by `recover`)
//! update    journaled: stop, switch, start; a start that never gets ready is rolled back
//! remove    journaled: stop, delete the versions; the state folder stays unless asked
//! ```
//!
//! **Key format** (one rule for every catalog and feed): `publicKey` is the base64 line of a
//! minisign `.pub` file (a whole `.pub` file is accepted too); `signature` is the text of the
//! package's `.minisig` file (prehashed `ED` signatures only; the legacy `Ed` mode is refused).
//! The signature covers the package bytes. The first install pins the key in `current.json`;
//! later updates are checked against the pinned key, never against a newer catalog key.
//! (The older daemon-side Armory verified a raw ed25519 key over a sha256 digest; that format is
//! not accepted here.)
//!
//! One Armory action runs per app at a time (`apps/<id>/armory.lock`). Every number is a named
//! setting in `os.json` under `"armory"` ([`Settings`]) with a default.

pub mod autoupdate;
pub mod bundled;
pub mod catalog;
pub mod catalogmod;
pub mod devicekey;
pub mod exit;
pub mod folder;
pub mod info;
pub mod install;
pub mod localrepo;
pub mod origin;
pub(crate) mod net;
pub mod osupdate;
pub mod pack;
pub mod modloader;
pub mod pcnotices;
pub mod pcrepo;
pub mod pcsource;
pub mod pcsync;
pub mod package;
pub mod personal;
pub mod actions;
pub mod action_rules;
pub mod signreq;
pub mod progress;
pub mod recover;
pub mod remove;
pub mod sent;
pub mod sources;
pub mod sources_runner;
pub mod switch;
// CORE-OUT-1: the catalog pull-request tooling is developer tooling: it lives in the bos-pack binary, not here.
pub mod sig;
pub mod trust;
pub mod update;

pub use bundled::{stage_carried, Bundled, BundledOutcome, BUNDLED_DIR};
pub use catalog::{CatalogEntry, Listing};
pub use sig::key_fingerprint;
pub use folder::{Confirm, FolderInstalled, FolderOptions, LocalInstall, Signing, LOCAL_CHANNEL};
pub use info::Offer;
pub use origin::{AcceptedApp, LocalBuild, Origin, OriginKind, TrustedSource};
pub use localrepo::{LocalRepo, LocalRepoSetting, DEFAULT_REPO, LOCAL_LABEL};
pub use actions::{ActionCall, ActionOffer, ACTION_OP};
pub use action_rules::ActionRule;
pub use signreq::{SignOffer, SIGN_OP};
pub use pcsource::{parse_pair, PairPayload, PAIR_CODE_EXPIRED, PAIR_UNREACHABLE, PAIR_WRONG_PC, PcListing, PcRepoSettings, PcSource, PcStatus};
pub use personal::{InboxEvent, InboxRequest, InboxResult, PersonalApp, PersonalOffer};
pub use install::{Installed, InstalledApp};
pub use progress::{Progress, ProgressSink};
pub use recover::Recovered;
pub use remove::RemoveOptions;
pub use sources::{Sources, SourcesChange, UpdateSeen};
pub use switch::{default_channel, SourceOffer};
pub use update::{Available, UpdateOptions, Updated};

use crate::paths::{BadAppId, Paths};
use crate::supervisor::Supervisor;
use crate::{store, Lock, LockError};
use battalion_app_api::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `os.json` -> `"armory": { ... }`. Unknown keys are ignored; missing keys take the default.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Catalog urls (`https:` or `file:`; loopback `http:` only with `dev_allow_loopback_http`), first wins on a duplicate id.
    pub sources: Vec<String>,
    pub max_catalog_bytes: u64,
    pub max_feed_bytes: u64,
    /// A package larger than this (or than its feed says) is refused before it is stored.
    pub max_package_bytes: u64,
    /// Total bytes after unzipping.
    pub max_unpacked_bytes: u64,
    pub max_file_bytes: u64,
    pub max_entries: usize,
    /// Versions kept on disk per app (current + previous = 2). Older ones are deleted.
    pub keep_versions: usize,
    pub init_timeout_ms: u64,
    /// Ask a running app to get ready before an update (its `prepare`, else its health `busy`). Off: the app is stopped at once.
    pub check_busy: bool,
    /// UPDATE-LIVE-1: how long an update waits for a running app to say it is ready before it offers "Update now" / "Later".
    pub prepare_wait_ms: u64,
    /// How often the app is asked again while the update waits.
    pub prepare_poll_ms: u64,
    /// How often the desktop looks for an idle app whose update was put off ("Later").
    pub pending_check_ms: u64,
    pub http_timeout_ms: u64,
    /// AND-1: this OS runs app pages only (Android): a package with native content (ELF, dex, JAR/APK,
    /// DLL/EXE, Mach-O by magic bytes) and an app with `init` are refused. Default: on for Android, off elsewhere.
    pub pages_only: bool,
    /// AND-2, developer setting (off by default, every platform): also fetch `http:` urls whose host is
    /// loopback (`127.0.0.1`, `[::1]`, `localhost`), for a test catalog or feed. Never on by default.
    pub dev_allow_loopback_http: bool,
    /// MOD-CATALOG-1: module index urls (`file:` or `https:`) the catalog module reads for newer signed modules; each local repo's
    /// `modules-index.json` is read too. Data only: no host is built in.
    pub module_feeds: Vec<String>,
    /// LOCAL-REPO-1: extra local repos kept outside `<home>/local-repos/` (`[{"name","path"}]`). Read only.
    pub local_repos: Vec<LocalRepoSetting>,
    /// PERSONAL-APPS-1: how often the OS reads its inbox (`<home>/inbox/`) for an agent's request.
    pub inbox_poll_ms: u64,
    /// ENGINE-ACTIONS-1: how long the OS waits for an app's engine to answer one action call (a read, a plan, or an approved
    /// write such as an install). The longest of those is a change that runs to its end.
    pub action_engine_timeout_ms: u64,
    /// OS-INBOX-1: a request an agent's tool writes into the home's own `<home>/inbox/` (not the signed-in person's folder) is
    /// handed to the person's inbox only while it is younger than this; an older one is stale and left alone. 0 = never hand over.
    pub legacy_inbox_max_age_ms: u64,
    /// A request file larger than this is refused unread.
    pub max_request_bytes: u64,
    /// SOURCES-LIVE-1: how often the OS reads its remote catalogs and the feeds of installed apps by itself (conditional
    /// requests: an unchanged file costs a `304`). Also read at start, after a resume and when the network comes back.
    pub sources_poll_ms: u64,
    /// A random part of up to this much is added to each wait, so many machines do not ask a catalog at the same moment.
    pub sources_poll_jitter_ms: u64,
    /// After a read that could not reach a source, the next try comes this soon, then twice as late each time, up to
    /// `sourcesPollMs`.
    pub sources_retry_ms: u64,
    /// How often the local sources (os.json, the local repos and their linked folders) are read again even with no file
    /// event (a phone has no file watch; on the desktop it is the safety net for a missed event).
    pub sources_rescan_ms: u64,
    /// File events closer together than this are one change.
    pub sources_debounce_ms: u64,
    /// A rescan tick this much later than planned means the machine slept: the remote sources are read at once.
    pub sources_resume_gap_ms: u64,
    /// CATALOG-FIELDS-1: a catalog entry's screenshots past this many are not listed.
    pub max_screenshots: usize,
    /// A local repo's screenshot file (inlined for the page) larger than this is left out.
    pub max_screenshot_bytes: u64,
    /// DEV-INSTALL-1, "Developer installs" (off by default, per device, revocable): this device also lists the test apps a
    /// paired PC shares from its other local repos, which are signed by their own publisher keys, not the PC's. Each install
    /// shows that key's fingerprint first and pins it like any install. Off: those entries are not listed (installed ones stay).
    pub developer_installs: bool,
    /// AUTO-UPDATE-LIVE-1: on the `local` OS channel the OS reads its feed (and runs "Install updates automatically") this
    /// often, besides at start and on every change of the local repos. The other channels keep the daily check. 0 = daily.
    pub os_local_check_ms: u64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            sources: Vec::new(),
            max_catalog_bytes: 4 << 20,
            max_feed_bytes: 256 << 10,
            max_package_bytes: 2 << 30,
            max_unpacked_bytes: 8 << 30,
            max_file_bytes: 4 << 30,
            max_entries: 100_000,
            keep_versions: 2,
            init_timeout_ms: 120_000,
            check_busy: true,
            prepare_wait_ms: 180_000,
            prepare_poll_ms: 1_000,
            pending_check_ms: 60_000,
            http_timeout_ms: 30_000,
            pages_only: cfg!(bos_mobile),
            dev_allow_loopback_http: false,
            module_feeds: Vec::new(),
            local_repos: Vec::new(),
            inbox_poll_ms: 1_000,
            action_engine_timeout_ms: 600_000,
            legacy_inbox_max_age_ms: 10 * 60_000,
            max_request_bytes: 64 << 10,
            sources_poll_ms: 20 * 60_000,
            sources_poll_jitter_ms: 2 * 60_000,
            sources_retry_ms: 60_000,
            sources_rescan_ms: 30_000,
            sources_debounce_ms: 400,
            sources_resume_gap_ms: 120_000,
            max_screenshots: 8,
            max_screenshot_bytes: 1 << 20,
            developer_installs: false,
            os_local_check_ms: 15 * 60_000,
        }
    }
}

impl Settings {
    pub fn load(paths: &Paths) -> Settings {
        battalion_app_api::settings::section(&paths.os_json(), "armory")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArmoryError {
    BadId(String),
    /// UR-5: the signed-in user's rights do not allow this install.
    Denied(String),
    /// No catalog could be read and nothing was cached.
    Offline(String),
    Fetch { url: String, reason: String },
    NotInCatalog(String),
    NoChannel { id: String, channel: String },
    Catalog(String),
    Feed(String),
    NoPlatform(String),
    /// The app's contract range (or the feed's contract) does not include what this OS speaks.
    ContractNotSupported { id: String, os: u32, min: u32, max: u32 },
    OsTooOld { need: String, have: String },
    /// APP-COMPAT-1: this OS lacks an API version (or the OS version) the app declares; `needs` is the plain text
    /// ("Needs BattalionOS ≥ 0.3.0, bos.net 2.0.0"). Nothing was downloaded when the feed said so first.
    Incompatible { id: String, needs: String },
    TooLarge { what: &'static str, limit: u64 },
    SizeMismatch { expected: u64, got: u64 },
    ShaMismatch,
    BadSignature(String),
    /// The catalog now carries another key than the one pinned at the first install.
    KeyChanged,
    ZipPath(String),
    ZipLimit(String),
    Zip(String),
    Manifest(String),
    /// The package root holds another kind of manifest (`module.json`) instead of `app.json`.
    NotAnApp(String),
    /// LOCAL-REPO-1: a local repo operation was refused.
    LocalRepo(String),
    /// ARMORY-LOCAL-2: an install from a folder waits for the person to agree (the text says to what).
    NeedsConfirm(Confirm),
    IdMismatch { expected: String, got: String },
    VersionMismatch { expected: String, got: String },
    AlreadyInstalled(String),
    NotInstalled(String),
    UpToDate(String),
    /// Another Armory action holds this app.
    Busy,
    /// The app reports work in flight; update later or force.
    AppBusy(u32),
    /// UPDATE-LIVE-1: the app did not get ready within `prepareWaitMs`. The new version stays staged; the app works on.
    /// `reason` completes "<app> will update when ..."; `eta_ms` is the app's own estimate.
    NotReady { version: String, reason: String, eta_ms: Option<u64> },
    WrongState(String),
    /// The new version never became ready. `rolled_back`: the old version runs again; otherwise
    /// the app is left failed (the state schema changed, or the old version did not start either).
    UpdateFailed { reason: String, rolled_back: bool },
    SchemaBump { from: u32, to: u32 },
    NoPrevious,
    Init(String),
    /// AND-1: refused on a platform that runs app pages only; the text says why.
    PagesOnly(String),
    /// BOS-ARMORY-APP-1: the app asks for a privileged permission (`armory.manage`) and is not signed by the OS publisher.
    Privileged { id: String, permission: String },
    /// PCREPO-4: pairing with a PC, or a paired PC, refused (the text says why and what to do).
    PcSource(String),
    /// OS-BIN-1: the package's command-line tools cannot be placed (a name another app ships, a file missing from the package).
    Tools(String),
    Io(String),
}

impl std::fmt::Display for ArmoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use ArmoryError::*;
        match self {
            BadId(i) => write!(f, "app id '{i}' is not allowed"),
            Denied(m) => f.write_str(m),
            Offline(m) => write!(f, "no catalog available (offline, nothing cached): {m}"),
            Fetch { url, reason } => write!(f, "could not fetch {url}: {reason}"),
            NotInCatalog(i) => write!(f, "app '{i}' is not in any catalog"),
            NoChannel { id, channel } => write!(f, "app '{id}' has no channel '{channel}'"),
            Catalog(m) => write!(f, "catalog: {m}"),
            Feed(m) => write!(f, "feed: {m}"),
            NoPlatform(p) if p.starts_with("android-") => write!(f, "not available on phones yet (the feed has no {p} package)"),
            NoPlatform(p) => write!(f, "the feed has no package for {p}"),
            PagesOnly(m) => write!(f, "not installed: {m}; on this device BattalionOS runs app pages only"),
            Privileged { id, permission } => write!(f, "app '{id}' asks for the '{permission}' permission, which only an app signed by BattalionOS itself may have; refused"),
            ContractNotSupported { id, os, min, max } => write!(f, "app '{id}' needs contract {min}..{max}, this OS speaks {os}"),
            OsTooOld { need, have } => write!(f, "the app needs OS {need} or newer, this is {have}"),
            Incompatible { id, needs } => write!(f, "'{id}' cannot run on this BattalionOS: {needs}"),
            TooLarge { what, limit } => write!(f, "{what} is larger than the limit of {limit} bytes"),
            SizeMismatch { expected, got } => write!(f, "package is {got} bytes, the feed says {expected}"),
            ShaMismatch => write!(f, "package sha256 does not match the feed"),
            BadSignature(m) => write!(f, "package signature check failed: {m}"),
            KeyChanged => write!(f, "the catalog key differs from the key pinned at install; refused"),
            ZipPath(p) => write!(f, "package entry '{p}' leaves the package"),
            ZipLimit(m) => write!(f, "package is too big or too odd to unpack: {m}"),
            Zip(m) => write!(f, "package is not a valid zip: {m}"),
            Manifest(m) => write!(f, "package manifest: {m}"),
            NotAnApp(m) => write!(f, "this package is not an app: {m}"),
            LocalRepo(m) => write!(f, "local repo: {m}"),
            NeedsConfirm(m) => write!(f, "{m}"),
            IdMismatch { expected, got } => write!(f, "package is app '{got}', expected '{expected}'"),
            VersionMismatch { expected, got } => write!(f, "package is version {got}, the feed says {expected}"),
            AlreadyInstalled(i) => write!(f, "app '{i}' is already installed"),
            NotInstalled(i) => write!(f, "app '{i}' is not installed"),
            UpToDate(v) => write!(f, "already at {v}"),
            Busy => write!(f, "the app is busy with another Armory action"),
            AppBusy(n) => write!(f, "the app is still working ({n} {} running); update when it is done, or choose Update now", if *n == 1 { "task" } else { "tasks" }),
            NotReady { version, reason, .. } => write!(f, "version {version} is downloaded and ready; the app will update when {reason}. Choose Update now to update anyway (its work is saved and resumed), or Later"),
            WrongState(m) => write!(f, "{m}"),
            UpdateFailed { reason, rolled_back: true } => write!(f, "the new version did not start ({reason}); the previous version runs again. Try again later, or report it to the app's maker"),
            UpdateFailed { reason, rolled_back: false } => write!(f, "the new version did not start ({reason}) and the previous version could not be started for you; choose Roll back, or install the app again"),
            SchemaBump { from, to } => write!(f, "state schema changes {from} -> {to}; the automatic rollback is refused"),
            NoPrevious => write!(f, "there is no previous version to go back to"),
            Init(m) => write!(f, "init failed: {m}"),
            PcSource(m) => write!(f, "{m}"),
            Tools(m) => write!(f, "{m}"),
            Io(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for ArmoryError {}
impl ArmoryError {
    /// TRUST-1: a [`Confirm::DifferentSource`] asked where the source is not known (the package check) names `source`.
    pub fn from_source(self, source: &str) -> ArmoryError {
        match self {
            ArmoryError::NeedsConfirm(Confirm::DifferentSource { id, source: s, fingerprint, powers }) if s.is_empty() => ArmoryError::NeedsConfirm(Confirm::DifferentSource { id, source: source.into(), fingerprint, powers }),
            e => e,
        }
    }
}
impl From<BadAppId> for ArmoryError {
    fn from(e: BadAppId) -> ArmoryError {
        ArmoryError::BadId(e.0)
    }
}
impl From<crate::tools::ToolError> for ArmoryError {
    fn from(e: crate::tools::ToolError) -> ArmoryError {
        ArmoryError::Tools(e.to_string())
    }
}
impl From<io::Error> for ArmoryError {
    fn from(e: io::Error) -> ArmoryError {
        ArmoryError::Io(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, ArmoryError>;

/// Where bytes come from. The default speaks `https:` and `file:`; tests plug in their own
/// (a cut connection, a server that lies).
pub trait Fetcher: Send + Sync {
    fn open(&self, url: &str) -> io::Result<Box<dyn Read + Send>>;
    /// BOS-UPDATE-1: the reader and the size the server announced (0 when unknown), so a download can show a real percent.
    fn open_sized(&self, url: &str) -> io::Result<(Box<dyn Read + Send>, u64)> {
        Ok((self.open(url)?, 0))
    }
    /// SOURCES-LIVE-1: a read that may answer "not modified" when `known` (the validators of the copy the OS holds) still
    /// matches. The default always reads the whole file and keeps no validators.
    fn open_if(&self, url: &str, known: &Validator) -> io::Result<Conditional> {
        let _ = known;
        Ok(Conditional::Fresh(self.open(url)?, Validator::default()))
    }
}

/// SOURCES-LIVE-1: the HTTP validators of a copy the OS keeps (`ETag`, `Last-Modified`), sent back as `If-None-Match` and
/// `If-Modified-Since`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Validator {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

impl Validator {
    pub fn is_empty(&self) -> bool {
        self.etag.is_none() && self.last_modified.is_none()
    }
}

/// SOURCES-LIVE-1: what a conditional read answered.
pub enum Conditional {
    /// The copy the OS holds is still current (`304`).
    NotModified,
    /// The whole file, with the validators to send next time (empty when the server gave none).
    Fresh(Box<dyn Read + Send>, Validator),
}

pub struct DefaultFetcher {
    pub timeout_ms: u64,
    /// [`Settings::dev_allow_loopback_http`].
    pub allow_loopback_http: bool,
}

pub use battalion_app_api::catalog::is_loopback_http;

/// A local path as a `file://` url (forward slashes, a `\\?\` prefix dropped). REF-SMALL-1: the one copy.
pub(crate) fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_start_matches("//?/").to_string();
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

/// `file:///C:/x/y`, `file:///x/y`, `file:C:\x\y` -> a path.
pub fn file_url_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file:")?;
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    let b = rest.as_bytes();
    let rest = if b.len() >= 3 && b[0] == b'/' && b[2] == b':' { &rest[1..] } else { rest };
    Some(PathBuf::from(rest))
}

impl Fetcher for DefaultFetcher {
    fn open(&self, url: &str) -> io::Result<Box<dyn Read + Send>> {
        self.open_sized(url).map(|(r, _)| r)
    }

    fn open_if(&self, url: &str, known: &Validator) -> io::Result<Conditional> {
        if file_url_path(url).is_some() || known.is_empty() {
            return self.open_if_plain(url);
        }
        let (agent, url) = self.agent(url)?;
        let mut req = agent.get(url);
        if let Some(e) = &known.etag {
            req = req.set("If-None-Match", e);
        }
        if let Some(m) = &known.last_modified {
            req = req.set("If-Modified-Since", m);
        }
        let resp = req.call().map_err(|e| io::Error::other(e.to_string()))?;
        if resp.status() == 304 {
            return Ok(Conditional::NotModified);
        }
        let v = validator_of(&resp);
        Ok(Conditional::Fresh(Box::new(resp.into_reader()), v))
    }

    fn open_sized(&self, url: &str) -> io::Result<(Box<dyn Read + Send>, u64)> {
        if let Some(p) = file_url_path(url) {
            let f = std::fs::File::open(p)?;
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            return Ok((Box::new(f), len));
        }
        let (agent, url) = self.agent(url)?;
        let resp = agent.get(url).call().map_err(|e| io::Error::other(e.to_string()))?;
        let len = resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0);
        Ok((Box::new(resp.into_reader()), len))
    }
}

impl DefaultFetcher {
    /// The agent for an http(s) url this fetcher may read (https; loopback http only with the developer setting).
    fn agent<'u>(&self, url: &'u str) -> io::Result<(ureq::Agent, &'u str)> {
        let loopback = self.allow_loopback_http && is_loopback_http(url);
        if !url.starts_with("https://") && !loopback {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the address must start with https:// (or file: for a folder on this computer)"));
        }
        let t = std::time::Duration::from_millis(self.timeout_ms);
        Ok((crate::tls::agent_builder().timeout_connect(t).timeout_read(t).build(), url))
    }

    /// A plain read that still keeps the validators the server sent (a file has none).
    fn open_if_plain(&self, url: &str) -> io::Result<Conditional> {
        if file_url_path(url).is_some() {
            return Ok(Conditional::Fresh(self.open(url)?, Validator::default()));
        }
        let (agent, url) = self.agent(url)?;
        let resp = agent.get(url).call().map_err(|e| io::Error::other(e.to_string()))?;
        let v = validator_of(&resp);
        Ok(Conditional::Fresh(Box::new(resp.into_reader()), v))
    }
}

fn validator_of(resp: &ureq::Response) -> Validator {
    let h = |n: &str| resp.header(n).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    Validator { etag: h("ETag"), last_modified: h("Last-Modified") }
}

pub struct Armory {
    pub(crate) paths: Paths,
    pub(crate) sup: Supervisor,
    pub(crate) fetcher: Arc<dyn Fetcher>,
    pub(crate) settings: Settings,
    pub(crate) os_version: Version,
    pub(crate) sink: std::sync::Mutex<Option<ProgressSink>>,
    /// BOS-ARMORY-APP-1: the OS publisher's key lines ([`trust`]): the only keys that may sign an app holding a privileged
    /// permission. Empty = no app may hold one.
    pub(crate) os_keys: std::sync::RwLock<Vec<String>>,
    /// PCREPO-4: what the `pc://` transport last saw of each paired PC (shared with the fetcher).
    pub(crate) pc_state: Arc<pcsource::PcState>,
    /// SOURCES-LIVE-1: the source lists in use (`armory.sources`, `armory.localRepos`): read from os.json at start and again
    /// whenever the sources service sees os.json change ([`Armory::reload_sources`]), so an edit needs no restart.
    pub(crate) lists: std::sync::RwLock<SourceLists>,
    /// SOURCES-LIVE-1: one writer of `<home>/catalog/validators.json` at a time.
    pub(crate) validators_gate: std::sync::Mutex<()>,
    /// SOURCES-LIVE-1: the lists os.json held at the last read (`None` until it was read: an Armory made with its own settings
    /// keeps them until os.json changes).
    pub(crate) lists_file: std::sync::Mutex<Option<SourceLists>>,
}

/// SOURCES-LIVE-1: the parts of [`Settings`] that name where apps come from; they follow os.json while the OS runs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceLists {
    pub sources: Vec<String>,
    pub local_repos: Vec<LocalRepoSetting>,
}

impl Armory {
    /// `os_version` is the version of this BattalionOS (`major.minor.patch`), checked against
    /// each app's `minOs`.
    pub fn new(paths: Paths, sup: Supervisor, os_version: &str) -> Armory {
        let settings = Settings::load(&paths);
        let fetcher = Arc::new(DefaultFetcher { timeout_ms: settings.http_timeout_ms, allow_loopback_http: settings.dev_allow_loopback_http });
        let a = Armory::with_parts(paths, sup, os_version, settings, fetcher);
        *a.lists_file.lock().unwrap_or_else(|p| p.into_inner()) = Some(a.lists.read().unwrap_or_else(|p| p.into_inner()).clone());
        a
    }

    /// The supervisor that runs this Armory's apps (shared, not a copy).
    pub fn supervisor(&self) -> Supervisor {
        self.sup.clone()
    }
    pub fn with_parts(paths: Paths, sup: Supervisor, os_version: &str, settings: Settings, fetcher: Arc<dyn Fetcher>) -> Armory {
        let os_version = Version::parse(os_version).unwrap_or(Version { parts: [0, 0, 0], pre: None });
        // PCREPO-4: `pc://` urls (a paired PC) go through the pinned-TLS transport; every other url to `fetcher` as before.
        let pc_state = Arc::new(pcsource::PcState::default());
        let fetcher: Arc<dyn Fetcher> = Arc::new(pcsource::PcRouter { inner: fetcher, paths: paths.clone(), read_ms: settings.http_timeout_ms, state: pc_state.clone() });
        let lists = std::sync::RwLock::new(SourceLists { sources: settings.sources.clone(), local_repos: settings.local_repos.clone() });
        Armory { paths, sup, fetcher, settings, os_version, sink: std::sync::Mutex::new(None), os_keys: Default::default(), pc_state, lists, validators_gate: Default::default(), lists_file: Default::default() }
    }

    /// SOURCES-LIVE-1: the catalog urls in use (os.json `armory.sources`, as last read).
    pub fn source_urls(&self) -> Vec<String> {
        self.lists.read().unwrap_or_else(|p| p.into_inner()).sources.clone()
    }

    /// SOURCES-LIVE-1: read `armory.sources` and `armory.localRepos` from os.json again; when they differ from the last read
    /// they replace the lists in use and the answer is `true`. The first read of an Armory made with its own settings only
    /// remembers what os.json says. An os.json that is not valid json right now (an editor half way through a save) changes
    /// nothing: the next read takes it.
    pub fn reload_sources(&self) -> bool {
        let text = match std::fs::read(self.paths.os_json()) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => b"{}".to_vec(),
            Err(_) => return false,
        };
        let Ok(root) = serde_json::from_slice::<serde_json::Value>(&text) else { return false };
        let section = root.get("armory").cloned().unwrap_or(serde_json::Value::Null);
        let read: Settings = if section.is_null() { Settings::default() } else {
            match serde_json::from_value(section) {
                Ok(s) => s,
                Err(_) => return false,
            }
        };
        let next = SourceLists { sources: read.sources, local_repos: read.local_repos };
        let mut last = self.lists_file.lock().unwrap_or_else(|p| p.into_inner());
        match last.as_ref() {
            None => {
                *last = Some(next);
                false
            }
            Some(prev) if *prev == next => false,
            Some(_) => {
                *last = Some(next.clone());
                *self.lists.write().unwrap_or_else(|p| p.into_inner()) = next;
                true
            }
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }
    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// One Armory action per app. Not `app.lock`: the supervisor takes that while it starts.
    pub(crate) fn lock_app(&self, id: &str) -> Result<Lock> {
        let path = self.paths.app_dir(id)?.join("armory.lock");
        match Lock::try_acquire(&path) {
            Ok(l) => Ok(l),
            Err(LockError::Busy) => Err(ArmoryError::Busy),
            Err(LockError::Io(e)) => Err(e.into()),
        }
    }

    /// Journal one step, then (tests only) die here if asked: `BATTALION_KILL_AT=<step>` with the
    /// `crash-points` feature ends the process at once, with no cleanup, like a power cut.
    pub(crate) fn step(&self, j: &crate::journal::Journal, tx: u64, name: &str) -> Result<()> {
        j.step(tx, name)?;
        if let Some((app, op)) = j.who() {
            self.report(Progress::stage(app, op, name));
        }
        self.point(name);
        Ok(())
    }

    #[allow(unused_variables)]
    pub(crate) fn point(&self, name: &str) {
        #[cfg(feature = "crash-points")]
        if std::env::var("BATTALION_KILL_AT").is_ok_and(|v| v == name) {
            std::process::exit(99);
        }
    }

    /// Read a small remote document, capped.
    pub(crate) fn fetch_small(&self, url: &str, max: u64, what: &'static str) -> Result<Vec<u8>> {
        net::fetch_small(&*self.fetcher, url, max, what)
    }
}

/// Per-app sidecar `apps/<id>/armory.json`: what the Armory needs to remember beyond `current.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub channel: String,
    /// State schema of the current version (from its manifest).
    #[serde(rename = "stateSchema")]
    pub state_schema: u32,
    /// State schema of the previous version, when there is one.
    #[serde(default, rename = "previousStateSchema")]
    pub previous_state_schema: Option<u32>,
    /// The app named its own state folder; the OS never deletes it.
    #[serde(default, rename = "customStateDir")]
    pub custom_state_dir: bool,
    /// UPDATE-LIVE-1: "Later" was chosen for this version; it is applied at the app's next start or next idle moment.
    #[serde(default, rename = "pendingUpdate", skip_serializing_if = "Option::is_none")]
    pub pending_update: Option<String>,
    /// APP-COMPAT-1: where the installed version came from (source, version, sha256 integrity). Updates follow it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// APP-COMPAT-1: the remote origin the app had before a local build replaced it ("Back to release").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<Origin>,
    /// APP-COMPAT-1: the app was installed under the OS publisher key (an OS-owned app such as the Armory).
    #[serde(default, rename = "osOwned", skip_serializing_if = "std::ops::Not::not")]
    pub os_owned: bool,
    /// APP-COMPAT-1: the privileged permissions an OS-owned app keeps after the person moved it to a source they trust
    /// (a local repo): same app id, a confirmed key. Empty while the app runs under the OS key.
    #[serde(default, rename = "keptPrivileges", skip_serializing_if = "Vec::is_empty")]
    pub kept_privileges: Vec<String>,
}

impl Meta {
    /// REF-SMALL-1: the sidecar of an app that has none yet, on `channel`.
    pub fn default_for(channel: &str) -> Meta {
        Meta { channel: channel.into(), state_schema: 1, previous_state_schema: None, custom_state_dir: false, pending_update: None, origin: None, release: None, os_owned: false, kept_privileges: Vec::new() }
    }
}

pub(crate) fn meta_path(paths: &Paths, id: &str) -> Result<PathBuf> {
    Ok(paths.app_dir(id)?.join("armory.json"))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Remove a folder tree; a missing folder is fine.
pub(crate) fn remove_tree(p: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
