// SPDX-License-Identifier: MPL-2.0
//! WEB-1: the shell's commands, transport-neutral. [`ShellApi::call`] runs one `os_*` command for a caller described by a
//! [`ShellCtx`] (who is signed in, which window or connection speaks, over which transport) and answers JSON, the same on every
//! client: the desktop's Tauri commands are one-line adapters over it, and a server's gateway (WEB-2) calls the same table over a
//! WebSocket. The rights checks ([`access::authorize_os`], USER-ROLES-0 3.2) run inside the bodies, so both adapters get them.
//!
//! What lives here is only what needs no native window: a command that opens a native dialog, the tray, the OS updater or
//! WebView2 stays in `battalion-desktop`, on that crate's explicit desktop-only list (a guard test there fails when a Tauri command
//! is in neither place). UNIFY-1: the window manager is here (the window state and rules, [`windows`], [`win_calls`], the table's
//! [`win_cmds`] bodies); only opening and moving the OS window itself is the host's ([`ShellHooks::win_native`]). Design: `docs/web-version.md` sections 1.2, 1.3 and 8 (WEB-1).

pub mod access;
mod apps;
pub mod armory_calls;
pub mod badge;
pub mod boot;
mod cmds;
mod engine_actions;
pub mod events;
pub mod frame_calls;
mod frame_fs;
pub mod manifest;
pub mod platform;
pub mod win_calls;
mod win_cmds;
pub mod windows;

pub use win_cmds::{WinCaller, DEFAULT_SURFACE};
pub use platform::HostKind;

pub use apps::{bundled_dir, change_of, os_notice, phone_notice, set_bundled_dir, Change, NetOriginRequest};

pub use cmds::{catalog, catalog_json, developer_installs, local_repo_add, local_repo_remove, local_repo_rename, local_repos, pc_pair, pc_pair_check, pc_sources, pc_unpair, repo_json};

use crate::caps::{Dispatch, Events};
use crate::{Paths, Principal, Supervisor, Transport};
use serde_json::Value;
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// Who calls: the signed-in person, the window (or connection) label the access rules read, and the transport they came over.
/// The desktop builds it from the calling webview's label (from the runtime, never from the arguments) and the session principal.
#[derive(Clone, Debug)]
pub struct ShellCtx {
    pub principal: Principal,
    /// `main`, `login`, `app-<id>`, `win-<app>-<n>`, `term-<n>`: see [`access`].
    pub label: String,
    pub transport: Transport,
}

/// A refused or failed command: a stable `code` for a client to branch on and the `message` a person reads. The desktop adapter
/// answers `message` alone, exactly the text the command answered before WEB-1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellError {
    pub code: String,
    pub message: String,
}

impl ShellError {
    pub fn new(code: &str, message: impl Into<String>) -> ShellError {
        ShellError { code: code.to_string(), message: message.into() }
    }
}

impl std::fmt::Display for ShellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// A body's error text. The code is the trailing `[code]` the OS's messages already carry (`"... [not_found]"`), else `failed`.
impl From<String> for ShellError {
    fn from(message: String) -> ShellError {
        let code = message
            .strip_suffix(']')
            .and_then(|m| m.rsplit_once('['))
            .map(|(_, c)| c)
            .filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
            .unwrap_or("failed")
            .to_string();
        ShellError { code, message }
    }
}

impl From<&str> for ShellError {
    fn from(message: &str) -> ShellError {
        ShellError::from(message.to_string())
    }
}

/// An access refusal: `locked` while the session is locked, else `denied`.
impl From<access::Denied> for ShellError {
    fn from(d: access::Denied) -> ShellError {
        let code = if matches!(d, access::Denied::Locked(_)) { "locked" } else { "denied" };
        ShellError { code: code.to_string(), message: d.to_string() }
    }
}

/// Why the app sources should be read again now (the desktop's sources watcher; a host without one ignores it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourcesChanged {
    /// A local repo was added, renamed or removed.
    Local,
    /// A switch that changes what the sources list (developer installs).
    Resume,
}

