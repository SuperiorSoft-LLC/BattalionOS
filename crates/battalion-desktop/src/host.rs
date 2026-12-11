// SPDX-License-Identifier: MPL-2.0
//! Host state and the per-app window.

use crate::access::{app_label, APP_PREFIX};
use crate::{events, serve::AppServer};
use battalion_app_api::{Manifest, CONTRACT};
use battalion_host::armory::Armory;
use battalion_host::supervisor::platform_key;
use battalion_host::{Paths, Supervisor};
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WindowEvent};

pub struct Host {
    pub paths: Paths,
    /// The signed-in user's supervisor; with login off that is the owner's, as before UR-4.
    pub sup: Supervisor,
    /// UR-4: the supervisors of every user (apps keyed `(user, app)`); `sups.owner()` is `sup`.
    pub sups: battalion_host::supervisor::Supervisors,
    /// UR-4: the session principal (who is signed in) and the users whose apps run in the background after a switch. Login off
    /// (the default): `login.defaultUser` (the owner) signed in by `auto` at start.
    pub session: Mutex<battalion_host::Session>,
    /// UR-7: the BattalionOS session lock (login on: locked at start until the login window signs someone in, and after a lock).
    /// Mirrored into `access::set_shell_locked`, which refuses the shell's commands while it is set.
    pub login: Mutex<battalion_host::auth::SessionLock>,
    /// UR-7: the sign-in providers (`auto`, `password`).
    pub auth: battalion_host::auth::Providers,
    pub armory: std::sync::Arc<Armory>,
    /// One loopback origin per open app window.
    pub servers: Mutex<HashMap<String, AppServer>>,
    /// The page server of each app shown inside the OS window: on the app's one kept port, replaced when the app is updated.
    pub pages: std::sync::Arc<Mutex<HashMap<String, Page>>>,
    /// The badge each app has set on itself (`os_badge`).
    pub badges: crate::badge::Badges,
    /// The app a start from outside asked for (`--open <id>`), until the shell takes it (BOS-19).
    pub open_request: Mutex<Option<String>>,
    /// OS-NOTIFY-2: the OS's own notices (the "recovered" ones), until the shell takes them (`os_take_os_notices`). Held here
    /// because they exist before the shell does.
    pub own_notices: Mutex<Vec<String>>,
    /// BOS-30: the newer BattalionOS the last check found, and whether an install runs.
    pub os_update: Mutex<crate::osupdate::OsUpdateState>,
    /// The first-run plan carried in the build, for a host with no `first-run.json` beside its executable (Android).
    /// `None` = read the file beside the executable (the Windows installer lays it down when its checkbox is checked).
    pub first_run_plan: Option<&'static str>,
    /// BOS-DEFAULT-INF: the apps the first run just installed, until the shell takes them (`os_take_first_run_notice`) to
    /// name them once. Held here because the run may finish before the shell listens to `os://first-run`.
    pub first_run_notice: Mutex<Vec<String>>,
    /// OS-WINDOW-1 (WM-1): the window manager actor's handle (the window table and its persistence).
    pub windows: crate::windows::Windows,
    /// PCREPO-1/2: "My apps" shared with paired phones (off by default; the desktop starts it, never Android).
    pub pc_repo: std::sync::Arc<battalion_host::armory::pcrepo::PcRepo>,
    /// SVC-APP-2: the OS keystore at `<root>/vault/` (locked at start). The person creates and unlocks it in the shell's own sheet
    /// (`os_keystore_*`); each app reaches only its own records, through the capabilities (`keystore.*`).
    pub vault: battalion_host::keyvault::KeyVault,
    /// SVC-APP-2: the OS capabilities an app's process part calls (`osUrl`). `None` when it could not start (apps then run without
    /// it) and on a phone (no process parts there).
    pub caps: Option<battalion_host::caps::CapsServer>,
    /// PHONE-PICKER-BUG-1 add-on (Android page capabilities): the one capability dispatch the frame calls (`os_frame_cap`) and the OS's
    /// events use: the server's on the desktop, a page-only one on a phone (no process parts there, so no server and no `ssh.*`).
    /// `None` when the desktop's server could not start. Read it through [`Host::cap_dispatch`].
    cap_dispatch: Option<std::sync::Arc<battalion_host::caps::Dispatch>>,
    /// OS-GAP-NET-1: the origins the person allowed each app (`net.*`); Settings lists and revokes them.
    pub net_grants: std::sync::Arc<battalion_host::net::Grants>,
    /// MOD-OPENWITH-1: the `openwith.` slot, the fallback when the capability server did not start.
    pub openwith: std::sync::Arc<battalion_host::modules::Slot>,
    /// MOD-CATALOG-2: the `catalog.` slot (module feeds), synced at start and on the auto-update timer.
    pub catalog: std::sync::Arc<battalion_host::modules::Slot>,
}

