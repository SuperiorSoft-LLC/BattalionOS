// SPDX-License-Identifier: MPL-2.0
//! `app.json`: the manifest at the root of a `.bosapp` package.

use crate::version::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MANIFEST_VERSION: u32 = 1;

/// Unknown fields are ignored on purpose (serde's default): a newer manifest must still load.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub manifest: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    pub contract: ContractRange,
    #[serde(default, rename = "minOs")]
    pub min_os: Option<String>,
    /// APP-COMPAT-1: the OS APIs the app was built against (`[{"api": "bos.keystore", "version": "1.0.0"}]`, see
    /// [`crate::compat`]). Empty = legacy: treated as compatible, shown with "no compatibility info".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<crate::compat::ApiRequire>,
    /// APP-COMPAT-1: npm-style engine ranges; `battalionos` is read (`">=0.2.16 <0.4"`), any other key is ignored.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub engines: BTreeMap<String, String>,
    /// Per platform key (`windows-x86_64`). Empty = no process part (UI-only app).
    #[serde(default)]
    pub process: BTreeMap<String, ProcessSpec>,
    #[serde(default)]
    pub ui: Option<UiSpec>,
    #[serde(default)]
    pub init: Option<InitSpec>,
    #[serde(default)]
    pub state: Option<StateSpec>,
    #[serde(default)]
    pub cli: Vec<CliSpec>,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// SVC-APP-2: permissions the app uses when the OS offers them and runs without otherwise. An OS grants the ones it knows
    /// (asked for like `permissions`) and ignores the rest, so one package installs on an OS from before a permission existed:
    /// an older OS never reads this field. A name here is never refused as unknown.
    #[serde(default, rename = "optionalPermissions", skip_serializing_if = "Vec::is_empty")]
    pub optional_permissions: Vec<String>,
    /// OPEN-WITH-1: the file types the app opens (`os_open_with` offers it for them). Empty = it opens none.
    #[serde(default, rename = "fileTypes")]
    pub file_types: Vec<FileType>,
    /// CRUD-7: the OS libraries the app's page loads and the API major it wants (`{"crud": "1"}`, served at
    /// `/_bos/sdk/crud/1/...`), or `"own"` when the app ships its own copy. Empty = none declared (a page may still load one).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sdk: BTreeMap<String, String>,
    /// CAL-AGENT-1: the actions an agent may ask the app to run (`{"events.add": {"title": "Add events", "write": true}}`).
    /// The app's own page runs each one (`os_app_action_take` / `os_app_action_done`); a `write` action runs only after the
    /// person approves the exact request. Empty = the app offers none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, ActionSpec>,
    /// ENGINE-ACTIONS-1: the path of the app's process part (its engine) that answers the `actions` itself, with no page:
    /// `POST <path> {rid, action, args, previewOf?}` with the app's per-start token -> `{ok: true, value}` or `{ok: false,
    /// error}`. The OS starts the engine when it is stopped and hands it each call (the preview read and the approved write,
    /// after the person's Allow). Left out = the app's page answers (a desktop with a window; nothing answers on a server).
    #[serde(default, rename = "actionCall", skip_serializing_if = "Option::is_none")]
    pub action_call: Option<String>,
    /// OS-ENV-1: what the app gives every BattalionOS terminal and every tool the OS starts (`{"env": {"BOS_<ID>_HOME": "."}}`).
    /// Empty = it exports nothing. See [`Exports`].
    #[serde(default, skip_serializing_if = "Exports::is_empty")]
    pub exports: Exports,
    /// COLL-SYNC-2: the shared collections the app uses (`{"<slug>": {"title", "access", "sync", "definition"}}`). The page
    /// may use the file calls under `Collections/<slug>/` for these, without `files.read`/`files.write`. Empty = none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub collections: BTreeMap<String, CollectionSpec>,
    /// SITE-3: the paired-computer capability this app's process part serves (`{"capability": "services", "call":
    /// "/peer/v1/call"}`). A paired computer granted that capability has its calls (the capability's command prefix) handed
    /// to `POST <process url><call>` with the app's per-start token; the app also may send that capability's calls to the
    /// computers its person paired (`peer.call`, permission `peers`). None = the app serves none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<PeerSpec>,
}

/// SITE-3: what a paired computer may reach of an app (see [`Manifest::peer`]). Unknown keys are refused.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PeerSpec {
    /// The capability id, one the OS knows (`battalion_host::peers::CAPABILITIES`) and serves through an app.
    pub capability: String,
    /// The process part's path that takes one call: `POST {cmd, args, peer, write}` -> `{ok, value}` / `{ok: false, code, error}`.
    pub call: String,
}

/// COLL-SYNC-2: one declared collection. Unknown keys are refused, so keys can be added later without guessing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CollectionSpec {
    /// What the person reads ("Uses: <title>"). Required.
    #[serde(default)]
    pub title: String,
    pub access: CollectionAccess,
    /// The app would like the collection on the person's other devices. It only lets the OS offer it.
    #[serde(default)]
    pub sync: bool,
    /// The package file the OS writes as `Collections/<slug>/collection.json` when none is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
}

/// COLL-SYNC-2: what the app may do in a declared collection.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CollectionAccess {
    Read,
    ReadWrite,
}