/// What a body asks of the host around it that is not OS state: the desktop wires its sources watcher, its native windows, its
/// tray and Start menu, and its OS updater here. Every method has a default that does nothing (or refuses), so a host that has no
/// such part (a test, a server before it grows one) implements none. WEB-1B: what a body tells the shell's CLIENTS is an event
/// ([`ShellApi::emit`]), never a hook; a hook is only the host's own surfaces.
pub trait ShellHooks: Send + Sync {
    fn sources_changed(&self, _why: SourcesChanged) {}
    /// UNIFY-2: what kind of host this is; `os_platform` answers its platform and features from it. Default: a server (a host with
    /// none of the native parts serves browsers).
    fn host_kind(&self) -> platform::HostKind {
        platform::HostKind::Server
    }
    /// A prompt needs the person: the shell comes to the front (the desktop builds its main window again when it runs in the
    /// background).
    fn bring_to_front(&self) {}
    /// LOCK-PERSON-1: person `uid` is gone from this host (a guest who signed out, a removed user): every window of theirs closes.
    fn person_gone(&self, _uid: &str) {}
    /// Person `uid`'s app `id`'s badge changed (the event is already sent): the host's own surfaces of the app show it (a native window's title
    /// and taskbar button). `None` removes it.
    fn paint_badge(&self, _uid: &str, _id: &str, _badge: Option<&str>) {}
    /// Person `uid` started app `id`: the windows of its own it had open come back (`bos.windows.restoreOnStart`).
    fn app_started(&self, _uid: &str, _id: &str) {}
    /// App `id` stopped: its windows close.
    fn app_stopped(&self, _id: &str) {}
    /// App `id`'s files are about to change under it (a remove, a repair): its own window and its page servers go first. An
    /// error stops the change.
    fn close_app_surfaces(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    /// App `id` was removed: its saved window state goes and the host's lists of apps follow.
    fn app_removed(&self, _id: &str) {}
    /// An app was installed, updated, rolled back or removed: the host's own lists of apps follow (Start menu, tray).
    fn apps_changed(&self) {}
    /// App `u.id` was updated (the event is already sent): a window of its own is closed and opened again on the new version.
    fn app_updated(&self, _u: &crate::armory::Updated) {}
    /// The keystore's state changed (the event is already sent): the host's own indicators follow (the tray's Lock item).
    fn keystore_changed(&self) {}
    /// UNIFY-7: an OS update call, the shell's `os_update_*` (state, check, set_channel, install, abort) or an Armory page's
    /// `os_armory_os_*`: a host with its own OS updater answers it from the one state machine (`crate::osupdate`). Default (a
    /// host without one, a server: its image is its update): the state and a check answer [`crate::osupdate::managed_state`],
    /// the rest a coded `not_available`; an Armory page's call is refused as before.
    fn os_update_call(&self, cmd: &str, _args: &Value) -> Result<Value, String> {
        match cmd {
            crate::osupdate::STATE | crate::osupdate::CHECK => Ok(crate::osupdate::managed_state()),
            c if crate::osupdate::COMMANDS.contains(&c) => Err(crate::osupdate::managed_refusal(c)),
            _ => Err(format!("'{cmd}': this host has no OS updater of its own [not_available]")),
        }
    }

    /// PEER-UPDATE-1: this host's own OS package: the version that runs, the feed and key it reads, and how an update a paired
    /// computer sends is applied here. `None` (the default): nothing known, so no OS update is offered to or taken from a computer.
    fn os_packages(&self) -> Option<crate::peerupdate::OsPackages> {
        None
    }

    /// UNIFY-WEB-1: "Browser access", the host serving the browser version of itself (`os_browser_access_get` / `_set`, `op`
    /// `get` or `set`). A host that can (the desktop: the bos-server gateway in its own process) answers its state; the default
    /// (a server, which IS the browser version; a phone) answers `not_available`.
    fn browser_access(&self, _api: &ShellApi, op: &str, _args: &Value) -> Result<Value, ShellError> {
        Err(ShellError::new("not_available", format!("browser access ({op}): this host serves no browser version of itself")))
    }

    /// SERVER-KIT-1: "Add a server", setting one up over SSH (`os_server_setup`). A host that can (the desktop) does it; the default
    /// (a server, a phone) answers `not_available`.
    fn server_setup(&self, _api: &ShellApi, _ctx: &ShellCtx, _args: &mut Value) -> Result<Value, ShellError> {
        Err(ShellError::new("not_available", "a server is added from a desktop"))
    }

    // ---- UNIFY-1: the window manager's native side. The window state and rules are the shell's; these are the host's screen. ----

    /// This host has a screen of its own, one person's at a time (the desktop). Each person has a desk for it, beside the one of their
    /// browsers; LOCK-PERSON-1: a window of someone who is not at it now is treated as while the session is locked. Default: none.
    fn win_shared_screen(&self) -> bool {
        false
    }
    /// Which windows this host draws. Default: floats in the shell's page and no OS windows (a browser shell).
    fn win_device(&self) -> win_calls::Device {
        win_calls::Device::IN_PAGE
    }
    /// The area a window lives in (it clamps a restore and gives a snap its halves). `asked`: the view the shell sent with the
    /// call, if any. Default: that view, else [`DEFAULT_SURFACE`].
    fn win_surface(&self, asked: Option<battalion_app_api::geometry::Surface>) -> battalion_app_api::geometry::Surface {
        asked.unwrap_or(DEFAULT_SURFACE)
    }
    /// Before app `app` opens a window on a host with OS windows: place a native one (its monitor's work area becomes `surface`,
    /// a default box goes into `args.bounds`). Answers the monitor's name, kept with the window's geometry.
    fn win_place(&self, _app: &str, _args: &mut Value, _saved: Option<&windows::Saved>, _surface: &mut battalion_app_api::geometry::Surface) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// After window call `cmd` of app `app` changed the table (`result` its answer, `before` the window as it was): the host's own
    /// window follows (opens, closes, changes state, shows a badge). An error is the call's.
    #[allow(clippy::too_many_arguments)]
    fn win_native(&self, _wm: &windows::Windows, _app: &str, _cmd: &str, _args: &Value, _result: &Value, _before: Option<&windows::Window>, _monitor: Option<String>) -> Result<(), String> {
        Ok(())
    }
    /// Window `w` of person `uid` left the table because its app stopped: the host closes its own window of it (a float is the shell's).
    fn win_closed(&self, _uid: &str, _w: &windows::Window) {}
    /// An `os_win_list` answer: the host adds what it knows of its own windows (WM-7 `memoryMb`).
    fn win_list_extra(&self, _uid: &str, _list: &mut Value) {}

    // ---- UNIFY-4: the native step of a command whose decision is the shell's (`docs/unify.md` 2.1 #9-12, #16-20). ----

    /// The host's own picker, over window `label` (the caller's): the chosen path, `None` when the person cancelled. Default: a
    /// host with no dialog of its own (a server) refuses `client_picks`: the client picks (the browser's in-app picker, WEB-6). A
    /// host that has a dialog but not this kind (a phone has no general folder pick) answers `not_available`.
    fn pick(&self, _label: &str, _what: &Pick) -> Result<Option<String>, ShellError> {
        Err(ShellError::new(CLIENT_PICKS, "this host has no file dialog of its own: the client picks [client_picks]"))
    }
    /// Open `url` (already checked: http, https or mailto) with the host's default handler. `Ok(true)`: opened. `Ok(false)`: the
    /// host has none (a server): the command answers `{client_opens: url}` and the client opens it. Default: the client opens it.
    fn open_external(&self, _url: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// Show the host's own sign-in screen. `cover`: the session is locked, so it covers the shell until a sign-in. Default: a host
    /// with no screen of its own refuses (a browser session locks through its gateway, WEB-3).
    fn show_login(&self, _cover: bool) -> Result<(), String> {
        Err("this host has no sign-in screen of its own [not_available]".into())
    }
    /// A sign-in from the host's sign-in screen finished (the session is already switched and unlocked): the screen closes and the
    /// shell shows.
    fn login_done(&self) {}
}

/// UNIFY-4: the error code of a picker the client runs itself ([`ShellHooks::pick`]'s default).
pub const CLIENT_PICKS: &str = "client_picks";

/// UNIFY-4: what a picker asks the host for ([`ShellHooks::pick`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// One file. `filter`: the name and the extensions offered (the Armory's package file), or any file.
    File { title: String, filter: Option<(String, Vec<String>)> },
    /// One folder.
    Folder { title: String },
}

/// The hooks of a host with none of those parts.
pub struct NoHooks;
impl ShellHooks for NoHooks {}

/// The OS state the shell commands act on, built once per home by the host that starts the core (the desktop's `Host::new`).
pub struct ShellCore {
    pub paths: Paths,
    /// The signed-in user's supervisor; with login off that is the owner's, as before UR-4.
    pub sup: Supervisor,
    /// UR-4: the supervisors of every user (apps keyed `(user, app)`); `sups.owner()` is `sup`.
    pub sups: crate::supervisor::Supervisors,
    /// UR-4: the session principal (who is signed in) and the users whose apps run in the background after a switch. Login off
    /// (the default): `login.defaultUser` (the owner) signed in by `auto` at start.
    pub session: Mutex<crate::Session>,
    /// UR-7: the BattalionOS session lock (login on: locked at start until the login window signs someone in, and after a lock).
    /// Mirrored into `access::set_shell_locked`, which refuses the shell's commands while it is set.
    pub login: Mutex<crate::auth::SessionLock>,
    /// UR-7: the sign-in providers (`auto`, `password`).
    pub auth: crate::auth::Providers,
    pub armory: Arc<crate::armory::Armory>,
    /// PCREPO-1/2: "My apps" shared with paired phones (off by default; the desktop starts it, never Android).
    pub pc_repo: Arc<crate::armory::pcrepo::PcRepo>,
    /// PAIR-1: the computers this OS is paired with (`<home>/peers/peers.json`), opened from the home in [`ShellCore::new`].
    pub peers: Arc<crate::peers::Peers>,
    /// PAIR-2: the links to those computers (who is online, the open sockets, the dialers' secrets held in memory).
    pub peer_links: Arc<crate::peerlink::Links>,
    /// PEER-UPDATE-1: the updates of paired computers started here, and the one a paired computer runs on this one.
    pub peer_updates: crate::peerupdate::Table,
    /// SVC-APP-2: the OS keystore at `<root>/vault/` (locked at start). The person creates and unlocks it in the shell's own sheet
    /// (`os_keystore_*`); each app reaches only its own records, through the capabilities (`keystore.*`).
    pub vault: crate::keyvault::KeyVault,
    /// PHONE-PICKER-BUG-1 add-on (Android page capabilities): the one capability dispatch the frame calls (`os_frame_cap`) and the OS's
    /// events use: the server's on the desktop, a page-only one on a phone (no process parts there, so no server and no `ssh.*`).
    /// `None` when the desktop's server could not start. Read it through [`ShellCore::cap_dispatch`].
    cap_dispatch: Option<Arc<Dispatch>>,
    /// OS-GAP-NET-1: the origins the person allowed each app (`net.*`); Settings lists and revokes them.
    pub net_grants: Arc<crate::net::Grants>,
    /// MOD-OPENWITH-1: the `openwith.` slot, the fallback when the capability server did not start.
    pub openwith: Arc<crate::modules::Slot>,
    /// MOD-CATALOG-2: the `catalog.` slot (module feeds), synced at start and on the auto-update timer.
    pub catalog: Arc<crate::modules::Slot>,
    /// The app a start from outside asked for (`--open <id>`), until the shell takes it (BOS-19).
    pub open_request: Mutex<Option<String>>,
    /// OS-NOTIFY-2: the OS's own notices (the "recovered" ones), until the shell takes them (`os_take_os_notices`). Held here
    /// because they exist before the shell does.
    pub own_notices: Mutex<Vec<String>>,
    /// BOS-DEFAULT-INF: the apps the first run just installed, until the shell takes them (`os_take_first_run_notice`) to
    /// name them once. Held here because the run may finish before the shell listens to `os://first-run`.
    pub first_run_notice: Mutex<Vec<String>>,
    /// The badge each app has set on itself (`os_badge`, `os_frame_badge`).
    pub badges: badge::Badges,
    /// The first-run plan carried in the build, for a host with no `first-run.json` beside its executable (Android). Unset = read
    /// the file beside the executable (the Windows installer lays it down when its checkbox is checked).
    pub first_run_plan: OnceLock<&'static str>,
    /// WEB-1B: the frames' file watches and jobs, and the files "open with" handed out (were desktop statics).
    pub(crate) frame: frame_fs::FrameState,
    /// OS-GAP-NET-1: the origin prompts waiting for their person: (request id, uid, where the answer goes) (was a desktop static).
    pub(crate) net_prompts: Mutex<Vec<(String, String, std::sync::mpsc::Sender<bool>)>>,
    pub(crate) net_prompt_seq: std::sync::atomic::AtomicU64,
    /// OS-ASK-QUEUE-5: the OS queue of requests to the person (set by boot with its notifier; made on first use otherwise).
    pub(crate) asks: OnceLock<Arc<crate::asks::Asks>>,
    /// UNIFY-1 (OS-WINDOW-1): the window desks of this home (the window table and its persistence, per person).
    pub windows: windows::WindowManager,
}

/// The parts of a [`ShellCore`] its host starts (the order and the desktop-only parts around them stay the host's).
pub struct CoreParts {
    pub paths: Paths,
    pub sup: Supervisor,
    pub sups: crate::supervisor::Supervisors,
    pub session: crate::Session,
    pub login: crate::auth::SessionLock,
    pub auth: crate::auth::Providers,
    pub armory: Arc<crate::armory::Armory>,
    pub pc_repo: Arc<crate::armory::pcrepo::PcRepo>,
    pub vault: crate::keyvault::KeyVault,
    pub cap_dispatch: Option<Arc<Dispatch>>,
    pub net_grants: Arc<crate::net::Grants>,
    pub openwith: Arc<crate::modules::Slot>,
    pub catalog: Arc<crate::modules::Slot>,
}

impl ShellCore {
    pub fn new(p: CoreParts) -> ShellCore {
        ShellCore {
            windows: windows::WindowManager::new(p.paths.clone()),
            peer_links: Arc::new(crate::peerlink::Links::new(crate::peers::Settings::load(&p.paths))),
            peers: Arc::new(crate::peers::Peers::open(&p.paths)),
            peer_updates: Default::default(),
            paths: p.paths,
            sup: p.sup,
            sups: p.sups,
            session: Mutex::new(p.session),
            login: Mutex::new(p.login),
            auth: p.auth,
            armory: p.armory,
            pc_repo: p.pc_repo,
            vault: p.vault,
            cap_dispatch: p.cap_dispatch,
            net_grants: p.net_grants,
            openwith: p.openwith,
            catalog: p.catalog,
            open_request: Mutex::new(None),
            own_notices: Mutex::new(Vec::new()),
            first_run_notice: Mutex::new(Vec::new()),
            badges: Default::default(),
            first_run_plan: OnceLock::new(),
            frame: Default::default(),
            net_prompts: Mutex::new(Vec::new()),
            net_prompt_seq: Default::default(),
            asks: OnceLock::new(),
        }
    }