/// OS-GAP-NET-1: the capabilities an app's page reaches (`keystore.*`, `net.*`, `schedule.*`), the same on every device: the keystore
/// unlocks only on the OS's own sheet, an origin is allowed only on the OS's own sheet, and the OS's one timer wakes the app.
fn page_caps(paths: &Paths, slots: &[std::sync::Arc<battalion_host::modules::Slot>], vault: &battalion_host::keyvault::KeyVault, grants: &std::sync::Arc<battalion_host::net::Grants>) -> Vec<std::sync::Arc<dyn battalion_host::caps::Capability>> {
    use battalion_host::caps::{KeystoreCap, UnlockPrompter};
    use battalion_host::net::{NetCap, NetSettings, OriginPrompter};
    use battalion_host::schedule::{ScheduleCap, ScheduleSettings, Schedules, Waker};
    use std::sync::Arc;
    let prompter: Arc<UnlockPrompter> = Arc::new(|id: &str, reason: Option<String>| crate::commands::keystore_request(id, reason));
    let origin_prompter: Arc<OriginPrompter> = Arc::new(crate::commands::net_origin_prompt);
    let schedules = Schedules::new(slots.iter().find(|s| s.prefix() == battalion_host::modules::schedule::PREFIX).cloned().expect("the schedule slot is registered"), ScheduleSettings::load(paths));
    let waker: Arc<Waker> = Arc::new(crate::commands::app_wake);
    schedules.start(waker);
    let base: Vec<Arc<dyn battalion_host::caps::Capability>> = vec![
        Arc::new(KeystoreCap::new(vault.clone(), Some(prompter)).with_signed_in(Arc::new(crate::commands::signed_in_uid))),
        // OS-CAPS-2: `bodyFile` / `saveTo` stream from and to the app's own folder.
        Arc::new(NetCap::new(grants.clone(), NetSettings::load(paths), Some(origin_prompter)).with_files(paths.clone())),
        Arc::new(ScheduleCap::new(schedules)),
        Arc::new(battalion_host::tools::ToolsCap::new(paths.clone())),
    ];
    base.into_iter().chain(module_caps(paths, slots)).collect()
}

/// The key a module must verify under: the OS update key (a test build's replacement included). Empty when this build has none.
fn os_module_key(paths: &Paths) -> String {
    crate::osupdate::feed().and_then(|f| battalion_host::armory::osupdate::os_key(paths, &f).ok()).unwrap_or_default()
}

/// OS-MODULES-1: the OS notification store (`notices.*`, a swappable module) and the OS's own control of the module host
/// (`modules.*`). The modules installed under `<home>/modules` are loaded here, off the UI thread's critical path, and a
/// signature that does not verify under the OS key never loads.
fn module_caps(paths: &Paths, slots: &[std::sync::Arc<battalion_host::modules::Slot>]) -> Vec<std::sync::Arc<dyn battalion_host::caps::Capability>> {
    use battalion_host::modhost as boot;
    use battalion_host::modules::SwapCap;
    use std::sync::Arc;
    let slots = slots.to_vec();
    // MOD-HOSTCALL-1: one bus for every slot, set before any module file loads, bound to the dispatch once it exists (start_caps).
    let bus = battalion_host::hostcall::HostBus::new(paths);
    for s in &slots {
        s.set_host(bus.clone());
    }
    let key = os_module_key(paths);
    if !key.is_empty() {
        // OS-MODULES-1 step 5: the signed modules this build carries (`bundled/modules/<id>/<version>`, packaging/build-modules.ps1) are
        // laid down under <home>/modules first, each only if it verifies under the OS key; an installed version is left as it is.
        if let Some(b) = bundled_dir().map(|d| d.join("modules")).filter(|d| d.is_dir()) {
            for (label, r) in boot::lay_down_bundled_with(paths, &key, &b, &bus) {
                battalion_host::oslog::line(format!("modules: bundled {label}: {}", r.map(|(i, v)| format!("installed {i} {v}")).unwrap_or_else(|e| format!("not installed ({e})"))));
            }
        }
        for (id, v, r) in boot::boot(paths, &slots, &key) {
            battalion_host::oslog::line(format!("modules: {id} {v}: {}", r.map(|s| format!("serving {s}")).unwrap_or_else(|e| format!("not loaded ({e})"))));
        }
    }
    boot::watch(paths.clone(), slots.clone(), key.clone(), battalion_host::modules::ModuleSettings::load(paths).watch_ms);
    // MOD-HOSTCALL-1: the module-only host caps (an app's manifest cannot name `pclink` or `syncfs`, so no app reaches them).
    let mut caps: Vec<Arc<dyn battalion_host::caps::Capability>> = vec![
        Arc::new(boot::ModulesCap::new(paths.clone(), slots.clone(), key).with_bus(bus)),
        Arc::new(battalion_host::hostcall::PclinkCap::new(paths.clone())),
        Arc::new(battalion_host::hostcall::SyncfsCap::new(paths.clone())),
    ];
    caps.extend(slots.into_iter().map(|s| Arc::new(SwapCap(s)) as Arc<dyn battalion_host::caps::Capability>));
    // test homes only (never the default home): modules.* / notices.* callable from a file, no GUI (modules.probeMs, default off)
    boot::probe(paths.clone(), caps.clone(), battalion_host::modules::ModuleSettings::load(paths).probe_ms);
    caps
}

/// SVC-APP-2: start the OS capabilities (`keystore.*`, `ssh.*`, the session events) and hand their url to every app started
/// from now on. OS-GAP-NET-1: also `net.*` (origins the person allows, asked on the OS's own sheet) and `schedule.*` (the OS's one
/// timer wakes the app); an app's page reaches `keystore.*`, `net.*` and `schedule.*` through the same dispatch (`os_frame_cap`).
#[cfg(not(target_os = "android"))]
fn start_caps(paths: &Paths, slots: &[std::sync::Arc<battalion_host::modules::Slot>], sup: &Supervisor, vault: &battalion_host::keyvault::KeyVault, grants: &std::sync::Arc<battalion_host::net::Grants>) -> (Option<battalion_host::caps::CapsServer>, Option<std::sync::Arc<battalion_host::caps::Dispatch>>) {
    use battalion_host::caps::{CapsServer, CapsSettings, Dispatch, Events};
    use std::sync::Arc;
    let settings = CapsSettings::load(paths);
    let mut caps = page_caps(paths, slots, vault, grants);
    let events = Events::new(settings.max_events);
    // OS-CAPS-2: transfers tell their app their progress (`ssh.progress`) on the same events.
    caps.insert(1, Arc::new(crate::ssh_caps::SshCap::new(paths.clone(), vault.clone(), crate::ssh_caps::SshCapSettings::load(paths)).with_events(events.clone())));
    // BOS-TERM-1: `terminal.*` (permission `terminal`): an app's CLI or TUI in a BattalionOS terminal window, never an outside console.
    caps.push(Arc::new(crate::terminal_win::capability(paths)));
    match CapsServer::start(paths.clone(), Dispatch::new(caps, events), settings) {
        Ok(s) => {
            sup.set_os_url(Some(s.url().to_string()));
            let d = s.dispatch();
            bind_module_bus(slots, &d);
            (Some(s), Some(d))
        }
        Err(e) => {
            eprintln!("capabilities: the OS capability server did not start ({e}); apps run without keystore.* and ssh.*");
            (None, None)
        }
    }
}