/// COLL-SYNC-2: a collection slug: 1 to 64 of `a-z`, `0-9`, `-`.
pub fn valid_collection_slug(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// OS-ENV-1: a package's exports. `env`: variable name -> a path relative to the app's own OS-given data folder (its state
/// folder, `BOS_APP_DATA`; `.` is the folder itself). The OS sets each one, as an absolute path, in every BattalionOS terminal
/// session and every process it starts, while the app is installed. A name is scoped to the app ([`export_env_prefix`]), never
/// one the OS reserves ([`reserved_env`]); a name another installed app exports refuses the install.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Exports {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl Exports {
    pub fn is_empty(&self) -> bool {
        self.env.is_empty()
    }
}

/// OS-ENV-1: the prefix every variable app `id` exports starts with: `BOS_`, the id upper case with `-` as `_`, then `_`
/// (`my-app` -> `BOS_MY_APP_`).
pub fn export_env_prefix(id: &str) -> String {
    format!("BOS_{}_", id.to_ascii_uppercase().replace('-', "_"))
}

/// OS-ENV-1: names the OS sets itself, so no app may export them: `BATTALION_*`, `BOS_PATH`, `BOS_APP_*` (`BOS_APP_DATA` and
/// what follows it), `BOS_OS_*`, `PATH` and `XDG_*`. Case-insensitive, as Windows reads names.
pub fn reserved_env(name: &str) -> bool {
    let u = name.to_ascii_uppercase();
    u == "PATH" || u == crate::env::BOS_PATH || u.starts_with("BATTALION_") || u.starts_with("BOS_APP_") || u.starts_with("BOS_OS_") || u.starts_with("XDG_")
}

/// OS-ENV-1: why export `name = value` of app `id` is refused, or `None` when it is fine.
pub fn export_env_problem(id: &str, name: &str, value: &str) -> Option<String> {
    let prefix = export_env_prefix(id);
    if reserved_env(name) {
        return Some(format!("'{name}' is a name the OS sets itself (BATTALION_*, BOS_PATH, BOS_APP_*, BOS_OS_*, PATH, XDG_*)"));
    }
    let tail_ok = name.len() > prefix.len() && name.starts_with(&prefix) && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    if !tail_ok {
        return Some(format!("'{name}' is not a name of this app: it must be {prefix}<NAME> (upper case A-Z, 0-9, '_')"));
    }
    if value != "." && !safe_rel_path(value) {
        return Some(format!("the value of '{name}' ('{value}') must be a path inside the app's data folder ('.' or a relative path, no '..')"));
    }
    None
}

/// CAL-AGENT-1: one action an app offers to agents. `title` is what the person reads on the approval ("Add events");
/// `write` = it changes something, so the OS asks the person first. A read (`write: false`) runs without asking.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionSpec {
    pub title: String,
    #[serde(default)]
    pub write: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// CM-UI2: on a `write` action, the name of a read action of the same app that answers the plan of the same arguments
    /// (what will change, warnings, a refusal). The OS runs it on the app's page before it asks the person, and the Allow
    /// prompt shows that plan. Left out = the prompt shows the arguments only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// ALWAYS-ALLOW-1: what a write action can touch that no standing rule may cover: any of `signing`, `secrets`, `spending`,
    /// `deleting`, `public`, `outside-os`, `catalog-trust`. Any entry (a name the OS does not know counts too) means the prompt
    /// never offers "Always allow" for this action: the person answers every time. The app declares this per ACTION; what
    /// permissions the app holds does not decide it (ALWAYS-ALLOW-2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risk: Vec<String>,
    /// ALWAYS-ALLOW-2: an action that can run on another machine names the argument that says which (`arg`) and the values
    /// that mean this PC (`local`). "Always allow" is offered only when the request names one of those values; any other
    /// target, or none, always asks. The rule keeps the target it was made for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ActionTarget>,
}

/// ALWAYS-ALLOW-2: how an action names the machine it runs on (see [`ActionSpec::target`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionTarget {
    pub arg: String,
    pub local: Vec<String>,
}

/// CAL-AGENT-1: an action name: 1 to 64 of `a-z`, `0-9`, `.`, `-`, `_`, starting with a letter (`events.add`).
pub fn valid_action_name(n: &str) -> bool {
    let mut c = n.chars();
    matches!(c.next(), Some('a'..='z')) && n.len() <= 64 && n.chars().all(|c| matches!(c, 'a'..='z' | '0'..='9' | '.' | '-' | '_'))
}

/// OPEN-WITH-1: one kind of file an app opens: extensions (`"md"`, no dot) and/or MIME types (`"text/markdown"`, `"text/*"`),
/// and the label a person sees in the chooser ("Markdown document").
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileType {
    pub label: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub mime: Vec<String>,
}

/// An extension of `fileTypes`: 1 to 16 of `a-z`, `0-9`, `-`, `_`, `+` (lower case, no dot).
pub fn valid_extension(e: &str) -> bool {
    (1..=16).contains(&e.len()) && e.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_' | b'+'))
}