    /// The signed-in principal (a copy).
    pub fn principal(&self) -> Principal {
        self.session.lock().unwrap_or_else(|p| p.into_inner()).current().clone()
    }

    /// UR-FIX-2: the home scoped to the signed-in user: their user rows (data, webview, windows, vault, ssh, Files root), the
    /// system rows unchanged. Login off (the owner signed in): exactly `paths`, as before.
    pub fn user_paths(&self) -> Paths {
        self.principal().scoped(&self.paths)
    }

    /// UR-FIX-2: the signed-in user's vault (`users/<uid>/vault/`, opened lazily and kept; the owner's is `vault` itself). The
    /// shell's keystore sheet and status always mean this one.
    pub fn my_vault(&self) -> crate::keyvault::KeyVault {
        self.vault.for_user(&self.principal().uid)
    }

    /// MOD-CATALOG-2: sync the module feeds in the background (the auto-update timer's pass; `by` is for the log). Returns at once.
    pub fn sync_modules(&self, by: &str) {
        crate::armory::catalogmod::sync_in_background(self.catalog.clone(), by);
    }

    /// MOD-HEADLESS-1: [`ShellCore::sync_modules`] that waits for the round and returns its answer (`{feeds:[..]}`; `None` when the
    /// catalog refused). For a command that reports the result, and for a timer that must not overlap its own rounds.
    pub fn sync_modules_now(&self, by: &str) -> Option<Value> {
        crate::armory::catalogmod::sync_in_background(self.catalog.clone(), by).join().ok().flatten()
    }