/// PHONE-PICKER-BUG-1 add-on: a phone's apps are pages only (no process parts), so no capability server: the pages' capabilities
/// (`page_caps`) behind a dispatch of their own, reached through `os_frame_cap` like on the desktop.
#[cfg(target_os = "android")]
fn start_caps(paths: &Paths, slots: &[std::sync::Arc<battalion_host::modules::Slot>], _sup: &Supervisor, vault: &battalion_host::keyvault::KeyVault, grants: &std::sync::Arc<battalion_host::net::Grants>) -> (Option<battalion_host::caps::CapsServer>, Option<std::sync::Arc<battalion_host::caps::Dispatch>>) {
    use battalion_host::caps::{CapsSettings, Dispatch, Events};
    let settings = CapsSettings::load(paths);
    let d = std::sync::Arc::new(Dispatch::new(page_caps(paths, slots, vault, grants), Events::new(settings.max_events)));
    bind_module_bus(slots, &d);
    (None, Some(d))
}

/// MOD-HOSTCALL-1: the modules' host calls go to this dispatch from now on (before it, they answer `unavailable`).
fn bind_module_bus(slots: &[std::sync::Arc<battalion_host::modules::Slot>], d: &std::sync::Arc<battalion_host::caps::Dispatch>) {
    if let Some(bus) = slots.first().and_then(|s| s.host()) {
        bus.bind(d);
    }
}

/// OS-BIN-1: at start, off the UI thread: the OS tools folder follows every app's current version (`tools::sync_all`), and the
/// user PATH agrees with `path.outsideTerminals` (`userpath::reconcile`). A failure is logged; the OS starts either way.
fn start_tools(paths: &Paths) {
    let paths = paths.clone();
    let _ = std::thread::Builder::new().name("bos-tools".into()).spawn(move || {
        let _ = std::fs::create_dir_all(paths.bin());
        for (id, e) in battalion_host::tools::sync_all(&paths, &battalion_host::supervisor::platform_key()) {
            battalion_host::oslog::line(format!("tools: {id}: {e}"));
        }
        if let Some(store) = battalion_host::userpath::system() {
            if let Err(e) = battalion_host::userpath::reconcile(&paths, store.as_ref()) {
                battalion_host::oslog::line(format!("tools: the user PATH could not be checked: {e}"));
            }
        }
    });
}

/// UR-4/UR-7: the principal and lock of a start. Login off: `login.defaultUser` by `auto` (the desktop is a local transport),
/// unlocked, exactly as before. Login on: the session starts locked and the login window signs the person in (main.rs opens it).
/// A damaged `etc/users.json` signs the owner in, says so in the OS log, and is never replaced.
fn sign_in_at_start(paths: &Paths) -> (battalion_host::Principal, battalion_host::auth::SessionLock) {
    let (who, lock, note) = battalion_host::auth::start(paths);
    if let Some(n) = note {
        battalion_host::oslog::line(format!("sign-in at start: {n}"));
    }
    crate::access::set_shell_locked(lock.locked());
    (who, lock)
}

impl Host {
    /// The signed-in principal (a copy).
    pub fn principal(&self) -> battalion_host::Principal {
        self.session.lock().unwrap_or_else(|p| p.into_inner()).current().clone()
    }

    /// UR-FIX-2: the home scoped to the signed-in user: their user rows (data, webview, windows, vault, ssh, Files root), the
    /// system rows unchanged. Login off (the owner signed in): exactly `paths`, as before.
    pub fn user_paths(&self) -> Paths {
        self.principal().scoped(&self.paths)
    }

    /// UR-FIX-2: the signed-in user's vault (`users/<uid>/vault/`, opened lazily and kept; the owner's is `vault` itself). The
    /// shell's keystore sheet and status always mean this one.
    pub fn my_vault(&self) -> battalion_host::keyvault::KeyVault {
        self.vault.for_user(&self.principal().uid)
    }

