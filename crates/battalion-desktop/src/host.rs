// SPDX-License-Identifier: MPL-2.0
//! Host state and the per-app window.

use crate::access::{app_label, APP_PREFIX};
use crate::{events, serve::AppServer};
use battalion_app_api::{Manifest, CONTRACT};
use battalion_host::supervisor::platform_key;
use battalion_host::{Paths, Supervisor};
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WindowEvent};

pub struct Host {
    /// WEB-1: the transport-neutral shell (the OS state the `os_*` commands act on, their table and the OS events). `Host` derefs to
    /// its [`ShellCore`](battalion_host::shell::ShellCore), so `host.paths`, `host.armory`, `host.principal()` read it.
    pub shell: std::sync::Arc<battalion_host::shell::ShellApi>,
    /// One loopback origin per open app window.
    pub servers: Mutex<HashMap<String, AppServer>>,
    /// The page server of each app shown inside the OS window: on the app's one kept port, replaced when the app is updated.
    pub pages: std::sync::Arc<Mutex<HashMap<String, Page>>>,
    /// BOS-30: the newer BattalionOS the last check found, and whether an install runs.
    pub os_update: Mutex<crate::osupdate::OsUpdateState>,
    /// OS-WINDOW-1 (WM-1): the window desk (the window table and its persistence). UNIFY-1: the shell's shared desk
    /// (`ShellCore::windows`), the one its window commands act on.
    pub windows: crate::windows::Windows,
    /// SVC-APP-2: the OS capabilities an app's process part calls (`osUrl`). `None` when it could not start (apps then run without
    /// it) and on a phone (no process parts there).
    pub caps: Option<battalion_host::caps::CapsServer>,
}

impl std::ops::Deref for Host {
    type Target = battalion_host::shell::ShellCore;
    fn deref(&self) -> &battalion_host::shell::ShellCore {
        &self.shell.core
    }
}

/// WEB-1: what the shell table asks of the desktop around it: the sources watcher reads again after a local repo or switch change.
/// WEB-1B: and the desktop's own surfaces (its native windows, tray, Start menu and MSI updater), at the point of each body's
/// sequence where the Tauri command touched them. The bodies run on the blocking pool, so a hook may wait (`block_on`) on the
/// desktop's async window parts. Before setup (no running app) there is nothing of the desktop's to act on.
struct DesktopHooks;

/// The running app and its host, once setup has run.
fn running() -> Option<(&'static AppHandle, tauri::State<'static, Host>)> {
    let app = crate::commands::app_handle()?;
    Some((app, app.try_state::<Host>()?))
}

impl battalion_host::shell::ShellHooks for DesktopHooks {
    /// UNIFY-2: this crate is the desktop program and, linked as a library, the phone app (`cfg(mobile)`, set by tauri-build).
    fn host_kind(&self) -> battalion_host::shell::HostKind {
        if cfg!(mobile) {
            battalion_host::shell::HostKind::Mobile
        } else {
            battalion_host::shell::HostKind::Desktop
        }
    }

    fn sources_changed(&self, why: battalion_host::shell::SourcesChanged) {
        crate::sources::nudge(match why {
            battalion_host::shell::SourcesChanged::Local => crate::sources::Nudge::Local,
            battalion_host::shell::SourcesChanged::Resume => crate::sources::Nudge::Resume,
        });
    }

    fn bring_to_front(&self) {
        #[cfg(not(bos_mobile))]
        if let Some(app) = crate::commands::app_handle() {
            crate::front::bring_main_to_front(app);
        }
    }

    /// The badge on app `id`'s own window: the taskbar button (overlay dot on Windows, the badge label where the OS has one) and
    /// the title. The desktop icon is the shell's: it reads the badge from `os_list_apps`.
    fn paint_badge(&self, id: &str, badge: Option<&str>) {
        let Some(app) = crate::commands::app_handle() else { return };
        let Ok(label) = app_label(id) else { return };
        let Some(w) = app.get_webview_window(&label) else { return };
        let _ = w.set_title(&match badge {
            Some(b) => format!("({b}) {id}"),
            None => id.to_string(),
        });
        crate::commands::paint_window_badge(&w, badge);
    }

    fn app_started(&self, id: &str) {
        let Some((_, host)) = running() else { return };
        crate::commands::restore_native_of(&host, id);
    }

    fn close_app_surfaces(&self, id: &str) -> Result<(), String> {
        let Some((app, host)) = running() else { return Ok(()) };
        crate::commands::close_app_surfaces(app, &host, id)
    }

    /// The window state of the app is the shell's (UNIFY-1: `ShellApi::on_removed` drops it); the tray's list follows.
    fn app_removed(&self, _id: &str) {
        let Some((app, _)) = running() else { return };
        #[cfg(not(bos_mobile))]
        crate::front::refresh_tray_apps(app);
        #[cfg(bos_mobile)]
        let _ = app;
    }