    /// MOD-HEADLESS-1: one `modules.*` call as the OS (the permission `os.modules`), over the OS bus; the slot's own caps when the
    /// bus did not start are not reachable, so that case answers `unavailable`. A refusal comes back as `"<message> [<code>]"`.
    pub fn modules(&self, cmd: &str, args: Value) -> Result<Value, String> {
        let me = crate::caps::Caller { id: "os".into(), permissions: vec![crate::modhost::PERMISSION.into()], user: crate::UserId::owner() };
        let d = self.cap_dispatch().ok_or_else(|| "the OS capabilities are not running [unavailable]".to_string())?;
        d.call(&me, cmd, &args).map_err(|e| format!("{} [{}]", e.message, e.code))
    }

    /// The OS capability dispatch (see `cap_dispatch`): the frame calls and the OS's events go through it on every device.
    pub fn cap_dispatch(&self) -> Option<Arc<Dispatch>> {
        self.cap_dispatch.clone()
    }

    /// MOD-OPENWITH-1: one `openwith.*` call as the OS shell (the permission `os.openwith`), over the OS bus; the slot itself when
    /// the bus did not start. A refusal comes back as `"<message> [<code>]"`, the form the page calls use.
    pub fn openwith(&self, cmd: &str, args: Value) -> Result<Value, String> {
        let me = crate::caps::Caller { id: "os".into(), permissions: vec![crate::modules::openwith::PERMISSION.into()], user: crate::UserId::owner() };
        let out = match self.cap_dispatch() {
            Some(d) => d.call(&me, cmd, &args),
            None => self.openwith.call(&me, cmd, &args),
        };
        out.map_err(|e| format!("{} [{}]", e.message, e.code))
    }