    /// `os_version`: this build's version (`package_info().version`, the one a release stamps; the crates stay 0.1.0). The
    /// Armory judges each app's `minOs` and APP-COMPAT-1 `engines.battalionos` against it.
    pub fn new(paths: Paths, os_version: &str) -> Host {
        // PHONE-SYNC-LIVE-1: every call to a paired PC names this build (X-Battalion-Client), so the PC can tell which phone calls.
        battalion_host::armory::pcsource::set_client_version(os_version);
        let sup = Supervisor::new(paths.clone());
        let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
        let (who, login) = sign_in_at_start(&paths);
        let session = Mutex::new(battalion_host::Session::new(who));
        let login = Mutex::new(login);
        let armory = std::sync::Arc::new(Armory::new(paths.clone(), sup.clone(), os_version));
        // BOS-ARMORY-APP-1: the key BattalionOS's own updates are signed with is the only one that may sign an app holding
        // `armory.manage` (the Armory). A test build's BATTALION_OS_UPDATE_PUBKEY replaces it, as it does for the OS update.
        if let Some(f) = crate::osupdate::feed() {
            armory.trust_os_key(&f.pubkey);
        }
        let (windows, wm) = crate::windows::Windows::start(paths.clone(), crate::windows::WindowSettings::load(&paths));
        tauri::async_runtime::spawn(wm);
        let pc_repo = std::sync::Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone()));
        // COLL-SYNC-4: the collections the installed apps declare, read fresh whenever the share server needs them.
        let reg = armory.clone();
        pc_repo.set_collections_source(std::sync::Arc::new(move || reg.collections().unwrap_or_default()));
        // OS-MODULES-1: the OS notification store; every notice the PC queue takes is mirrored into it.
        let notices = battalion_host::modules::notices_slot(&paths);
        pc_repo.mirror_notices_to(notices.clone());
        // MOD-OPENWITH-1: "open with" (`openwith.*`, a swappable module); the shell reaches it through `Host::openwith`.
        let openwith = battalion_host::modules::openwith_slot(&paths);
        // MOD-SCHEDULE-1: `schedule.*` (a swappable module); the OS's one timer stays in `page_caps` and calls `schedule.due`.
        let schedule = battalion_host::modules::schedule_slot(&paths);
        // MOD-SYNC-1: collection sync (`sync.*`, a swappable module, the one slot of this home); every sync caller goes through it.
        let sync = battalion_host::modules::sync_slot(&paths);
        // MOD-PCNOTICES-2: the phone's fetch/ack of PC notices (`pcnotices.*`, a swappable module, the one slot of this home).
        let pcnotices = battalion_host::armory::pcnotices::slot(&paths);
        let slots = vec![notices, openwith.clone(), schedule, sync, pcnotices];
        // MOD-CATALOG-2: the `catalog.` slot with the means to fetch and swap modules from the feeds (`armory.moduleFeeds`, data).
        let (catalog, slots) = battalion_host::armory::catalogmod::wire(&paths, &slots, &os_module_key(&paths));
        let vault = battalion_host::keyvault::KeyVault::open(&paths);
        let net_grants = std::sync::Arc::new(battalion_host::net::Grants::open(&paths));
        let (caps, cap_dispatch) = start_caps(&paths, &slots, &sup, &vault, &net_grants);
        // MOD-CATALOG-2: the bundled modules are laid down by now (`start_caps`); the feeds are synced in the background, once at
        // start and then on the auto-update timer (`Host::sync_modules`); start-up does not wait for it.
        battalion_host::armory::catalogmod::sync_in_background(catalog.clone(), "start");
        start_tools(&paths);
        Host {
            pc_repo, windows, paths, sup, sups, session, login, auth: battalion_host::auth::Providers::shipped(), armory, servers: Mutex::new(HashMap::new()), pages: Default::default(), badges: Default::default(), open_request: Mutex::new(None), own_notices: Mutex::new(Vec::new()), os_update: Default::default(), first_run_plan: None, first_run_notice: Mutex::new(Vec::new()), vault, caps, cap_dispatch, net_grants, openwith, catalog }
    }

    /// MOD-CATALOG-2: sync the module feeds in the background (the auto-update timer's pass; `by` is for the log). Returns at once.
    pub fn sync_modules(&self, by: &str) {
        battalion_host::armory::catalogmod::sync_in_background(self.catalog.clone(), by);
    }

    /// The OS capability dispatch (see `cap_dispatch`): the frame calls and the OS's events go through it on every device.
    pub fn cap_dispatch(&self) -> Option<std::sync::Arc<battalion_host::caps::Dispatch>> {
        self.cap_dispatch.clone()
    }

    /// MOD-OPENWITH-1: one `openwith.*` call as the OS shell (the permission `os.openwith`), over the OS bus; the slot itself when
    /// the bus did not start. A refusal comes back as `"<message> [<code>]"`, the form the page calls use.
    pub fn openwith(&self, cmd: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        let me = battalion_host::caps::Caller { id: "os".into(), permissions: vec![battalion_host::modules::openwith::PERMISSION.into()], user: battalion_host::UserId::owner() };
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
        SyncBus { dispatch: self.cap_dispatch(), paths: self.paths.clone(), user: self.principal().uid }
    }

    /// A host whose first run installs the apps of this plan text (`first-run.json`, compiled in).
    pub fn with_first_run_plan(mut self, plan: &'static str) -> Host {
        self.first_run_plan = Some(plan);
        self
    }
}

/// MOD-SYNC-1: see [`Host::sync_bus`].
#[derive(Clone)]
pub struct SyncBus {
    dispatch: Option<std::sync::Arc<battalion_host::caps::Dispatch>>,
    /// The home (system paths): the slot is the home's; the user picks the instance.
    paths: Paths,
    /// UR-FIX-3: the person the calls are for (the per-user `sync.` slot answers from their instance).
    user: battalion_host::UserId,
}

impl SyncBus {
    pub fn call(&self, cmd: &str, args: serde_json::Value) -> Result<serde_json::Value, battalion_host::caps::CapError> {
        let me = battalion_host::collsync::module::os_caller_for(&self.user);
        match &self.dispatch {
            Some(d) => d.call(&me, cmd, &args),
            None => battalion_host::modules::sync_slot(&self.paths).call(&me, cmd, &args),
        }
    }
}

/// What the shell needs to draw an app's page in a frame.
pub struct Page {
    pub version: String,
    pub origin: String,
    pub url: String,
    /// `None` when the page comes from a dev app's own dev server (BOS-31), or when the slot serves it (AND-3b, `files`).
    _server: Option<AppServer>,
    files: Option<PageFiles>,
}

/// AND-3b: where the page's files are, for a host that serves them itself by request interception (Android: the app's slot answers
/// `http://<id>.bos.localhost/...` from these, no port). The same rules as the page server: only files under `root`, a missing one
/// retried under `page_dir`, every answer with `csp`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageFiles {
    pub root: String,
    /// The entry page's folder, relative to `root` (`""` = none).
    pub page_dir: String,
    pub csp: String,
}

/// AND-3b: pages are served by request interception, not by a loopback page server: on Android any other app can reach a loopback
/// port. The desktop keeps its page server.
pub const PAGES_BY_INTERCEPTION: bool = cfg!(target_os = "android");