    /// Keep the Start menu in step with the installed apps (one shortcut each; a failure is logged, never an install failure), and
    /// the tray's list.
    fn apps_changed(&self) {
        let Some((app, host)) = running() else { return };
        if let Err(e) = crate::shortcuts::sync(&host.paths, &host.armory) {
            eprintln!("start menu shortcuts: {e}");
        }
        #[cfg(not(bos_mobile))]
        crate::front::refresh_tray_apps(app);
        #[cfg(bos_mobile)]
        let _ = app;
    }

    /// A window of its own (`app-<id>`) is closed and opened again on the new version.
    fn app_updated(&self, u: &battalion_host::armory::Updated) {
        let Some((app, host)) = running() else { return };
        let Ok(label) = app_label(&u.id) else { return };
        let Some(w) = app.get_webview_window(&label) else { return };
        let _ = w.close();
        for _ in 0..50 {
            if app.get_webview_window(&label).is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if let Err(e) = open_app_window(app, &host, &u.id) {
            eprintln!("reopen {} after its update: {e}", u.id);
        }
    }

    /// The tray's Lock item follows the keystore's state.
    fn keystore_changed(&self) {
        #[cfg(not(bos_mobile))]
        if let Some(app) = crate::commands::app_handle() {
            crate::front::refresh_tray_apps(app);
        }
    }

    fn os_update_call(&self, cmd: &str, args: &serde_json::Value) -> Result<serde_json::Value, String> {
        let Some((app, host)) = running() else { return Err("BattalionOS is still starting".into()) };
        tauri::async_runtime::block_on(crate::commands::armory_os_call(app, &host, cmd, args))
    }

    /// UNIFY-WEB-1: "Browser access": the bos-server gateway in this process, over this shell (`crate::browser_access`).
    #[cfg(not(bos_mobile))]
    fn browser_access(&self, api: &battalion_host::shell::ShellApi, op: &str, args: &serde_json::Value) -> Result<serde_json::Value, battalion_host::shell::ShellError> {
        crate::browser_access::global().call(api, op, args)
    }

    // ---- UNIFY-1: the window manager's native side (the state and rules are the shell's) ----

    /// The desktop's screen is the signed-in person's: one desk, moved to them on a sign-in (UR-FIX-2, `Windows::set_paths`).
    fn win_shared_screen(&self) -> bool {
        true
    }

    fn win_device(&self) -> battalion_host::shell::win_calls::Device {
        battalion_host::shell::win_calls::Device::of(crate::commands::OS_WINDOWS)
    }

    /// The main window's own size; what a caller sends is not used (the desktop measures its window).
    fn win_surface(&self, _asked: Option<battalion_app_api::geometry::Surface>) -> battalion_app_api::geometry::Surface {
        crate::commands::app_handle().map_or(battalion_host::shell::DEFAULT_SURFACE, crate::commands::win_surface)
    }

    fn win_place(&self, _app: &str, args: &mut serde_json::Value, saved: Option<&crate::windows::Saved>, surface: &mut battalion_app_api::geometry::Surface) -> Result<Option<String>, String> {
        let Some(app) = crate::commands::app_handle() else { return Ok(None) };
        crate::commands::win_place(app, args, saved, surface)
    }

    fn win_native(&self, wm: &crate::windows::Windows, id: &str, cmd: &str, args: &serde_json::Value, result: &serde_json::Value, before: Option<&crate::windows::Window>, monitor: Option<String>) -> Result<(), String> {
        let Some((app, host)) = running() else { return Ok(()) };
        crate::commands::win_native(app, &host, wm, id, cmd, args, result, before, monitor)
    }

    fn win_closed(&self, w: &crate::windows::Window) {
        if let Some(app) = crate::commands::app_handle() {
            crate::commands::close_native(app, w);
        }
    }

    fn win_list_extra(&self, list: &mut serde_json::Value) {
        if let Some(app) = crate::commands::app_handle() {
            crate::commands::add_memory(app, list);
        }
    }

    // ---- UNIFY-4: the native step of the lock, the sign-in screen, the pickers and the default browser ----

    fn pick(&self, label: &str, what: &battalion_host::shell::Pick) -> Result<Option<String>, battalion_host::shell::ShellError> {
        let Some(app) = crate::commands::app_handle() else { return Err(battalion_host::shell::ShellError::new("not_available", "BattalionOS is still starting")) };
        crate::commands::native_pick(app, label, what)
    }

    fn open_external(&self, url: &str) -> Result<bool, String> {
        let Some(app) = crate::commands::app_handle() else { return Err("BattalionOS is still starting".into()) };
        crate::commands::native_open(app, url).map(|()| true)
    }

    fn show_login(&self, cover: bool) -> Result<(), String> {
        let Some(app) = crate::commands::app_handle() else { return Err("BattalionOS is still starting".into()) };
        crate::commands::open_login_window(app, cover)
    }

    fn login_done(&self) {
        if let Some(app) = crate::commands::app_handle() {
            crate::commands::close_login_window(app);
        }
    }
}

/// The key a module must verify under: the OS update key (a test build's replacement included). Empty when this build has none.
fn os_module_key(paths: &Paths) -> String {
    crate::osupdate::feed().and_then(|f| battalion_host::armory::osupdate::os_key(paths, &f).ok()).unwrap_or_default()
}

/// SVC-APP-2: the desktop's own capabilities, beside the shared ones `battalion_host::shell::boot` starts: `ssh.*` (OS-CAPS-2:
/// transfers tell their app their progress, `ssh.progress`, on the same events) and BOS-TERM-1 `terminal.*` (an app's CLI or TUI in
/// a BattalionOS terminal window, never an outside console). A phone has no process parts, so none.
#[cfg(not(bos_mobile))]
fn desktop_caps() -> Option<battalion_host::shell::boot::ExtraCaps> {
    Some(Box::new(|paths: &Paths, vault: &battalion_host::keyvault::KeyVault, events: &std::sync::Arc<battalion_host::caps::Events>| {
        vec![
            std::sync::Arc::new(crate::ssh_caps::SshCap::new(paths.clone(), vault.clone(), crate::ssh_caps::SshCapSettings::load(paths)).with_events(events.clone())) as std::sync::Arc<dyn battalion_host::caps::Capability>,
            std::sync::Arc::new(crate::terminal_win::capability(paths)),
        ]
    }))
}

#[cfg(bos_mobile)]
fn desktop_caps() -> Option<battalion_host::shell::boot::ExtraCaps> {
    None
}

impl Host {
    /// `os_version`: this build's version (`package_info().version`, the one a release stamps; the crates stay 0.1.0). The
    /// Armory judges each app's `minOs` and APP-COMPAT-1 `engines.battalionos` against it.
    ///
    /// WEB-2: the core starts through `battalion_host::shell::boot`, the one start sequence the server (`bos-server`) shares; the
    /// desktop adds its windows, its own capabilities (`desktop_caps`), its prompters (the sheets of its main window) and its hooks.
    pub fn new(paths: Paths, os_version: &str) -> Host {
        use battalion_host::shell::boot::{boot, Boot, Prompts};
        use std::sync::Arc;
        let prompts = Prompts {
            keystore: Some(Arc::new(|uid: &str, id: &str, reason: Option<String>| crate::commands::keystore_request(uid, id, reason))),
            origin: Some(Arc::new(crate::commands::net_origin_prompt)),
            waker: Some(Arc::new(crate::commands::app_wake)),
            signed_in: Some(Arc::new(crate::commands::signed_in_uid)),
        };
        let booted = boot(
            paths.clone(),
            Boot {
                os_version: os_version.to_string(),
                module_key: os_module_key(&paths),
                trust_os_key: crate::osupdate::feed().map(|f| f.pubkey.clone()),
                serve_caps: !cfg!(bos_mobile),
                extra_caps: desktop_caps(),
                prompts,
                hooks: Box::new(DesktopHooks),
            },
        );
        // WEB-7: the desktop samples only when os.json `telemetry.enabled` says true (a server passes true here).
        booted.shell.telemetry().start(false);
        // UNIFY-1: the window desk is the shell's (its table bodies and the desktop's native engine act on the same one).
        let windows = booted.shell.core.windows.shared();
        Host { shell: booted.shell, windows, servers: Mutex::new(HashMap::new()), pages: Default::default(), os_update: Default::default(), caps: booted.caps }
    }