    /// MOD-SYNC-1: the shell's way to the `sync.` module: over the OS bus as the OS (permission `os.sync`), or the slot itself when
    /// the bus did not start. Cheap to clone into a blocking task. UR-FIX-3: for the SIGNED-IN user, read at each call, so a
    /// sign-in switch switches the instance; login off it is the owner's, as before.
    pub fn sync_bus(&self) -> SyncBus {
        self.sync_bus_for(&self.principal().uid)
    }

    /// [`ShellCore::sync_bus`] for the person `user` (a shell call's own principal).
    pub fn sync_bus_for(&self, user: &crate::UserId) -> SyncBus {
        SyncBus { dispatch: self.cap_dispatch(), paths: self.paths.clone(), user: user.clone() }
    }
}

/// MOD-SYNC-1: see [`ShellCore::sync_bus`].
#[derive(Clone)]
pub struct SyncBus {
    dispatch: Option<Arc<Dispatch>>,
    /// The home (system paths): the slot is the home's; the user picks the instance.
    paths: Paths,
    /// UR-FIX-3: the person the calls are for (the per-user `sync.` slot answers from their instance).
    user: crate::UserId,
}

impl SyncBus {
    pub fn call(&self, cmd: &str, args: Value) -> Result<Value, crate::caps::CapError> {
        let me = crate::collsync::module::os_caller_for(&self.user);
        match &self.dispatch {
            Some(d) => d.call(&me, cmd, &args),
            None => crate::modules::sync_slot(&self.paths).call(&me, cmd, &args),
        }
    }
}

/// The transport-neutral shell: the OS state, the command table and the events a client hears.
pub struct ShellApi {
    pub core: ShellCore,
    events: Arc<Events>,
    hooks: Box<dyn ShellHooks>,
    /// Itself, for the work a body leaves running (the file-watch poller reads the signed-in user each round).
    me: Weak<ShellApi>,
    /// WEB-7: the sampler of this home; every command is timed into it.
    telemetry: crate::telemetry::Telemetry,
    /// ENGINE-ACTIONS-1: the action calls on their way to an app's engine (a call is sent once).
    engine_calls: engine_actions::EngineCalls,
}

/// One command of the table: its name and its body. A body checks its caller first (the [`access`] rules), then acts.
pub(crate) type Body = fn(&ShellApi, &ShellCtx, &mut Value) -> Result<Value, ShellError>;

impl ShellApi {
    /// `events`: the OS's one event log (the capability dispatch's, so app process parts, pages and shell clients read one bus);
    /// a host with no dispatch passes a log of its own.
    pub fn new(core: ShellCore, events: Arc<Events>, hooks: Box<dyn ShellHooks>) -> Arc<ShellApi> {
        let telemetry = crate::telemetry::Telemetry::of(&core.paths);
        // SEC-LAND-1: what a paired computer may do here without being asked differs between a server and a person's own computer.
        core.peers.set_server(hooks.host_kind() == platform::HostKind::Server);
        Arc::new_cyclic(|me| ShellApi { core, events, hooks, me: me.clone(), telemetry, engine_calls: Default::default() })
    }