/// The origin of app `id`'s page when its host serves it by interception: one host name per app, so each app has its own origin.
/// `http` and not `https`: a `.localhost` origin is a secure context either way, and from `https` the page could not reach a daemon
/// at a plain `ws://` address on the network (mixed content), which it can on the desktop (`http://127.0.0.1:<port>`).
pub fn intercept_origin(id: &str) -> String {
    format!("http://{id}.bos.localhost")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageInfo {
    pub id: String,
    pub version: String,
    /// `http://127.0.0.1:<kept port>`: the origin the frame has, and the only one its app lets in.
    pub origin: String,
    /// The page's entry url on that origin.
    pub url: String,
    /// Set when the host serves the page by interception ([`PAGES_BY_INTERCEPTION`]).
    pub files: Option<PageFiles>,
    /// AUDIT-FIX-1: the COLL-SYNC-8 migration notices of this open (`(title, text)`), for the caller to show. Empty on a reused page.
    pub migrated: Vec<(String, String)>,
}

/// COLL-SYNC-8 / AUDIT-FIX-1: the one-time migration of app `id`'s own store into the collections its manifest `m` declares, run
/// on the ONE open path every app open goes through, before the page is handed to a frame: the desktop shell's frame
/// (`os_open_app_window` -> `os://app-open` -> `os_app_page`), the phone's slot (`os_app_page`, served by interception) and an
/// app's own window ([`open_app_window`]). Returns the notices (`(title, text)`) of the collections that moved something. A
/// failure is logged and never stops the page; the migration runs again on the next open (it records nothing when it fails).
pub fn migrate_collections(paths: &Paths, id: &str, m: &Manifest) -> Vec<(String, String)> {
    let declared: Vec<(String, String)> = m.collections.iter().map(|(slug, spec)| (slug.clone(), spec.title.clone())).collect();
    if declared.is_empty() {
        return Vec::new();
    }
    // MOD-SYNC-1: through the `sync.` module (`sync.migrate`), like every other sync step.
    let run = match battalion_host::collsync::module::call(paths, "sync.migrate", serde_json::json!({"app": id, "declared": declared})) {
        Ok(v) => v,
        Err(e) => {
            battalion_host::oslog::line(format!("collections: migration skipped: {}", e.message));
            return Vec::new();
        }
    };
    for e in run["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str()) {
        battalion_host::oslog::line(format!("collections: migration {e}"));
    }
    let mut notices = Vec::new();
    for o in run["outcomes"].as_array().into_iter().flatten() {
        if let Some(text) = o["notice"].as_str() {
            battalion_host::oslog::line(text);
            notices.push((format!("{} moved", o["title"].as_str().unwrap_or("")), text.to_string()));
        }
    }
    notices
}

/// AUDIT-FIX-1: show the migration notices inside BattalionOS (COLL-SYNC-9: a click opens Settings > Sync, route "sync").
pub fn emit_migration_notices(app: &AppHandle, notices: &[(String, String)]) {
    for (title, text) in notices {
        let _ = app.emit_to("main", crate::events::OS_NOTICE, serde_json::json!({"id": "", "app": "BattalionOS", "title": title, "text": text, "tag": null, "route": "sync"}));
    }
}

/// The page of app `id` for a frame in the OS window. Starts the page server on the app's one kept port, or reuses it; after an
/// update (another version folder) the server is replaced on the same port, so the origin never changes. Needs no app process:
/// the frame shows what the app says while it is down.
pub fn page_of(paths: &Paths, sup: &Supervisor, pages: &Mutex<HashMap<String, Page>>, id: &str) -> Result<PageInfo, String> {
    page_of_on(paths, sup, pages, id, PAGES_BY_INTERCEPTION)
}

/// [`page_of`], with the way the page is served given (`intercept`: the host serves the files itself, no server is started).
pub fn page_of_on(paths: &Paths, sup: &Supervisor, pages: &Mutex<HashMap<String, Page>>, id: &str, intercept: bool) -> Result<PageInfo, String> {
    let cur = installed(paths, id)?;
    let mut pages = pages.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(p) = pages.get(id) {
        if p.version == cur.version {
            return Ok(PageInfo { id: id.into(), version: p.version.clone(), origin: p.origin.clone(), url: p.url.clone(), files: p.files.clone(), migrated: Vec::new() });
        }
    }
    pages.remove(id); // drops the old server: its port is free for the new one
    let vdir = paths.content_dir(id, &cur.version).map_err(|e| e.0)?;
    let m = manifest_in(&vdir)?;
    let ui = m.ui.as_ref().ok_or_else(|| format!("app '{id}' has no page"))?;
    // AUDIT-FIX-1 (CODE-AUDIT-1 finding 1): the COLL-SYNC-8 migration runs here, before the frame gets its url, on the desktop and on
    // the phone. A reused page (the same version, asked above) has run it already in this session.
    let migrated = migrate_collections(paths, id, &m);
    // CRUD-7: an app that declares an OS library major this OS does not ship still opens (its own copy may cover it); say so.
    let missing = battalion_host::sdk::unserved(&m.sdk);
    if !missing.is_empty() {
        eprintln!("app '{id}' asks for OS libraries this OS does not serve: {}", missing.join(", "));
    }
    let entry = ui.entry.trim_start_matches('/').to_string();
    let page_dir = std::path::Path::new(&entry).parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_path_buf());
    // BOS-31: a dev app with a dev server url shows that page (its own hot reload works); the same frame, origin check and
    // permissions as an installed app. Only loopback (checked again here).
    if let Some(u) = battalion_host::dev::load(paths, id).and_then(|d| d.dev_url) {
        let origin = battalion_host::dev::dev_url_origin(&u)?;
        pages.insert(id.to_string(), Page { version: cur.version.clone(), origin: origin.clone(), url: u.clone(), _server: None, files: None });
        return Ok(PageInfo { id: id.into(), version: cur.version, origin, url: u, files: None, migrated });
    }
    if intercept {
        // No app process on this host, so no app url in the policy (the page's own origin and the manifest's `connect`).
        let origin = intercept_origin(id);
        let url = format!("{origin}/{entry}");
        let files = PageFiles {
            root: vdir.to_string_lossy().into_owned(),
            page_dir: page_dir.as_ref().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default(),
            csp: crate::serve::csp_for(&ui.connect, None),
        };
        pages.insert(id.to_string(), Page { version: cur.version.clone(), origin: origin.clone(), url: url.clone(), _server: None, files: Some(files.clone()) });
        return Ok(PageInfo { id: id.into(), version: cur.version, origin, url, files: Some(files), migrated });
    }
    let port = battalion_host::uiport::port_for(paths, id).map_err(|e| e.to_string())?;
    let app_url = app_url_of(sup, id);
    let srv = AppServer::start_on(vdir, page_dir, ui.connect.clone(), port, Some(app_url)).map_err(|e| format!("the page of '{id}' could not be served on port {port}: {e}"))?;
    let origin = srv.origin();
    let url = format!("{origin}/{entry}");
    pages.insert(id.to_string(), Page { version: cur.version.clone(), origin: origin.clone(), url: url.clone(), _server: Some(srv), files: None });
    Ok(PageInfo { id: id.into(), version: cur.version, origin, url, files: None, migrated })
}