    /// A host whose first run installs the apps of this plan text (`first-run.json`, compiled in).
    pub fn with_first_run_plan(self, plan: &'static str) -> Host {
        let _ = self.shell.core.first_run_plan.set(plan);
        self
    }
}

/// MOD-SYNC-1: the shell's way to the `sync.` module (WEB-1: in `battalion_host::shell` with the commands that use it).
pub use battalion_host::shell::SyncBus;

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
pub const PAGES_BY_INTERCEPTION: bool = cfg!(bos_mobile);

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

// WEB-5: `migrate_collections` moved to `battalion_host::shell::manifest` (bos-server's app open runs it too).
pub use battalion_host::shell::manifest::migrate_collections;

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

// WEB-1: the installed-manifest readers (`permissions_of`, `manifest_of`, `permissions_and_name`) moved to
// `battalion_host::shell::manifest` with the shell commands that use them; the desktop's callers keep these paths.
pub use battalion_host::shell::manifest::{installed, manifest_in, manifest_of, permissions_and_name, permissions_of};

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

/// BOS-ARMORY-APP-1 / PHONE-ARMORY-1: the folder of the apps the OS carries (WEB-1B: in `battalion_host::shell` with Repair).
pub use battalion_host::shell::{bundled_dir, set_bundled_dir};

pub fn app_id_of_label(label: &str) -> Option<&str> {
    label.strip_prefix(APP_PREFIX)
}

/// First run: install the apps the installer chose (`first-run.json` beside the executable), once. Blocking; call it from a
/// thread. Emits `os://first-run` and, per app, `os://app-state` (WEB-1B: `ShellApi::run_first_run`, shell events).
pub fn run_first_run(_app: &AppHandle, host: &Host) -> battalion_host::firstrun::Outcome {
    host.shell.run_first_run(&host.shell.signed_in_uid())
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
}