/// A MIME type of `fileTypes`: `type/subtype` or `type/*`, lower case, at most 127 characters.
pub fn valid_mime(m: &str) -> bool {
    let tok = |t: &str| !t.is_empty() && t.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'.' | b'+' | b'_'));
    match m.split_once('/') {
        Some((t, s)) => m.len() <= 127 && tok(t) && (s == "*" || tok(s)),
        None => false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContractRange {
    pub min: u32,
    pub max: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProcessSpec {
    /// The app's library inside the package (`.dll`, `.dylib` or `.so`, by target). BattalionOS loads
    /// it on the app's own worker and calls its `run`; see [`crate::abi`].
    #[serde(default)]
    pub library: String,
    /// Refused: an app is a library, not a program. Read only so the package check can say so.
    #[serde(default, skip_serializing)]
    pub exec: Option<String>,
    /// Name prefixes (`MYAPP_`) of the OS's own environment that the app must not inherit. Variables
    /// starting `BATTALION_` are always removed; the contract values are then set; the rest passes.
    #[serde(default, rename = "envScrub")]
    pub env_scrub: Vec<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_ready", rename = "readyTimeoutMs")]
    pub ready_timeout_ms: u64,
    #[serde(default = "default_stop", rename = "stopTimeoutMs")]
    pub stop_timeout_ms: u64,
}
fn default_ready() -> u64 {
    60_000
}
fn default_stop() -> u64 {
    10_000
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UiSpec {
    pub entry: String,
    #[serde(default)]
    pub window: Option<WindowSpec>,
    #[serde(default)]
    pub connect: Vec<String>,
    /// WEB-5: the page keeps data in the browser (localStorage, IndexedDB, cookies). A browser OS that can only give pages an
    /// opaque origin (`web.appOrigins: sandbox`, no storage) refuses to open such an app, with a message, rather than run it
    /// with its data silently lost. Default false: the app keeps its data through the OS (`os_store_*`, collections).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub storage: bool,
}

/// `ui.window`: how the app's main window opens (WINDOW-MODEL-1). Every field is optional; an app that sets nothing opens `fill`
/// with no chrome, as every app did before. `width`/`height` are the initial size (they were required; every old manifest still loads).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WindowSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// `fill` (default) | `windowed` | `external`. Kept as text so an unknown mode is refused by name (`BadWindow`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Initial position in the desktop area (windowed) or on the monitor (external).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resizable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_height: Option<u32>,
    /// Which title-bar controls show. Absent: none for `fill`, all for `windowed` and `external`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chrome: Option<crate::windows::WindowChrome>,
    /// The main window has a taskbar entry (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taskbar: Option<bool>,
    /// OS-WINMODE-1: the presentations every window of the app allows (`window`, `modal`, `sheet`, `fullscreen`, `overlay`).
    /// Absent = `["window"]` (every app before). Kept as text so an unknown one is refused by name (`BadWindow`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentations: Option<Vec<String>>,
    /// OS-WINMODE-1: the one a window opens in when the call names none (must be in `presentations`; absent: `window`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<String>,
}

/// WINDOW-MODEL-1: how an app's main window launches (`ui.window.mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchMode {
    /// Fills the desktop area above the taskbar (a full-screen app).
    #[default]
    Fill,
    /// A window inside the desktop (the Files app).
    Windowed,
    /// Its own OS window.
    External,
}

impl LaunchMode {
    pub fn parse(s: &str) -> Option<LaunchMode> {
        match s {
            "fill" => Some(LaunchMode::Fill),
            "windowed" => Some(LaunchMode::Windowed),
            "external" => Some(LaunchMode::External),
            _ => None,
        }
    }
}

/// The largest width or height a manifest may ask for (px).
pub const WINDOW_MAX_PX: u32 = 16384;

impl WindowSpec {
    /// The launch mode (an unknown one is refused at validation, so it never reaches here; `fill` then).
    pub fn launch_mode(&self) -> LaunchMode {
        self.mode.as_deref().and_then(LaunchMode::parse).unwrap_or_default()
    }

    /// OS-WINMODE-1: what the app allows and prefers (unknown names never get here: refused at validation).
    pub fn app_presentations(&self) -> crate::presentation::AppPresentations {
        use crate::presentation::Presentation;
        crate::presentation::AppPresentations {
            allowed: self.presentations.iter().flatten().filter_map(|p| Presentation::parse(p)).collect(),
            preferred: self.presentation.as_deref().and_then(Presentation::parse),
        }
    }

    fn check(&self) -> Result<(), String> {
        use crate::presentation::Presentation;
        if let Some(list) = &self.presentations {
            if list.is_empty() {
                return Err("presentations is empty (leave it out for a plain window)".into());
            }
            for p in list {
                if Presentation::parse(p).is_none() {
                    return Err(format!("presentation '{p}' is not window, modal, sheet, fullscreen or overlay"));
                }
            }
        }
        if let Some(p) = &self.presentation {
            if Presentation::parse(p).is_none() {
                return Err(format!("presentation '{p}' is not window, modal, sheet, fullscreen or overlay"));
            }
            let allowed = self.presentations.as_ref().map_or(p == "window", |l| l.iter().any(|x| x == p));
            if !allowed {
                return Err(format!("presentation '{p}' is not in presentations"));
            }
        }
        if let Some(m) = &self.mode {
            if LaunchMode::parse(m).is_none() {
                return Err(format!("mode '{m}' is not fill, windowed or external"));
            }
        }
        for (name, v) in [("width", self.width), ("height", self.height), ("minWidth", self.min_width), ("minHeight", self.min_height)] {
            if let Some(v) = v {
                if v == 0 || v > WINDOW_MAX_PX {
                    return Err(format!("{name} {v} is not 1 to {WINDOW_MAX_PX}"));
                }
            }
        }
        if let (Some(min), Some(w)) = (self.min_width, self.width) {
            if min > w {
                return Err(format!("minWidth {min} is larger than width {w}"));
            }
        }
        if let (Some(min), Some(h)) = (self.min_height, self.height) {
            if min > h {
                return Err(format!("minHeight {min} is larger than height {h}"));
            }
        }
        for (name, v) in [("x", self.x), ("y", self.y)] {
            if let Some(v) = v {
                if !(0..=WINDOW_MAX_PX as i64).contains(&v) {
                    return Err(format!("{name} {v} is not 0 to {WINDOW_MAX_PX}"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InitSpec {
    pub exec: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StateSpec {
    /// Per OS (`windows`, `linux`, `macos`): a folder the app already owns. Absent = `<os>/data/<id>`.
    #[serde(default)]
    pub dir: BTreeMap<String, String>,
    #[serde(default = "default_schema")]
    pub schema: u32,
}
fn default_schema() -> u32 {
    1
}

/// OS-BIN-1: one command-line tool the app ships. Linux first: `exec` is the primary file (an ELF binary or a shebang script,
/// executable), used on every platform that has no override; `files` holds the optional overrides, keyed by platform key
/// (`windows-x86_64`) or by OS alone (`windows`, `macos`). The Armory puts the file under `<home>/lib/<app id>/` and links it as
/// `<home>/bin/<name>` (on Windows `<name>.exe`, a hard link, or `<name>.cmd`, a shim) on install, update and rollback, and takes it out on remove; the OS never starts
/// it on its own. `name` follows the `id` rule and is the command people type. A platform with neither carries no such tool.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CliSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    /// OS-BIN-1: what the program is: a command people and programs run (`cli`, the default) or an MCP server that hosts and
    /// agents start (`mcp`).
    #[serde(default, skip_serializing_if = "CliKind::is_cli")]
    pub kind: CliKind,
    /// `mcp` only: how a host talks to the server. `stdio` (the default, and the only one today): the host starts the program and
    /// speaks MCP over its stdin and stdout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// `mcp` only: the arguments the server is started with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// OS-BIN-1: the kind of a `cli` entry.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum CliKind {
    #[default]
    Cli,
    Mcp,
}

impl CliKind {
    pub fn is_cli(&self) -> bool {
        *self == CliKind::Cli
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            CliKind::Cli => "cli",
            CliKind::Mcp => "mcp",
        }
    }
}

/// The MCP transports this OS starts servers with.
pub const MCP_TRANSPORTS: &[&str] = &["stdio"];

impl CliSpec {
    /// `mcp` only: the transport, `stdio` when the manifest names none.
    pub fn mcp_transport(&self) -> Option<&str> {
        (self.kind == CliKind::Mcp).then(|| self.transport.as_deref().unwrap_or("stdio"))
    }

    /// The file of this tool in the package for platform `platform` (`linux-x86_64`): `files.<platform>`, else `files.<os>`, else
    /// the primary `exec`.
    pub fn file_for(&self, platform: &str) -> Option<&str> {
        let os = platform.split('-').next().unwrap_or(platform);
        self.files.get(platform).or_else(|| self.files.get(os)).or(self.exec.as_ref()).map(String::as_str).filter(|f| !f.trim().is_empty())
    }
}

/// Why a manifest was refused. One variant per reason, so callers and tests can match on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    NotJson(String),
    UnsupportedManifest(u32),
    BadId(String),
    EmptyName,
    BadVersion(String),
    BadContractRange { min: u32, max: u32 },
    /// The OS speaks a contract outside the app's range.
    ContractNotSupported { os: u32, min: u32, max: u32 },
    BadMinOs(String),
    /// APP-COMPAT-1: a `requires` entry or `engines.battalionos` does not read; the reason says which.
    BadCompat(String),
    /// `process.<target>.exec`: an app is a library; BattalionOS never starts a program for it.
    ExecRefused(String),
    /// The library's extension does not fit the target (`.dll` windows, `.dylib` macos, `.so` linux).
    WrongLibraryKind { target: String, library: String },
    /// A path that is absolute, has `..`, a drive, or an empty segment.
    UnsafePath { field: &'static str, path: String },
    EmptyExec(&'static str),
    BadCliName(String),
    /// OS-BIN-1: a `cli` entry's MCP fields do not hold together (the text says which).
    BadCli(String),
    UnknownPermission(String),
    /// OPEN-WITH-1: a `fileTypes` entry with no label, no extension and no MIME type, or a malformed one; the reason says which.
    BadFileType(String),
    /// CAL-AGENT-1: an `actions` entry with a bad name or title; the reason says which.
    BadAction(String),
    /// WINDOW-MODEL-1: `ui.window` asks for something the OS cannot do; the reason says which field.
    BadWindow(String),
    /// OS-ENV-1: an `exports.env` entry is not the app's to export, or its value leaves the app's data folder; the reason says which.
    BadExport(String),
    /// COLL-SYNC-2: a `collections` entry with a bad slug or title; the reason says which.
    BadCollection(String),
    /// SITE-3: `peer` names no capability, or a call path that is not an absolute path of the process part.
    BadPeer(String),
    /// No process part for this platform, no UI part and no `cli` tool for this platform: nothing to run or show.
    NothingToRun,
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use ManifestError::*;
        match self {
            NotJson(e) => write!(f, "app.json is not valid: {e}"),
            UnsupportedManifest(v) => write!(f, "manifest version {v} is not supported"),
            BadId(i) => write!(f, "app id '{i}' is not allowed (a-z, 0-9, '-', 2 to 63 characters)"),
            EmptyName => write!(f, "app name is empty"),
            BadVersion(v) => write!(f, "version '{v}' is not major.minor.patch"),
            BadContractRange { min, max } => write!(f, "contract range {min}..{max} is empty or starts at 0"),
            ContractNotSupported { os, min, max } => write!(f, "app needs contract {min}..{max}, this OS speaks {os}"),
            BadMinOs(v) => write!(f, "minOs '{v}' is not major.minor.patch"),
            BadCompat(m) => write!(f, "{m}"),
            ExecRefused(t) => write!(f, "process.{t}.exec is not allowed: an app ships a library (process.{t}.library), not a program; BattalionOS runs it on its own worker"),
            WrongLibraryKind { target, library } => write!(f, "process.{target}.library '{library}' is not a library for that target (windows .dll, macos .dylib, linux .so)"),
            UnsafePath { field, path } => write!(f, "{field} path '{path}' leaves the package"),
            EmptyExec(w) => write!(f, "{w} has no library (or exec)"),
            BadCliName(n) => write!(f, "cli name '{n}' is not allowed"),
            BadCli(m) => write!(f, "cli: {m}"),
            UnknownPermission(p) => write!(f, "permission '{p}' is not known"),
            BadFileType(r) => write!(f, "fileTypes: {r}"),
            BadAction(r) => write!(f, "actions: {r}"),
            BadWindow(r) => write!(f, "ui.window: {r}"),
            BadExport(r) => write!(f, "exports.env: {r}"),
            BadCollection(r) => write!(f, "collections: {r}"),
            BadPeer(r) => write!(f, "peer: {r}"),
            NothingToRun => write!(f, "app has no UI part, and no process part or command-line tool for this platform"),
        }
    }
}
impl std::error::Error for ManifestError {}

/// Permissions v1 knows. Unknown ones are refused: a typo must not silently grant nothing.
/// FS-API-1 adds `files.read` (list, stat, read and watch under the OS root folder).
/// FS-API-2 adds `files.write` (write, mkdir, rename, copy, trash and delete under the OS root folder).
/// AND-4 adds `notifications` (an app posts notices on its own channel) and `scan.code` (the OS scans a QR code for the page).
/// BOS-ARMORY-APP-1 adds `armory.manage` (install, update and remove apps and the OS: the Armory app); it is privileged
/// ([`PRIVILEGED_PERMISSIONS`]).
/// PHONE-1 adds `phone.call` (the page asks the OS to place a phone call; the OS always shows its own confirm first).
/// SVC-APP-2 adds `keystore` (the app's own keys and values in the OS keystore, `keystore.*`) and `ssh` (the OS's SSH transport
/// with the app's own key, `ssh.*`), both for the app's process part (`crate::abi::Context::os_url`).
/// OS-GAP-NET-1: `keystore` is served to the app's page too; `net.user-origins` (`net.*`: the OS makes HTTP(S) requests for the
/// app, to origins the person approved at run time) and `schedule` (`schedule.*`: the OS wakes the app every N minutes), for the
/// page and the process part.
/// SITE-3 adds `peers` (`peer.*`: the app's process part sends its served capability's calls to its person's paired computers).
/// ARMORY-PC-1 adds `armory.pc` (the Armory app's "Your PC": `os_armory_pc_*` and the shell's Armory routes); privileged.
pub const PERMISSIONS: &[&str] = &[PERM_PROCESS_SPAWN, PERM_NETWORK, PERM_FILES_USER, PERM_WINDOW, PERM_LOGIN_WINDOW, PERM_NOTIFICATIONS, PERM_SCAN_CODE, PERM_FILES_READ, PERM_FILES_WRITE, PERM_ARMORY_MANAGE, PERM_PHONE_CALL, PERM_KEYSTORE, PERM_SSH, PERM_NET_USER_ORIGINS, PERM_SCHEDULE, PERM_ARMORY_PC, PERM_TERMINAL, PERM_PEERS];

/// SVC-APP-1: permissions an older OS knew and this one no longer serves. A manifest that still names one loads (so an app
/// installed before keeps starting, updating and removing), and the permission grants nothing. A new app should not ask
/// for one; nothing checks for it any more. `services.manage` was the Services app's while the OS carried its engine (CM-A7);
/// the Services app now ships its engine as its own process part.
pub const RETIRED_PERMISSIONS: &[&str] = &["services.manage"];

/// BOS-ARMORY-APP-1: permissions only an app signed by the OS publisher (the BattalionOS updater key) may hold. The manifest
/// accepts them like any other; the Armory refuses to install an app that asks for one with any other signature.
pub const PRIVILEGED_PERMISSIONS: &[&str] = &[PERM_ARMORY_MANAGE, PERM_ARMORY_PC];

// REF-PERM-2: each permission's name, once; the hosts name these constants instead of writing the text.
pub const PERM_PROCESS_SPAWN: &str = "process.spawn";
pub const PERM_NETWORK: &str = "network";
pub const PERM_FILES_USER: &str = "files.user";
pub const PERM_WINDOW: &str = "window";
pub const PERM_LOGIN_WINDOW: &str = "login.window";
pub const PERM_NOTIFICATIONS: &str = "notifications";
pub const PERM_SCAN_CODE: &str = "scan.code";
pub const PERM_FILES_READ: &str = "files.read";
pub const PERM_FILES_WRITE: &str = "files.write";
pub const PERM_ARMORY_MANAGE: &str = "armory.manage";
pub const PERM_PHONE_CALL: &str = "phone.call";
pub const PERM_KEYSTORE: &str = "keystore";
pub const PERM_SSH: &str = "ssh";
pub const PERM_NET_USER_ORIGINS: &str = "net.user-origins";
pub const PERM_SCHEDULE: &str = "schedule";
/// ARMORY-PC-1: the Armory app serves "Your PC" itself (pairing, the PC's apps, PC notices): its `os_armory_pc_*` calls, and
/// the shell hands it the pairing links, package files and PC notices. Privileged, like `armory.manage`.
pub const PERM_ARMORY_PC: &str = "armory.pc";
/// BOS-TERM-1: open a BattalionOS terminal window running a command-line program (`terminal.*`, bos.terminal).
pub const PERM_TERMINAL: &str = "terminal";
/// SITE-3: the app's process part reaches the computers its person paired (`peer.*`), for the capability its manifest serves.
pub const PERM_PEERS: &str = "peers";

/// A permission a manifest may name: one of [`PERMISSIONS`], or a retired one ([`RETIRED_PERMISSIONS`], which grants nothing).
/// SVC-APP-1: CM-A9's `services.connect:<name>` / `services.credentials:<name>` (a proxy to a Services app's services that no
/// OS ever served) are gone with the Services engine; no app asked for them.
pub fn known_permission(p: &str) -> bool {
    PERMISSIONS.contains(&p) || RETIRED_PERMISSIONS.contains(&p)
}

pub fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    (2..=63).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// A relative path that stays inside the package.
pub fn safe_rel_path(p: &str) -> bool {
    if p.is_empty() || p.starts_with('/') || p.starts_with('\\') || p.contains(':') || p.contains('\0') {
        return false;
    }
    !p.split(['/', '\\']).any(|seg| seg == ".." || seg.is_empty())
}

impl Manifest {
    /// Parse and validate. `platform` is the host's key, e.g. `windows-x86_64`; `os_contract` is
    /// the contract the OS speaks ([`crate::CONTRACT`]).
    pub fn parse(json: &str, platform: &str, os_contract: u32) -> Result<Manifest, ManifestError> {
        let m: Manifest = serde_json::from_str(json).map_err(|e| ManifestError::NotJson(e.to_string()))?;
        m.validate(platform, os_contract)?;
        Ok(m)
    }

    /// SVC-APP-2: what this OS grants the app: every one of `permissions`, then each of `optionalPermissions` this OS knows
    /// (an unknown one is ignored, as an older OS ignores the whole field). The hosts check calls against this list.
    /// APP-COMPAT-1: this manifest judged against an OS of version `os` publishing `apis`.
    pub fn compat(&self, os: &Version, apis: &[crate::compat::OsApi]) -> crate::compat::Compat {
        crate::compat::check(&self.requires, &self.engines, os, apis)
    }

    pub fn granted_permissions(&self) -> Vec<String> {
        let mut out = self.permissions.clone();
        for p in &self.optional_permissions {
            if PERMISSIONS.contains(&p.as_str()) && !out.contains(p) {
                out.push(p.clone());
            }
        }
        out
    }

    pub fn validate(&self, platform: &str, os_contract: u32) -> Result<(), ManifestError> {
        use ManifestError::*;
        if self.manifest != MANIFEST_VERSION {
            return Err(UnsupportedManifest(self.manifest));
        }
        if !valid_id(&self.id) {
            return Err(BadId(self.id.clone()));
        }
        if self.name.trim().is_empty() {
            return Err(EmptyName);
        }
        if Version::parse(&self.version).is_none() {
            return Err(BadVersion(self.version.clone()));
        }
        let c = &self.contract;
        if c.min == 0 || c.min > c.max {
            return Err(BadContractRange { min: c.min, max: c.max });
        }
        if os_contract < c.min || os_contract > c.max {
            return Err(ContractNotSupported { os: os_contract, min: c.min, max: c.max });
        }
        if let Some(v) = &self.min_os {
            if Version::parse(v).is_none() {
                return Err(BadMinOs(v.clone()));
            }
        }
        crate::compat::validate(&self.requires, &self.engines).map_err(BadCompat)?;
        let check = |field: &'static str, p: &str| {
            if safe_rel_path(p) {
                Ok(())
            } else {
                Err(UnsafePath { field, path: p.to_string() })
            }
        };
        if let Some(i) = &self.icon {
            check("icon", i)?;
        }
        for (target, spec) in &self.process {
            if spec.exec.is_some() {
                return Err(ExecRefused(target.clone()));
            }
            if spec.library.trim().is_empty() {
                return Err(EmptyExec("process"));
            }
            check("process.library", &spec.library)?;
            if let Some(bad) = spec.env_scrub.iter().find(|p| p.is_empty() || !p.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')) {
                return Err(UnsafePath { field: "process.envScrub", path: bad.clone() });
            }
            let ext = if target.starts_with("windows") {
                Some(".dll")
            } else if target.starts_with("macos") {
                Some(".dylib")
            } else if target.starts_with("linux") {
                Some(".so")
            } else {
                None
            };
            if let Some(ext) = ext {
                if !spec.library.to_ascii_lowercase().ends_with(ext) {
                    return Err(WrongLibraryKind { target: target.clone(), library: spec.library.clone() });
                }
            }
        }
        if let Some(ui) = &self.ui {
            check("ui.entry", &ui.entry)?;
            if let Some(w) = &ui.window {
                w.check().map_err(BadWindow)?;
            }
        }
        if let Some(init) = &self.init {
            if init.exec.trim().is_empty() {
                return Err(EmptyExec("init"));
            }
            check("init.exec", &init.exec)?;
        }
        let mut cli_names = std::collections::BTreeSet::new();
        for cli in &self.cli {
            if !valid_id(&cli.name) || !cli_names.insert(cli.name.as_str()) {
                return Err(BadCliName(cli.name.clone()));
            }
            if cli.exec.is_none() && cli.files.is_empty() {
                return Err(EmptyExec("cli"));
            }
            if let Some(e) = &cli.exec {
                check("cli.exec", e)?;
            }
            for (target, f) in &cli.files {
                if target.trim().is_empty() {
                    return Err(UnsafePath { field: "cli.files", path: target.clone() });
                }
                check("cli.files", f)?;
            }
            match cli.kind {
                CliKind::Cli if cli.transport.is_some() || !cli.args.is_empty() => {
                    return Err(BadCli(format!("'{}' is a cli tool; transport and args belong to an mcp entry", cli.name)));
                }
                CliKind::Mcp => {
                    let t = cli.mcp_transport().unwrap_or("stdio");
                    if !MCP_TRANSPORTS.contains(&t) {
                        return Err(BadCli(format!("'{}': transport '{t}' is not one this OS starts (it starts {})", cli.name, MCP_TRANSPORTS.join(", "))));
                    }
                    if cli.args.iter().any(|a| a.contains('\0')) {
                        return Err(BadCli(format!("'{}': an argument holds a NUL character", cli.name)));
                    }
                }
                _ => {}
            }
        }
        for p in &self.permissions {
            if !known_permission(p) {
                return Err(UnknownPermission(p.clone()));
            }
        }
        // SVC-APP-2: an optional permission may be one this OS does not know; it must still look like a permission name.
        for p in &self.optional_permissions {
            if p.is_empty() || p.len() > 64 || !p.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'_' | b':')) {
                return Err(UnknownPermission(p.clone()));
            }
        }
        for t in &self.file_types {
            if t.label.trim().is_empty() || t.label.chars().count() > 80 || t.label.chars().any(char::is_control) {
                return Err(BadFileType(format!("label '{}' must be 1 to 80 characters, no control characters", t.label)));
            }
            if t.extensions.is_empty() && t.mime.is_empty() {
                return Err(BadFileType(format!("'{}' names no extension and no MIME type", t.label)));
            }
            if let Some(e) = t.extensions.iter().find(|e| !valid_extension(e)) {
                return Err(BadFileType(format!("extension '{e}' is not allowed (lower case a-z, 0-9, '-', '_', '+', no dot, 1 to 16)")));
            }
            if let Some(m) = t.mime.iter().find(|m| !valid_mime(m)) {
                return Err(BadFileType(format!("MIME type '{m}' is not type/subtype (lower case)")));
            }
        }
        for (name, a) in &self.actions {
            if !valid_action_name(name) {
                return Err(BadAction(format!("'{name}' is not an action name (a-z first, then a-z, 0-9, '.', '-', '_'; at most 64)")));
            }
            if a.title.trim().is_empty() || a.title.chars().count() > 80 || a.title.chars().any(char::is_control) {
                return Err(BadAction(format!("the title of '{name}' must be 1 to 80 characters, no control characters")));
            }
            if let Some(p) = &a.preview {
                if !a.write {
                    return Err(BadAction(format!("'{name}' has a preview but is not a write action (only a write is asked about)")));
                }
                match self.actions.get(p) {
                    Some(r) if !r.write => {}
                    Some(_) => return Err(BadAction(format!("the preview of '{name}' ('{p}') must be a read action, not a write"))),
                    None => return Err(BadAction(format!("the preview of '{name}' names '{p}', which the app does not declare"))),
                }
            }
        }
        for (name, value) in &self.exports.env {
            if let Some(why) = export_env_problem(&self.id, name, value) {
                return Err(BadExport(why));
            }
        }
        for (slug, c) in &self.collections {
            if !valid_collection_slug(slug) {
                return Err(BadCollection(format!("'{slug}' is not a collection name (a-z, 0-9, '-', at most 64)")));
            }
            if c.title.trim().is_empty() || c.title.chars().count() > 80 || c.title.chars().any(char::is_control) {
                return Err(BadCollection(format!("the title of '{slug}' must be 1 to 80 characters, no control characters")));
            }
            if let Some(d) = &c.definition {
                check("collections.definition", d)?;
            }
        }
        if let Some(p) = &self.peer {
            let id_ok = !p.capability.is_empty() && p.capability.len() <= 64 && p.capability.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
            if !id_ok {
                return Err(BadPeer(format!("'{}' is not a capability id (a-z, 0-9, '-')", p.capability)));
            }
            if !p.call.starts_with('/') || p.call.starts_with("//") || p.call.contains("..") || p.call.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(BadPeer(format!("call '{}' must be a path of the process part, starting with '/'", p.call)));
            }
        }
        if let Some(p) = &self.action_call {
            if !p.starts_with('/') || p.starts_with("//") || p.contains("..") || p.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(BadAction(format!("actionCall '{p}' must be a path of the process part, starting with '/'")));
            }
            if self.process.is_empty() {
                return Err(BadAction("actionCall names a path of the process part, and the app has none".into()));
            }
            if self.actions.is_empty() {
                return Err(BadAction("actionCall is set but the app declares no `actions`".into()));
            }
        } else if !self.actions.is_empty() && self.ui.is_none() {
            return Err(BadAction("an app with actions needs a page (`ui`) or an engine that answers them (`actionCall`)".into()));
        }
        // OS-CLI-ONLY-1: a tool for this platform is something to run (a tool-only package).
        if !self.process.contains_key(platform) && self.ui.is_none() && !self.cli.iter().any(|c| c.file_for(platform).is_some()) {
            return Err(NothingToRun);
        }
        Ok(())
    }

    /// OS-CLI-ONLY-1: a package with only tools on `platform`: no window and no process, so the shell offers nothing to open.
    pub fn tool_only(&self, platform: &str) -> bool {
        self.ui.is_none() && !self.process.contains_key(platform)
    }

    /// BOS-CATALOG-TOOLS-1: the tools `platform` gets, as a feed names them.
    pub fn feed_tools(&self, platform: &str) -> Vec<crate::catalog::FeedTool> {
        self.cli.iter().filter(|c| c.file_for(platform).is_some()).map(|c| crate::catalog::FeedTool { name: c.name.clone(), kind: c.kind.as_str().into() }).collect()
    }

    /// The process part for a platform, if the app has one.
    pub fn process_for(&self, platform: &str) -> Option<&ProcessSpec> {
        self.process.get(platform)
    }
}

#[cfg(test)]
mod coll_sync_2_tests {
    use super::*;

    fn parse(collections: &str) -> Result<Manifest, ManifestError> {
        let json = format!(r#"{{"manifest":1,"id":"aa","name":"A","version":"1.0.0","contract":{{"min":1,"max":1}},"ui":{{"entry":"i.html"}},"collections":{collections}}}"#);
        Manifest::parse(&json, "windows-x86_64", 1)
    }

    #[test]
    fn collections_are_validated() {
        let m = parse(r#"{"my-things-2":{"title":"Things","access":"readwrite","sync":true,"definition":"d/c.json"},"b":{"title":"B","access":"read"}}"#).unwrap();
        assert_eq!(m.collections["my-things-2"].access, CollectionAccess::ReadWrite);
        assert!(!m.collections["b"].sync && m.collections["b"].definition.is_none());
        let long = "a".repeat(65);
        for slug in ["", "Events", "a_b", "a.b", "a/b", "..", long.as_str()] {
            let e = parse(&format!(r#"{{"{slug}":{{"title":"T","access":"read"}}}}"#)).unwrap_err();
            assert!(matches!(e, ManifestError::BadCollection(_)), "{slug}: {e}");
        }
        for bad in [r#"{"access":"read"}"#, r#"{"title":" ","access":"read"}"#] {
            assert!(matches!(parse(&format!(r#"{{"a":{bad}}}"#)), Err(ManifestError::BadCollection(_))), "{bad}");
        }
        for bad in [r#"{"title":"T"}"#, r#"{"title":"T","access":"write"}"#, r#"{"title":"T","access":"read","extra":1}"#] {
            assert!(matches!(parse(&format!(r#"{{"a":{bad}}}"#)), Err(ManifestError::NotJson(_))), "{bad}");
        }
        let out = parse(r#"{"a":{"title":"T","access":"read","definition":"../x.json"}}"#).unwrap_err();
        assert!(matches!(out, ManifestError::UnsafePath { .. }), "{out}");
    }
}

#[cfg(test)]
mod site3_tests {
    use super::*;

    fn parse(peer: &str) -> Result<Manifest, ManifestError> {
        let json = format!(r#"{{"manifest":1,"id":"aa","name":"A","version":"1.0.0","contract":{{"min":1,"max":1}},"ui":{{"entry":"i.html"}},"permissions":["peers"],"peer":{peer}}}"#);
        Manifest::parse(&json, "windows-x86_64", 1)
    }

    #[test]
    fn peer_is_validated() {
        let m = parse(r#"{"capability":"services","call":"/peer/v1/call"}"#).unwrap();
        assert_eq!(m.peer, Some(PeerSpec { capability: "services".into(), call: "/peer/v1/call".into() }));
        for bad in [r#"{"capability":"","call":"/x"}"#, r#"{"capability":"Services","call":"/x"}"#, r#"{"capability":"s","call":"x"}"#, r#"{"capability":"s","call":"//h/x"}"#, r#"{"capability":"s","call":"/a/../b"}"#] {
            assert!(matches!(parse(bad), Err(ManifestError::BadPeer(_))), "{bad}");
        }
        assert!(matches!(parse(r#"{"capability":"s","call":"/x","more":1}"#), Err(ManifestError::NotJson(_))));
    }
}