/// Is app `id` installed with a page? (`os_open_app_window` checks it before the shell opens a view.)
pub fn page_exists(paths: &Paths, id: &str) -> Result<(), String> {
    let m = manifest_of(paths, id)?;
    m.ui.as_ref().map(|_| ()).ok_or_else(|| format!("app '{id}' has no page"))
}

/// The permissions the installed manifest of app `id` is granted (BOS-25: the native calls of a frame check them; SVC-APP-2: with the
/// `optionalPermissions` this OS knows). Read at every call,
/// so an update that changes them is followed.
pub fn permissions_of(paths: &Paths, id: &str) -> Result<Vec<String>, String> {
    Ok(manifest_of(paths, id)?.granted_permissions())
}

/// OPEN-WITH-1: the installed manifest of app `id` (its `fileTypes`, name and permissions).
pub fn manifest_of(paths: &Paths, id: &str) -> Result<Manifest, String> {
    let cur = installed(paths, id)?;
    manifest_in(&paths.content_dir(id, &cur.version).map_err(|e| e.0)?)
}

/// REF-MAN-1: the `current.json` of installed app `id` (the one place "is not installed" is said).
fn installed(paths: &Paths, id: &str) -> Result<battalion_host::Current, String> {
    battalion_host::Current::load(&paths.current_json(id).map_err(|e| e.0)?)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("app '{id}' is not installed"))
}

/// REF-MAN-1: the `app.json` in an installed version folder, parsed for this platform.
fn manifest_in(vdir: &std::path::Path) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(vdir.join("app.json")).map_err(|e| e.to_string())?;
    Manifest::parse(&text, &platform_key(), CONTRACT).map_err(|e| format!("manifest: {e:?}"))
}

/// BOS-NOTIFY-1: the installed manifest's permissions and name of app `id` (a desktop notice names the app it is for).
pub fn permissions_and_name(paths: &Paths, id: &str) -> Result<(Vec<String>, String), String> {
    let m = manifest_of(paths, id)?;
    Ok((m.granted_permissions(), m.name))
}

/// The app's own url while it runs, asked at every request of the page server: an app that restarts listens on a new port, and the
/// page it serves must be allowed to load from where the app is now (a read of the app's small status record, no probe).
fn app_url_of(sup: &Supervisor, id: &str) -> crate::serve::AppUrl {
    let sup = sup.clone();
    let id = id.to_string();
    std::sync::Arc::new(move || sup.status(&id).ok().and_then(|s| s.url))
}

/// Open (or focus) the window of app `id`: label `app-<id>`, its own data_directory, its own origin.
pub fn open_app_window(app: &AppHandle, host: &Host, id: &str) -> Result<(), String> {
    let label = app_label(id).map_err(|e| e.to_string())?;
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.show();
        return w.set_focus().map_err(|e| e.to_string());
    }
    let cur = battalion_host::Current::load(&host.paths.current_json(id).map_err(|e| e.0)?)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("app '{id}' is not installed"))?;
    let vdir = host.paths.content_dir(id, &cur.version).map_err(|e| e.0)?;
    let text = std::fs::read_to_string(vdir.join("app.json")).map_err(|e| e.to_string())?;
    let m = Manifest::parse(&text, &platform_key(), CONTRACT).map_err(|e| format!("manifest: {e:?}"))?;
    let ui = m.ui.as_ref().ok_or_else(|| format!("app '{id}' has no window"))?;

    // WINDOW-MODEL-1: the window's icon (os_window): the app's own, or the OS icon.
    // COLL-SYNC-8: the one-time migration of the app's own store into its shared collections, before its page opens (the same
    // helper the frame path runs, AUDIT-FIX-1).
    emit_migration_notices(app, &migrate_collections(&host.user_paths(), id, &m));

    let app_icon = m.icon.as_ref().map(|i| vdir.join(i));
    let page_dir = std::path::Path::new(ui.entry.trim_start_matches('/')).parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_path_buf());
    let srv = AppServer::start_with_page_dir(vdir, page_dir, ui.connect.clone()).map_err(|e| e.to_string())?;
    let url = format!("{}/{}", srv.origin(), ui.entry.trim_start_matches('/'));
    let data = host.user_paths().webview_dir(id).map_err(|e| e.0)?;
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    let (w, h) = ui.window.as_ref().map(|w| (w.width.unwrap_or(1100) as f64, w.height.unwrap_or(720) as f64)).unwrap_or((1100.0, 720.0));
    let parsed = url.parse().map_err(|e| format!("{e}"))?;
    let win = crate::os_window::builder(app, &label, WebviewUrl::External(parsed), app_icon.as_deref())?
        .title(id)
        .inner_size(w, h)
        .data_directory(data)
        .build()
        .map_err(|e| e.to_string())?;
    host.servers.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), srv);

    // App exit = the window closes; the process keeps running (the supervisor owns it).
    let (handle, app_id) = (app.clone(), id.to_string());
    win.on_window_event(move |ev| {
        if matches!(ev, WindowEvent::Destroyed) {
            if let Some(h) = handle.try_state::<Host>() {
                h.servers.lock().unwrap_or_else(|p| p.into_inner()).remove(&app_id);
            }
            let _ = handle.emit(events::APP_WINDOW_CLOSED, &app_id);
        }
    });
    Ok(())
}