    /// WEB-7: the telemetry of this home (the host starts its sampler; the gateway records its routes into it).
    pub fn telemetry(&self) -> &crate::telemetry::Telemetry {
        &self.telemetry
    }

    /// The events a shell client hears, by `seq` (`Events::since`). WEB-1B: the shell's own events (`os://...`, [`ShellApi::emit`])
    /// are on it for the shell's clients only; the desktop forwards them to its webviews with a listener (`Events::listen`).
    pub fn events(&self) -> &Arc<Events> {
        &self.events
    }

    /// WEB-1B: tell every shell window `kind` (`os://app-state`) with `data`: what a Tauri `emit` to every webview did.
    pub fn emit(&self, kind: &str, data: impl serde::Serialize) {
        self.events.publish_shell(None, kind, serde_json::to_value(data).unwrap_or(Value::Null));
    }

    /// WEB-1B: tell shell window `window` (`main`) only: what a Tauri `emit_to` did.
    pub fn emit_to(&self, window: &str, kind: &str, data: impl serde::Serialize) {
        self.events.publish_shell(Some(window), kind, serde_json::to_value(data).unwrap_or(Value::Null));
    }

    /// WEB-FIX-3: tell person `uid`'s shell clients only `kind` (their keystore, their file changes, their notices).
    /// OS-ASK-QUEUE-5: the OS's queue of requests to the person (`os_ask_*`, and the apps' `ask.*`).
    pub fn asks(&self) -> &Arc<crate::asks::Asks> {
        self.core.asks.get_or_init(|| crate::asks::Asks::open(&self.core.paths, self.core.vault.clone()))
    }