/// WINDOW-MODEL-1: app `id`'s own icon file (app.json `icon`, inside its installed version), or None (the app names none, or is
/// not installed). Read at each window's opening, so an update's new icon is followed.
pub fn app_icon_path(paths: &Paths, id: &str) -> Option<std::path::PathBuf> {
    let cur = battalion_host::Current::load(&paths.current_json(id).ok()?).ok()??;
    let vdir = paths.content_dir(id, &cur.version).ok()?;
    let m = Manifest::parse(&std::fs::read_to_string(vdir.join("app.json")).ok()?, &platform_key(), CONTRACT).ok()?;
    m.icon.map(|i| vdir.join(i))
}

/// BOS-ARMORY-APP-1: the folder beside the OS executable that holds the apps the OS carries (`bundled/`, laid down by the MSI).
/// PHONE-ARMORY-1: a device with no install folder (Android) names its own with [`set_bundled_dir`] once, at start.
pub fn bundled_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = BUNDLED_DIR_SET.get() {
        return Some(d.clone());
    }
    Some(std::env::current_exe().ok()?.parent()?.join(battalion_host::armory::BUNDLED_DIR))
}

static BUNDLED_DIR_SET: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// PHONE-ARMORY-1: where this OS keeps the apps it carries, when that is not beside the executable (Android stages them from
/// its build into its home, `battalion_host::armory::stage_carried`). The first call wins.
pub fn set_bundled_dir(dir: std::path::PathBuf) {
    let _ = BUNDLED_DIR_SET.set(dir);
}

pub fn app_id_of_label(label: &str) -> Option<&str> {
    label.strip_prefix(APP_PREFIX)
}

/// First run: install the apps the installer chose (`first-run.json` beside the executable), once.
/// Blocking; call it from a thread. Emits `os://first-run` and, per app, `os://app-state`.
pub fn run_first_run(app: &AppHandle, host: &Host) -> battalion_host::firstrun::Outcome {
    use battalion_host::firstrun::{self as fr, Event, Outcome};
    let emit = |p: serde_json::Value| {
        let _ = app.emit(events::FIRST_RUN, p);
    };
    let mut on_event = |ev| match ev {
        Event::Start(ids) => emit(serde_json::json!({"status": "start", "ids": ids})),
        Event::AppInstalled(id) => {
            emit(serde_json::json!({"status": "installed", "id": id}));
            let _ = app.emit(events::APP_STATE, serde_json::json!({"id": id, "state": "stopped"}));
        }
        Event::Finished(o) => emit(match o {
            Outcome::NothingToDo => serde_json::json!({"status": "nothing"}),
            Outcome::AlreadyDone => serde_json::json!({"status": "already-done"}),
            Outcome::Done(ids) => {
                *host.first_run_notice.lock().unwrap_or_else(|p| p.into_inner()) = ids.clone();
                serde_json::json!({"status": "done", "ids": ids})
            }
            Outcome::Offline { id, reason } => serde_json::json!({"status": "offline", "id": id, "error": reason}),
            Outcome::Failed { id, reason } => serde_json::json!({"status": "failed", "id": id, "error": reason}),
        }),
    };
    match host.first_run_plan {
        Some(text) => fr::run_text(&host.armory, text, &mut on_event),
        None => match fr::plan_path_beside_exe() {
            Some(plan) => fr::run(&host.armory, &plan, &mut on_event),
            None => Outcome::NothingToDo,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An installed page-only app (the fixture `page-app`) in a fresh OS home.
    fn installed() -> (tempfile::TempDir, Paths, Supervisor) {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().join("os"));
        paths.ensure().unwrap();
        let fx = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/page-app");
        let v = paths.content_dir("page-app", "1.0.0").unwrap();
        std::fs::create_dir_all(v.join("ui")).unwrap();
        std::fs::copy(fx.join("app.json"), v.join("app.json")).unwrap();
        std::fs::copy(fx.join("ui/index.html"), v.join("ui/index.html")).unwrap();
        let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
        let cj = paths.current_json("page-app").unwrap();
        std::fs::create_dir_all(cj.parent().unwrap()).unwrap();
        std::fs::write(&cj, serde_json::to_vec(&cur).unwrap()).unwrap();
        let sup = Supervisor::new(paths.clone());
        (d, paths, sup)
    }

    /// AND-3b: served by interception, the page has its own `<id>.bos.localhost` origin and its files, and no server is started.
    #[test]
    fn interception_gives_the_app_its_own_origin_and_no_port() {
        let (_d, paths, sup) = installed();
        let pages = Mutex::new(HashMap::new());
        let p = page_of_on(&paths, &sup, &pages, "page-app", true).unwrap();
        assert_eq!(p.origin, "http://page-app.bos.localhost");
        assert_eq!(p.url, "http://page-app.bos.localhost/ui/index.html");
        let f = p.files.expect("files for the slot");
        assert!(std::path::Path::new(&f.root).join("ui/index.html").is_file());
        assert_eq!(f.page_dir, "ui");
        assert_eq!(f.csp, crate::serve::csp_for(&[], None));
        assert!(pages.lock().unwrap()["page-app"]._server.is_none(), "no page server on this host");
        assert!(!paths.root().join("ui-ports").join("page-app").exists(), "no page port was kept");
        // Asked again, the same page (no server either).
        assert_eq!(page_of_on(&paths, &sup, &pages, "page-app", true).unwrap().origin, p.origin);
    }

    /// AUDIT-FIX-1: install version `version` of a Calendar-like app `cal-app` (a page; `collections` = its manifest's collections
    /// JSON, or none) as the current one, with the Files root pinned to a temp folder (`fs.root` in os.json, never the real home).
    fn install_cal(paths: &Paths, version: &str, collections: Option<&str>) {
        let v = paths.content_dir("cal-app", version).unwrap();
        std::fs::create_dir_all(v.join("ui")).unwrap();
        let coll = collections.map(|c| format!(r#","collections":{c}"#)).unwrap_or_default();
        let json = format!(r#"{{"manifest":1,"id":"cal-app","name":"Calendar","version":"{version}","contract":{{"min":1,"max":1}},"ui":{{"entry":"ui/index.html"}}{coll}}}"#);
        std::fs::write(v.join("app.json"), json).unwrap();
        std::fs::write(v.join("ui/index.html"), "<!doctype html><title>cal</title>").unwrap();
        let cur = battalion_host::Current { version: version.into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
        let cj = paths.current_json("cal-app").unwrap();
        std::fs::create_dir_all(cj.parent().unwrap()).unwrap();
        std::fs::write(&cj, serde_json::to_vec(&cur).unwrap()).unwrap();
    }

    /// AUDIT-FIX-1 (CODE-AUDIT-1 finding 1): Calendar 0.3.1 kept its events in the app store (`crud/events/<id>`, CAL-PHONE-1);
    /// 0.4.0 declares `collections.events`. The first page asked after the update (the one open path: `os_open_app_window` ->
    /// `os://app-open` -> `os_app_page` -> here, the phone slot alike) moves them into Collections before the frame gets its url.
    fn the_update_moves_app_store_events_on_the_open_path(intercept: bool) {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().join("os"));
        paths.ensure().unwrap();
        let files = d.path().join("files");
        std::fs::create_dir_all(&files).unwrap();
        std::fs::write(paths.os_json(), serde_json::to_string(&serde_json::json!({"fs": {"root": files}})).unwrap()).unwrap();
        let sup = Supervisor::new(paths.clone());
        let pages = Mutex::new(HashMap::new());

        install_cal(&paths, "0.3.1", None);
        let store = battalion_host::appstore::AppStore::open(&paths, "cal-app").unwrap();
        store.set("crud/events/e1", serde_json::json!({"id": "e1", "title": "Dentist", "start": "2026-12-10T09:00"})).unwrap();
        store.set("crud/events/e2", serde_json::json!({"id": "e2", "title": "Standup", "start": "2026-12-11T10:00"})).unwrap();
        let old = page_of_on(&paths, &sup, &pages, "cal-app", intercept).unwrap();
        assert!(old.migrated.is_empty(), "0.3.1 declares no collection");
        let records = files.join("Collections").join("events").join("records");
        assert!(!records.exists());

        install_cal(&paths, "0.4.0", Some(r#"{"events":{"title":"Events","access":"readwrite","sync":true}}"#));
        let new = page_of_on(&paths, &sup, &pages, "cal-app", intercept).unwrap();
        assert_eq!(new.version, "0.4.0");
        for id in ["e1", "e2"] {
            let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(records.join(format!("{id}.json"))).unwrap()).unwrap();
            assert_eq!(v["id"], id, "event {id} is in Collections/events after the update");
        }
        assert_eq!(new.migrated, vec![("Events moved".to_string(), "Moved 2 Events from this device into your shared Events. 0 need a pick.".to_string())]);
        assert!(store.get("crud/events/e1").unwrap().is_object(), "the app store keeps its copy");
        // The same page asked again (the frame re-opens): reused, nothing runs twice.
        assert!(page_of_on(&paths, &sup, &pages, "cal-app", intercept).unwrap().migrated.is_empty());
    }

    #[test]
    fn audit_fix_1_phone_slot_open_migrates_app_store_events() {
        the_update_moves_app_store_events_on_the_open_path(true);
    }

    #[test]
    fn audit_fix_1_desktop_frame_open_migrates_app_store_events() {
        the_update_moves_app_store_events_on_the_open_path(false);
    }

    /// The desktop keeps its loopback page server.
    #[test]
    fn the_desktop_keeps_its_page_server() {
        let (_d, paths, sup) = installed();
        let pages = Mutex::new(HashMap::new());
        let p = page_of_on(&paths, &sup, &pages, "page-app", false).unwrap();
        assert!(p.origin.starts_with("http://127.0.0.1:"));
        assert!(p.files.is_none());
        assert!(!PAGES_BY_INTERCEPTION, "this test runs on a desktop");
    }

    /// UR-FIX-3: the shell's sync bus calls for the user it was made for (the signed-in principal): alice's call writes
    /// `users/alice/sync`, the owner's bus writes `<home>/sync` as before, and neither touches the other's.
    #[test]
    fn the_sync_bus_is_the_signed_in_users() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().join("os"));
        paths.ensure().unwrap();
        let alice = battalion_host::UserId::new("alice").unwrap();
        let bus = |user: &battalion_host::UserId| SyncBus { dispatch: None, paths: paths.clone(), user: user.clone() };
        bus(&alice).call("sync.local_change", serde_json::json!({"slug": "notes"})).unwrap();
        assert!(paths.as_user(&alice).sync_dir().join("client.json").is_file());
        assert!(!paths.sync_dir().join("client.json").exists(), "alice's call leaves the owner's sync state alone");
        bus(&battalion_host::UserId::owner()).call("sync.local_change", serde_json::json!({"slug": "notes"})).unwrap();
        assert_eq!(paths.sync_dir(), paths.root().join("sync"));
        assert!(paths.sync_dir().join("client.json").is_file());
    }
}