    pub fn emit_user(&self, uid: &str, kind: &str, data: impl serde::Serialize) {
        self.events.publish_shell_user(uid, None, kind, serde_json::to_value(data).unwrap_or(Value::Null));
    }

    /// WEB-FIX-5: the person signed in on THIS host. Only a desktop host, where the host session is the person at the screen,
    /// passes it on; a body with a caller uses the caller's uid, and a server host names the owner of what it raises. There is no
    /// caller-less emit (`emit_signed_in` is gone): every event names its person.
    pub fn signed_in_uid(&self) -> String {
        self.core.principal().uid.as_str().to_string()
    }

    /// The ONE write to the host's desktop session: a sign-in on this device's own screen (`sign_in_screen` refuses every other
    /// caller) makes `who` the person at the screen. A command body never reads or writes the host session itself; this seam is
    /// the only door, as `signed_in_uid` is for the read (WEB-FIX-2 guard, `no_shell_body_reads_the_host_session_principal`).
    pub(crate) fn switch_host_session(&self, who: crate::Principal, stop_apps: bool) -> crate::principal::OnSwitch {
        self.core.session.lock().unwrap_or_else(|p| p.into_inner()).switch(who, stop_apps)
    }

    /// WEB-FIX-3: [`ShellApi::emit_to`] for person `uid`'s window `window` only.
    pub fn emit_user_to(&self, uid: &str, window: &str, kind: &str, data: impl serde::Serialize) {
        self.events.publish_shell_user(uid, Some(window), kind, serde_json::to_value(data).unwrap_or(Value::Null));
    }

    /// UNIFY-WEB-2: tell the CALLER only `kind`: person `ctx`'s window `ctx.label`, on the caller's side of a host with its own
    /// screen (a browser of the desktop's browser access hears it, the desktop's own window does not, and the reverse). On a host
    /// with no screen of its own (a server) every client is a browser: the same as [`ShellApi::emit_user_to`].
    pub fn emit_caller(&self, ctx: &ShellCtx, kind: &str, data: impl serde::Serialize) {
        let via = self.win_audience(ctx.transport == Transport::Remote);
        self.events.publish_shell_user_via(ctx.principal.uid.as_str(), Some(&ctx.label), via, kind, serde_json::to_value(data).unwrap_or(Value::Null));
    }

    /// Itself, while it is alive (work a body leaves running holds it weakly; UNIFY-WEB-1: a host hook that serves the shell
    /// on (the desktop's browser access) holds it strongly).
    pub fn arc(&self) -> Option<Arc<ShellApi>> {
        self.me.upgrade()
    }

    pub(crate) fn hooks(&self) -> &dyn ShellHooks {
        self.hooks.as_ref()
    }

    /// The host's own picker ([`ShellHooks::pick`]), for a part of the host that lives outside this crate.
    pub fn pick(&self, label: &str, what: &Pick) -> Result<Option<String>, ShellError> {
        self.hooks.pick(label, what)
    }

    /// Where this host's OS packages come from ([`ShellHooks::os_packages`]).
    pub fn os_packages(&self) -> Option<crate::peerupdate::OsPackages> {
        self.hooks.os_packages()
    }

    /// UNIFY-4: a prompt needs the person: the host brings its shell to the front ([`ShellHooks::bring_to_front`]), so a caller
    /// carries no platform `cfg` of its own.
    pub fn bring_to_front(&self) {
        self.hooks.bring_to_front();
    }

    /// LOCK-PERSON-1: is person `uid` somewhere else now: this host's screen is another person's? Never on a host without one.
    pub fn away(&self, uid: &str) -> bool {
        self.hooks.win_shared_screen() && self.signed_in_uid() != uid
    }

    /// [`ShellApi::bring_to_front`] for something person `uid` is asked: not over the screen of another person. They are asked in
    /// their own window, which they see when they are back.
    pub fn bring_to_front_for(&self, uid: &str) {
        if !self.away(uid) {
            self.hooks.bring_to_front();
        }
    }

    /// LOCK-PERSON-1: the one gate of a window whose person is not at this screen. Their desktop waits as it does while the session is
    /// locked; a window of an app goes on with their files, but asks for nothing that shows on the screen.
    pub fn authorize_present(&self, ctx: &ShellCtx, cmd: &str) -> Result<(), ShellError> {
        let waits = ctx.label == access::MAIN || access::SCREEN_COMMANDS.contains(&cmd);
        if waits && ctx.transport == Transport::Local && self.away(ctx.principal.uid.as_str()) {
            return Err(access::Denied::Locked(cmd.to_string()).into());
        }
        Ok(())
    }

    /// LOCK-PERSON-1: person `uid` is gone from this host: what is kept for them while they are away goes too.
    pub(crate) fn person_gone(&self, uid: &str) {
        self.hooks.person_gone(uid);
        self.core.windows.person_gone(uid);
        self.core.badges.clear_person(uid);
        self.frame_person_gone(uid);
        self.core.net_prompts.lock().unwrap_or_else(|p| p.into_inner()).retain(|(_, u, _)| u != uid);
    }

    /// Run command `cmd` for `ctx` with the named arguments `args` (an object, the names a client sends: `{"newName": ..}`; `null`
    /// = none). Blocking: an async host runs it on its blocking pool. A name not in the table is `unknown_command`.
    pub fn call(&self, ctx: &ShellCtx, cmd: &str, mut args: Value) -> Result<Value, ShellError> {
        let body = cmds::TABLE.iter().chain(win_cmds::TABLE).find(|(n, _)| *n == cmd).map(|(_, b)| *b).ok_or_else(|| ShellError::new("unknown_command", format!("'{cmd}' is not a shell command")))?;
        if args.is_null() {
            args = Value::Object(Default::default());
        }
        if !args.is_object() {
            return Err(ShellError::new("bad_args", format!("'{cmd}' takes named arguments (an object)")));
        }
        let started = std::time::Instant::now();
        let out = self.authorize_present(ctx, cmd).and_then(|()| body(self, ctx, &mut args));
        // WEB-7: the command's name and how long it took (never its arguments); the error's code when it failed.
        self.telemetry.record_call(cmd, u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX), out.as_ref().err().map(|e| e.code.as_str()));
        out
    }

    /// Every command the table serves (the guard and the gateway list them).
    pub fn commands() -> impl Iterator<Item = &'static str> {
        cmds::TABLE.iter().chain(win_cmds::TABLE).map(|(n, _)| *n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UR-FIX-3: the shell's sync bus calls for the user it was made for (the signed-in principal): alice's call writes
    /// `users/alice/sync`, the owner's bus writes `<home>/sync` as before, and neither touches the other's.
    #[test]
    fn the_sync_bus_is_the_signed_in_users() {
        let d = crate::test_dir::TestDir::new("bos-shell-syncbus");
        let paths = Paths::new(d.join("os"));
        paths.ensure().unwrap();
        let alice = crate::UserId::new("alice").unwrap();
        let bus = |user: &crate::UserId| SyncBus { dispatch: None, paths: paths.clone(), user: user.clone() };
        bus(&alice).call("sync.local_change", serde_json::json!({"slug": "notes"})).unwrap();
        assert!(paths.as_user(&alice).sync_dir().join("client.json").is_file());
        assert!(!paths.sync_dir().join("client.json").exists(), "alice's call leaves the owner's sync state alone");
        bus(&crate::UserId::owner()).call("sync.local_change", serde_json::json!({"slug": "notes"})).unwrap();
        assert_eq!(paths.sync_dir(), paths.root().join("sync"));
        assert!(paths.sync_dir().join("client.json").is_file());
    }
}
