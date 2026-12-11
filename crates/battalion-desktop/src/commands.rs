// SPDX-License-Identifier: MPL-2.0
//! The os_* commands. Every one is async (a blocking call goes through spawn_blocking), and every one
//! checks the calling window's label (from the runtime, not from the arguments) before it acts.

use crate::access::{authorize_app, authorize_self, authorize_shell, caller_of, Caller};
use crate::host::Host;
use battalion_host::armory::{info::catalog_icon, ArmoryError, RemoveOptions, UpdateOptions};
use battalion_host::supervisor::AppStatus;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow};

type R<T> = Result<T, String>;

fn status_json(s: &AppStatus) -> Value {
    json!({"id": s.id, "state": s.state, "pid": s.pid, "url": s.url, "paused": s.paused, "restarts": s.restarts, "lastError": s.last_error})
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())
}

/// BOS-LAYOUT-1: how far (logical px: top, right, bottom, left) a window reaches past its monitor's work area. An undecorated window
/// on Windows keeps its resize frame, so maximized it covers the work area grown by that frame on every side (and the BOS taskbar at
/// the bottom lands off screen or under the Windows taskbar); the shell pads itself by this. Zero when the window is inside.
pub fn work_area_inset(win: (i32, i32, u32, u32), area: (i32, i32, u32, u32), scale: f64) -> [f64; 4] {
    let (wx, wy, ww, wh) = (win.0 as i64, win.1 as i64, win.2 as i64, win.3 as i64);
    let (ax, ay, aw, ah) = (area.0 as i64, area.1 as i64, area.2 as i64, area.3 as i64);
    let s = if scale > 0.0 { scale } else { 1.0 };
    let px = |d: i64| (d.max(0) as f64) / s;
    [px(ay - wy), px((wx + ww) - (ax + aw)), px((wy + wh) - (ay + ah)), px(ax - wx)]
}

/// BOS-LAYOUT-1: the OS window's overflow past the work area (see `work_area_inset`); all zero while it is not maximized.
/// BOS-TASKBAR-GAP-1: measured on the CLIENT area (`inner_*`), the part the page draws in. The outer rect of a maximized undecorated
/// window still reaches 8 px past the work area on every side, but tao already fits its client area to the work area
/// (WM_NCCALCSIZE), so measuring the outer rect padded the shell by a frame that is not there: an empty strip under the taskbar.
#[tauri::command]
pub async fn os_main_inset(window: WebviewWindow) -> R<Value> {
    authorize_shell(window.label(), "os_main_inset").map_err(|e| e.to_string())?;
    let zero = json!({"top": 0, "right": 0, "bottom": 0, "left": 0});
    if !window.is_maximized().unwrap_or(false) {
        return Ok(zero);
    }
    let (Ok(pos), Ok(size), Ok(Some(mon))) = (window.inner_position(), window.inner_size(), window.current_monitor()) else { return Ok(zero) };
    let wa = mon.work_area();
    let [t, r, b, l] = work_area_inset((pos.x, pos.y, size.width, size.height), (wa.position.x, wa.position.y, wa.size.width, wa.size.height), mon.scale_factor());
    Ok(json!({"top": t, "right": r, "bottom": b, "left": l}))
}

#[cfg(test)]
mod work_area_tests {
    use super::work_area_inset;
    #[test]
    fn a_maximized_undecorated_window_overflows_by_its_frame() {
        // 1920x1080 monitor, 48 px Windows taskbar, 8 px frame each side at 100 %.
        assert_eq!(work_area_inset((-8, -8, 1936, 1048), (0, 0, 1920, 1032), 1.0), [8.0, 8.0, 8.0, 8.0]);
        // 150 %: physical 12 px is 8 logical px.
        assert_eq!(work_area_inset((-12, -12, 2904, 1572), (0, 0, 2880, 1548), 1.5), [8.0, 8.0, 8.0, 8.0]);
    }
    #[test]
    fn a_maximized_client_fitted_to_the_work_area_needs_none() {
        // BOS-TASKBAR-GAP-1, measured in the dev OS (1920x1080, 48 px Windows taskbar, 100 %): maximized, the outer rect is
        // (-8, -8, 1936, 1048) but the client area is exactly the work area. Padding by the outer overflow left an 8 px strip under
        // the BOS taskbar (and on the other sides); the client rect gives none.
        assert_eq!(work_area_inset((0, 0, 1920, 1032), (0, 0, 1920, 1032), 1.0), [0.0; 4]);
        // 125 % and 150 %, a second monitor to the right: same.
        assert_eq!(work_area_inset((1920, 0, 3200, 1740), (1920, 0, 3200, 1740), 1.25), [0.0; 4]);
        assert_eq!(work_area_inset((-2880, 0, 2880, 1548), (-2880, 0, 2880, 1548), 1.5), [0.0; 4]);
        // A client that does overflow (a runtime that does not fit it) is still padded, so the taskbar is never cut off.
        assert_eq!(work_area_inset((0, 0, 1920, 1080), (0, 0, 1920, 1032), 1.0), [0.0, 0.0, 48.0, 0.0]);
    }
    #[test]
    fn a_window_inside_the_work_area_needs_none() {
        assert_eq!(work_area_inset((100, 100, 800, 600), (0, 0, 1920, 1032), 1.0), [0.0; 4]);
    }
}

#[tauri::command]
pub async fn os_window_info(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    let label = window.label().to_string();
    let app = match caller_of(&label).map_err(|e| e.to_string())? {
        Caller::App(id) => Value::String(id),
        _ => Value::Null,
    };
    // `dev` is true only in a developer build (BOS-31): the shell shows a "dev" mark. `platform` (AND-UI-1) picks the shell's layout:
    // a phone (android, ios) has no window buttons and opens with one tap.
    // `groupWindows` (WM-3): the setting `bos.taskbar.groupWindows` the shell's taskbar follows.
    let group_windows = crate::windows::taskbar_group_windows(&host.paths);
    Ok(json!({"label": label, "app": app, "dev": battalion_host::dev::ENABLED, "platform": std::env::consts::OS, "groupWindows": group_windows}))
}

#[tauri::command]
pub async fn os_list_apps(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_list_apps").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_list_apps").map_err(|e| e.to_string())?;
    list_apps(&app, &host).await
}

/// BOS-ARMORY-APP-1: the body of `os_list_apps`, shared with the Armory app's `os_armory_list`. `manager`: the app holds
/// `armory.manage` (signed by the OS key): the shell's "Open Armory" opens it and its icon carries the update mark.
pub(crate) async fn list_apps(app: &AppHandle, host: &Host) -> R<Value> {
    let a = host.armory.clone();
    let who = host.principal();
    let list = blocking(move || a.installed_for(&who).map(|l| l.into_iter().map(|x| { let p = a.personal_app(&x.id); let m = a.holds_privileged(&x.id, battalion_app_api::manifest::PERM_ARMORY_MANAGE); let pc = m && a.holds_privileged(&x.id, battalion_app_api::manifest::PERM_ARMORY_PC); (x, p, m, pc) }).collect::<Vec<_>>())).await?.map_err(|e| e.to_string())?;
    // A badge belongs to a running app: one whose app is no longer running is dropped here.
    let badge_of = |a: &battalion_host::armory::InstalledApp| {
        if a.state == "running" {
            host.badges.get(&a.id)
        } else {
            if host.badges.set(&a.id, None) {
                paint_badge(app, &a.id, None);
            }
            None
        }
    };
    Ok(json!(list
        .iter()
        .map(|(a, p, m, pc)| json!({"manager": m, "armoryPc": pc, "id": a.id, "version": a.version, "state": a.state, "channel": a.channel, "name": a.name, "icon": a.icon, "available": a.available, "previous": a.previous, "pendingUpdate": a.pending_update, "channels": a.channels, "channelVersion": a.channel_version, "local": folder_of(a), "personal": p.as_ref().map(|p| json!({"agent": p.agent, "repo": p.repo})), "badge": badge_of(a),
            // APP-COMPAT-1: the installed version's compatibility, what a newer version needs, and where it came from.
            "compat": a.compat, "needs": a.needs, "origin": a.origin, "toolOnly": a.tool_only}))
        .collect::<Vec<_>>()))
}

#[tauri::command]
pub async fn os_app_status(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    crate::access::authorize_app_read(window.label(), &id).map_err(|e| e.to_string())?;
    let sup = host.sup.clone();
    let s = blocking(move || sup.status(&id)).await?.map_err(|e| e.to_string())?;
    Ok(status_json(&s))
}

#[tauri::command]
pub async fn os_app_health(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    crate::access::authorize_app_read(window.label(), &id).map_err(|e| e.to_string())?;
    let sup = host.sup.clone();
    let h = blocking(move || sup.health(&id)).await?.map_err(|e| e.to_string())?;
    Ok(json!(format!("{h:?}")))
}

#[tauri::command]
pub async fn os_start_app(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_start_app").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_start_app").map_err(|e| e.to_string())?;
    let (a0, who, vid) = (host.armory.clone(), host.principal(), id.clone());
    blocking(move || a0.ensure_visible(&vid, &who)).await?.map_err(|e| e.to_string())?; // UR-5B: another user's private app
    // UPDATE-LIVE-1: an update "Later" was chosen for is applied before the app starts (the app is not running: nothing waits).
    let (a, pid) = (host.armory.clone(), id.clone());
    if let Ok(Ok(Some(u))) = blocking(move || a.apply_pending(&pid)).await {
        updated(&app, &host, &u).await;
    }
    let sup = host.sup.clone();
    let id2 = id.clone();
    let s = blocking(move || sup.start(&id)).await?.map_err(|e| e.to_string())?;
    restore_native_of(&app, &host, &id2).await;
    Ok(status_json(&s))
}

#[tauri::command]
pub async fn os_stop_app(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_stop_app").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_stop_app").map_err(|e| e.to_string())?;
    Ok(status_json(&stop_app(&app, &host, &id).await?))
}

/// Stop app `id` the normal way (its `stop`, the timeout, then its job), clear its badge, close its windows and drop its file watches.
async fn stop_app(app: &AppHandle, host: &Host, id: &str) -> R<AppStatus> {
    let sup = host.sup.clone();
    let id2 = id.to_string();
    let s = blocking(move || sup.stop(&id2)).await?.map_err(|e| e.to_string())?;
    if host.badges.set(id, None) {
        paint_badge(app, id, None);
    }
    close_native_of(app, host, id).await;
    // FS-API-2: a stopped app keeps no file watches.
    drop_fs_watches(id);
    Ok(s)
}

/// BOS-EXIT-TASKBAR-2 (owner: "minimize keeps it in the taskbar, exit removes it from the task bar and its processes until it reopens
/// again"): the app's main window was closed (its X, the taskbar, a native window's own close), so the app exits: it stops and its
/// button goes. Minimize never comes here. Runs on its own task: a close answers at once while the app takes its stop timeout.
pub(crate) fn exit_app(app: &AppHandle, id: &str) {
    let (app, id) = (app.clone(), id.to_string());
    tauri::async_runtime::spawn(async move {
        let host = app.state::<Host>();
        match stop_app(&app, &host, &id).await {
            Ok(s) => {
                let _ = app.emit(crate::events::APP_STATE, json!({"id": id, "state": s.state}));
            }
            Err(e) => eprintln!("exit {id}: {e}"),
        }
    });
}

/// Open app `id` inside the OS window (it fills the app area above the taskbar). The window of an app of its own is not opened
/// now; the shell opens the view when it hears `os://app-open`. The app must be installed and have a page. Nothing is started here:
/// the shell starts a stopped app first and shows its state while the frame waits.
#[tauri::command]
pub async fn os_open_app_window(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<()> {
    authorize_shell(window.label(), "os_open_app_window").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_open_app_window").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    let id2 = id.clone();
    blocking(move || crate::host::page_exists(&paths, &id2)).await??;
    // BOS-BG-1: the desktop runs in the background (no window): build it again; its shell opens the app from the open request.
    #[cfg(not(target_os = "android"))]
    if app.get_webview_window(crate::access::MAIN).is_none() {
        *host.open_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(id);
        crate::front::bring_main_to_front(&app);
        return Ok(());
    }
    if let Some(main) = app.get_webview_window(crate::access::MAIN) {
        #[cfg(desktop)]
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
    app.emit(crate::events::APP_OPEN, &id).map_err(|e| e.to_string())
}

/// The page of app `id` for a frame in the OS window: `{id, version, origin, url}`. The origin is the app's one kept page origin.
#[tauri::command]
pub async fn os_app_page(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_app_page").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_app_page").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let (paths, sup, pages) = (host.user_paths(), host.sup.clone(), host.pages.clone());
    // AUDIT-FIX-1: page_of runs the COLL-SYNC-8 migration before the frame gets the url (desktop frame and phone slot alike).
    let r = blocking(move || crate::host::page_of(&paths, &sup, &pages, &id)).await??;
    crate::host::emit_migration_notices(&app, &r.migrated);
    let mut v = json!({"id": r.id, "version": r.version, "origin": r.origin, "url": r.url});
    if let Some(f) = r.files {
        v["files"] = json!({"root": f.root, "pageDir": f.page_dir, "csp": f.csp});
    }
    Ok(v)
}

/// The badge of the app whose frame sent the message. The shell names the app from the frame (never from the message); an app
/// window sets its own badge with `os_badge`. Main only.
#[tauri::command]
pub async fn os_frame_badge(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, count: Option<u64>, text: Option<String>) -> R<()> {
    authorize_shell(window.label(), "os_frame_badge").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let badge = crate::badge::parse(count, text.as_deref())?;
    if host.badges.set(&id, badge.clone()) {
        paint_badge(&app, &id, badge.as_deref());
    }
    Ok(())
}

/// BOS-25: the native calls of an app's page in a frame. The shell asks for the app of the frame that sent the message (never from
/// the message); WINDOW-MODEL-2: a native window `win-<app>-<n>` asks for its own app only (`access::authorize_frame`), and each checks the one manifest permission of its kind in the app's installed manifest.
/// Labels of sign-in windows that a second `os_frame_login_open` is replacing: their end is not reported as a close.
static REPLACING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

async fn allowed(host: &State<'_, Host>, id: &str, cmd: &'static str) -> R<()> {
    crate::access::app_label(id).map_err(|e| e.to_string())?;
    let (paths, id2) = (host.paths.clone(), id.to_string());
    let perms = blocking(move || crate::host::permissions_of(&paths, &id2)).await??;
    crate::frame_calls::require(id, &perms, cmd)
}

/// Choose a folder for the app of the frame (`os_pick_folder`): the path, or null when cancelled. Needs `files.user`.
#[tauri::command]
pub async fn os_frame_pick_folder(window: WebviewWindow, host: State<'_, Host>, id: String, title: Option<String>) -> R<Option<String>> {
    crate::access::authorize_frame(window.label(), "os_frame_pick_folder", &id).map_err(|e| e.to_string())?;
    allowed(&host, &id, crate::frame_calls::PICK_FOLDER).await?;
    let title = crate::frame_calls::dialog_title(title.as_deref(), "Choose a folder");
    let w = window.clone();
    // AND-1: no native file dialog on Android yet (a later step uses the system picker).
    #[cfg(target_os = "android")]
    {
        let _ = (title, w);
        Err("choosing a file is not available on this device yet [not_available]".into())
    }
    #[cfg(not(target_os = "android"))]
    {
        let picked = blocking(move || rfd::FileDialog::new().set_title(title).set_parent(&w).pick_folder()).await?;
        Ok(picked.map(|p| p.to_string_lossy().into_owned()))
    }
}

/// Choose one file for the app of the frame (`os_pick_file`): the path, or null when cancelled. Needs `files.user`.
#[tauri::command]
pub async fn os_frame_pick_file(window: WebviewWindow, host: State<'_, Host>, id: String, title: Option<String>) -> R<Option<String>> {
    crate::access::authorize_frame(window.label(), "os_frame_pick_file", &id).map_err(|e| e.to_string())?;
    allowed(&host, &id, crate::frame_calls::PICK_FILE).await?;
    let title = crate::frame_calls::dialog_title(title.as_deref(), "Choose a file");
    let w = window.clone();
    // AND-1: no native file dialog on Android yet (a later step uses the system picker).
    #[cfg(target_os = "android")]
    {
        let _ = (title, w);
        Err("choosing a file is not available on this device yet [not_available]".into())
    }
    #[cfg(not(target_os = "android"))]
    {
        let picked = blocking(move || rfd::FileDialog::new().set_title(title).set_parent(&w).pick_file()).await?;
        Ok(picked.map(|p| p.to_string_lossy().into_owned()))
    }
}

/// Open a link in the system browser for the app of the frame (`os_open_external`). http, https and mailto only. Needs `network`.
#[tauri::command]
pub async fn os_frame_open_external(window: WebviewWindow, host: State<'_, Host>, id: String, url: String) -> R<()> {
    crate::access::authorize_frame(window.label(), "os_frame_open_external", &id).map_err(|e| e.to_string())?;
    allowed(&host, &id, crate::frame_calls::OPEN_EXTERNAL).await?;
    let url = crate::frame_calls::external_link(&url)?;
    blocking(move || open::that_detached(url).map_err(|e| e.to_string())).await?
}

/// Show a desktop notice for the app of the frame (`os_notify` on the desktop). OS-NOTIFY-1 ("It is an OS"): the notice shows
/// inside BattalionOS, never as a host OS toast: the host tells the shell `os://os-notice` `{id, app, title, text, tag, route}`
/// and the shell draws a toast on its desktop and keeps it in the tray's notice list. `args` is the page's (`title`, `text?`,
/// `tag?`, `route?`; a repeat with the same tag replaces the shown one). A click is `os_notice_click`. Needs `notifications`; at
/// most `NOTIFY_PER_MINUTE` a minute per app.
#[tauri::command]
pub async fn os_frame_notify(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<()> {
    crate::access::authorize_frame(window.label(), "os_frame_notify", &id).map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let (paths, id2) = (host.paths.clone(), id.clone());
    let (perms, name) = blocking(move || crate::host::permissions_and_name(&paths, &id2)).await??;
    crate::frame_calls::require(&id, &perms, crate::frame_calls::NOTIFY)?;
    let n = crate::frame_calls::notice(&args.unwrap_or(Value::Null))?;
    #[cfg(target_os = "android")]
    {
        let _ = (app, name, n);
        Err("a phone notice is the app slot's own (os_frame_phone_call)".into())
    }
    #[cfg(not(target_os = "android"))]
    {
        crate::frame_calls::take_notice(&id)?;
        // PUSH-1: the same notice is queued for the paired phones ("Send notifications to my phone"; nothing when off).
        let (pc, phone) = (host.pc_repo.clone(), phone_notice(&id, &name, &n));
        let _ = blocking(move || pc.notify(&phone)).await;
        // To the shell only: another app's window never hears this app's notice.
        app.emit_to("main", crate::events::OS_NOTICE, os_notice(&id, &name, &n)).map_err(|e| e.to_string())
    }
}

/// OS-NOTIFY-1: the payload of `os://os-notice`, the in-OS notice the shell draws (`app` is the app's name, its id when unnamed).
pub fn os_notice(id: &str, name: &str, n: &crate::frame_calls::Notice) -> Value {
    let app = if name.trim().is_empty() { id } else { name };
    json!({"id": id, "app": app, "title": n.title, "text": n.text, "tag": n.tag, "route": n.route})
}

/// OS-NOTIFY-1: the person clicked an in-OS notice of app `id` (its toast or its row in the tray list). As a click on the old
/// host toast: BattalionOS comes to the front, the app opens (`os://app-open`) and `os://frame-notify-click` `{id, tag, route}`
/// tells that app's frame (`os_notify_click`, in the main window or the app's native window). The shell only.
#[tauri::command]
pub async fn os_notice_click(window: WebviewWindow, app: AppHandle, id: String, tag: Option<String>, route: Option<String>) -> R<()> {
    authorize_shell(window.label(), "os_notice_click").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "android"))]
    crate::front::bring_main_to_front(&app);
    let _ = app.emit(crate::events::APP_OPEN, id.as_str());
    app.emit(crate::events::FRAME_NOTIFY_CLICK, json!({"id": id, "tag": tag, "route": route})).map_err(|e| e.to_string())
}

/// PUSH-1: an app's desktop notice as the phone gets it: the app's name before the title, a tap opens the app (`app:<id>`,
/// with the app's own tag and route after it), and a repeat with the app's tag replaces the pending one.
pub fn phone_notice(id: &str, name: &str, n: &crate::frame_calls::Notice) -> battalion_host::armory::pcrepo::notices::NewNotice {
    battalion_host::armory::pcrepo::notices::NewNotice {
        kind: battalion_host::armory::pcrepo::notices::KIND_APP.into(),
        title: if name.trim().is_empty() { n.title.clone() } else { format!("{name}: {}", n.title) },
        text: n.text.clone(),
        tag: n.tag.as_ref().map(|t| format!("app-{id}-{t}")),
        route: Some(match &n.route {
            Some(r) => format!("app:{id}#{r}"),
            None => format!("app:{id}"),
        }),
    }
}

/// FS-API-1: every app's file watches; one poller thread looks at them every `fs.watchPollMs` while any exist.
static FS_WATCHES: std::sync::Mutex<Option<battalion_host::fs::Watches>> = std::sync::Mutex::new(None);
static FS_POLLER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn fs_poller(app: AppHandle) {
    if FS_POLLER.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || loop {
        // UR-FIX-2: the signed-in user's Files root, looked up each round (a switch moves the watches with the person).
        let fs = battalion_host::fs::open_for(&app.state::<Host>().user_paths());
        let wait = fs.as_ref().map(|f| f.settings.watch_poll_ms).unwrap_or(1000).max(50);
        std::thread::sleep(std::time::Duration::from_millis(wait));
        let Ok(fs) = fs else { continue };
        let changes = FS_WATCHES.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).poll(&fs);
        for (id, watch, c) in changes {
            let _ = app.emit(crate::events::FRAME_FS_CHANGED, json!({"id": id, "watch": watch, "path": c["path"], "change": c["change"]}));
        }
    });
}

/// COLL-SYNC-6: what an app that declares no collection is told on a phone.
const PHONE_FS_REFUSAL: &str = "files are not available on this device yet [permission]";

/// COLL-SYNC-6: true on the phone (Android), where a page's file calls reach `Collections/<slug>/` of its declared slugs only.
fn phone_scope_only() -> bool {
    cfg!(target_os = "android")
}

/// FS-API-1: a file call of an app's page in a frame (`os_fs_list`, `os_fs_stat`, `os_fs_read`, `os_fs_watch`, `os_fs_unwatch`;
/// FS-API-2 adds `os_fs_write`, `os_fs_mkdir`, `os_fs_rename`, `os_fs_copy`, `os_fs_trash`, `os_fs_delete`, needing `files.write`),
/// under the OS root only (`battalion-host::fs` resolves and checks every path). Needs `files.read` in the installed manifest. A
/// watch's changes go to the shell as `os://frame-fs-changed` `{id, watch, path, change}`, for that app's frame only. Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_fs(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    crate::access::authorize_frame(window.label(), "os_frame_fs", &id).map_err(|e| e.to_string())?;
    let cmd = battalion_host::fs::COMMANDS.iter().chain(battalion_host::fs::WRITE_COMMANDS).find(|c| **c == cmd).copied().ok_or_else(|| format!("'{cmd}' is not a file call [bad_args]"))?;
    let args = args.unwrap_or(Value::Null);
    // OPEN-WITH-1: a file handed to this app by "open with" may be read and stat'ed on its one-file grant, without files.read.
    // COLL-SYNC-6: on a phone a page's file calls are only its declared collections (never the whole phone root, whatever
    // `files.read` says); the permission and the open-with grant do not widen it. An app that declares none is "not available".
    let denied = if phone_scope_only() { Some(PHONE_FS_REFUSAL.to_string()) } else { allowed(&host, &id, cmd).await.err() };
    if let Some(e) = denied {
        if phone_scope_only() || !OPENS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).grant_allows(&id, cmd, &args) {
            // COLL-SYNC-2: without the whole-root permission, an app still has its declared collections.
            let (paths, id2, args2) = (host.user_paths(), id.clone(), args.clone());
            blocking(move || -> R<()> {
                let declared = crate::host::manifest_of(&paths, &id2)?.collections;
                if declared.is_empty() {
                    return Err(e);
                }
                let fs = battalion_host::fs::open_for(&paths).map_err(|e| format!("{e} [{}]", e.code()))?;
                crate::frame_calls::collection_call(&id2, &declared, &fs, cmd, &args2)
            })
            .await??;
        }
    }
    let paths = host.user_paths();
    {
        // FS-REMOTE-2: `os_fs_roots`, and a call that names a remote root (`args.root`), go to `battalion-host::roots`; the
        // host holds the token and the page sees only the answer. No `root` (or "local") is the code below, unchanged.
        let roots = battalion_host::roots::Roots::load(&paths);
        if cmd == battalion_host::fs::ROOTS {
            return Ok(roots.list());
        }
        let rerr = |e: battalion_host::roots::RootError| e.to_string();
        // FS-REMOTE-3: os_fs_cancel stops this app's cross-root job; a copy or rename with a `toRoot` other than its root is
        // done by the host between the two roots. The same root (or no `toRoot`) is the root's own call, unchanged.
        if cmd == battalion_host::fs::CANCEL {
            return cancel_job(&id, &args);
        }
        let mut args = args;
        if battalion_host::xfer::is_move(cmd).is_some() {
            if let Some(to_root) = args.get("toRoot").cloned() {
                let root_id = |v: Option<&Value>| match v {
                    None | Some(Value::Null) => Some(battalion_host::roots::LOCAL.to_string()),
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => None,
                };
                roots.target(&json!({"root": to_root})).map_err(rerr)?;
                let (a, b) = (root_id(args.get("root")), root_id(Some(&to_root)));
                if a != b {
                    return cross_root(app, paths, roots, id, cmd, args).await;
                }
                if let Some(o) = args.as_object_mut() {
                    o.remove("toRoot");
                }
            }
        }
        if let battalion_host::roots::Target::Remote(_) = roots.target(&args).map_err(rerr)? {
            return remote_fs(app, paths, roots, id, cmd, args).await;
        }
        // A remote watch id passed to os_fs_unwatch without its root still ends that watch.
        if cmd == battalion_host::fs::UNWATCH {
            if let Some(w) = args.get("watch").and_then(Value::as_str) {
                if remote_unwatch(&id, w) {
                    return Ok(Value::Null);
                }
            }
        }
        // COLL-SYNC-12: on the phone, a change inside a collection is marked for its debounced round (`sync.run_due`).
        let touched = if phone_scope_only() { crate::frame_calls::changed_collections(cmd, &args) } else { Vec::new() };
        let out = blocking(move || -> R<Value> {
            use battalion_host::fs::{UNWATCH, WATCH};
            let err = |e: battalion_host::fs::FsError| format!("{e} [{}]", e.code());
            let fs = battalion_host::fs::open_for(&paths).map_err(err)?;
            let mut ws = FS_WATCHES.lock().unwrap_or_else(|p| p.into_inner());
            let ws = ws.get_or_insert_with(Default::default);
            match cmd {
                WATCH => {
                    let path = args.get("path").and_then(Value::as_str).unwrap_or("");
                    let w = ws.add(&fs, &id, path).map_err(err)?;
                    Ok(json!({"watch": w}))
                }
                UNWATCH => {
                    let w = args.get("watch").and_then(Value::as_str).ok_or("os_fs_unwatch needs a watch [bad_args]")?;
                    ws.remove(&id, w).map_err(err)?;
                    Ok(Value::Null)
                }
                _ => fs.call(cmd, &args).map_err(err),
            }
        })
        .await??;
        // MOD-SYNC-1: marked through the `sync.` module (`sync.local_change`), not the engine.
        // Off the async thread: a call that arrives during a swap of the module waits (queued) for it.
        if !touched.is_empty() {
            let bus = host.sync_bus();
            tauri::async_runtime::spawn_blocking(move || {
                for slug in &touched {
                    let _ = bus.call("sync.local_change", json!({"slug": slug}));
                }
            });
        }
        if cmd == battalion_host::fs::WATCH {
            fs_poller(app);
        }
        Ok(out)
    }
}

/// FS-REMOTE-2: every app's open remote watches: app id -> [(watch id, stream)]. Dropping one ends its stream.
static REMOTE_WATCHES: std::sync::Mutex<Option<std::collections::HashMap<String, Vec<(String, battalion_host::roots::RemoteWatch)>>>> = std::sync::Mutex::new(None);
static REMOTE_WATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// FS-REMOTE-2: end app `id`'s remote watch `w`; false when it has none of that id.
fn remote_unwatch(id: &str, w: &str) -> bool {
    let mut m = REMOTE_WATCHES.lock().unwrap_or_else(|p| p.into_inner());
    let Some(list) = m.get_or_insert_with(Default::default).get_mut(id) else { return false };
    let before = list.len();
    list.retain(|(wid, _)| wid != w);
    before != list.len()
}

/// FS-REMOTE-2: a file call of app `id` on a remote root (`args.root` names one of `roots`). The call is made by the host,
/// with the token it reads; the page gets the answer or the same `<text> [<code>]` refusal. A watch's changes come as the
/// same `os://frame-fs-changed` event, with `root`. At most `fs.watchMax` remote watches an app.
async fn remote_fs(app: AppHandle, paths: battalion_host::Paths, roots: battalion_host::roots::Roots, id: String, cmd: &'static str, args: Value) -> R<Value> {
    use battalion_host::fs::{UNWATCH, WATCH};
    use battalion_host::roots::Target;
    blocking(move || -> R<Value> {
        let Ok(Target::Remote(r)) = roots.target(&args) else { return Err("no such root [no_root]".into()) };
        match cmd {
            WATCH => {
                let max = battalion_host::fs::Settings::load(&paths).watch_max;
                let held = REMOTE_WATCHES.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).get(&id).map_or(0, Vec::len);
                if held >= max {
                    let e = battalion_host::fs::FsError::TooManyWatches(max);
                    return Err(format!("{e} [{}]", e.code()));
                }
                let wid = format!("r{}", REMOTE_WATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
                let path = args.get("path").and_then(Value::as_str).unwrap_or("").to_string();
                let (a, app_id, w2, root) = (app.clone(), id.clone(), wid.clone(), r.id.clone());
                let stream = r
                    .watch(&path, move |c| {
                        let _ = a.emit(crate::events::FRAME_FS_CHANGED, json!({"id": app_id, "watch": w2, "root": root, "path": c["path"], "change": c["change"]}));
                    })
                    .map_err(|e| e.to_string())?;
                REMOTE_WATCHES.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).entry(id).or_default().push((wid.clone(), stream));
                Ok(json!({"watch": wid}))
            }
            UNWATCH => {
                let w = args.get("watch").and_then(Value::as_str).ok_or("os_fs_unwatch needs a watch [bad_args]")?;
                if remote_unwatch(&id, w) {
                    Ok(Value::Null)
                } else {
                    let e = battalion_host::fs::FsError::NoSuchWatch;
                    Err(format!("{e} [{}]", e.code()))
                }
            }
            _ => r.call(cmd, &args).map_err(|e| e.to_string()),
        }
    })
    .await?
}

/// FS-REMOTE-3: every app's running cross-root jobs that have a page-given `job` id: (app id, job) -> its cancel flag.
static XFER_JOBS: std::sync::Mutex<Option<std::collections::HashMap<(String, String), std::sync::Arc<std::sync::atomic::AtomicBool>>>> = std::sync::Mutex::new(None);
/// FS-REMOTE-3: the longest `job` id a page may give.
const XFER_JOB_MAX_CHARS: usize = 64;
/// FS-REMOTE-3: the least time between two progress events of one job (the last one is always sent).
const XFER_PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// FS-REMOTE-3: `os_fs_cancel {job}`: stop app `id`'s running job; its own call then fails with `cancelled`.
fn cancel_job(id: &str, args: &Value) -> R<Value> {
    let job = args.get("job").and_then(Value::as_str).ok_or("os_fs_cancel needs a job [bad_args]")?;
    let m = XFER_JOBS.lock().unwrap_or_else(|p| p.into_inner());
    match m.as_ref().and_then(|m| m.get(&(id.to_string(), job.to_string()))) {
        Some(flag) => {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(Value::Null)
        }
        None => Err("no such job [bad_args]".into()),
    }
}

/// FS-REMOTE-3: `os_fs_copy` / `os_fs_rename` from `root` to another `toRoot`, done by the host in chunks (battalion-host::xfer).
/// With a `job` id the page gets `os_fs_progress` events (on the fs event channel) and may `os_fs_cancel` it.
async fn cross_root(app: AppHandle, paths: battalion_host::Paths, roots: battalion_host::roots::Roots, id: String, cmd: &'static str, args: Value) -> R<Value> {
    use battalion_host::roots::Target;
    use battalion_host::xfer::{transfer, End, Limits, LocalEnd};
    let mv = battalion_host::xfer::is_move(cmd).unwrap_or(false);
    let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("{k} must be a string [bad_args]"));
    let (from, to) = (s("from")?, s("to")?);
    let job = match args.get("job") {
        None | Some(Value::Null) => None,
        Some(Value::String(j)) if !j.is_empty() && j.chars().count() <= XFER_JOB_MAX_CHARS => Some(j.clone()),
        Some(_) => return Err(format!("job must be a string of 1 to {XFER_JOB_MAX_CHARS} characters [bad_args]")),
    };
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Some(j) = &job {
        let mut m = XFER_JOBS.lock().unwrap_or_else(|p| p.into_inner());
        let m = m.get_or_insert_with(Default::default);
        if m.contains_key(&(id.clone(), j.clone())) {
            return Err(format!("job '{j}' is already running [bad_args]"));
        }
        m.insert((id.clone(), j.clone()), cancel.clone());
    }
    let key = job.clone().map(|j| (id.clone(), j));
    let out = blocking(move || -> R<Value> {
        let settings = battalion_host::fs::Settings::load(&paths);
        let local = battalion_host::fs::open_for(&paths).map_err(|e| format!("{e} [{}]", e.code()))?;
        let le = LocalEnd(&local);
        let end = |v: Value| -> R<&dyn End> {
            Ok(match roots.target(&json!({"root": v})).map_err(|e| e.to_string())? {
                Target::Local => &le as &dyn End,
                Target::Remote(r) => r as &dyn End,
            })
        };
        let src = end(args.get("root").cloned().unwrap_or(Value::Null))?;
        let dst = end(args.get("toRoot").cloned().unwrap_or(Value::Null))?;
        let mut last = std::time::Instant::now() - XFER_PROGRESS_EVERY;
        let mut on_progress = |p: &battalion_host::xfer::Progress| {
            let Some(j) = &job else { return };
            let done = p.entries == p.total_entries && p.bytes == p.total_bytes;
            if done || last.elapsed() >= XFER_PROGRESS_EVERY {
                last = std::time::Instant::now();
                let _ = app.emit(crate::events::FRAME_FS_CHANGED, json!({"id": id, "job": j, "progress": p.to_json()}));
            }
        };
        transfer(src, &from, dst, &to, mv, Limits::from_settings(&settings), &cancel, &mut on_progress).map_err(|e| e.to_string())
    })
    .await;
    if let Some(k) = key {
        if let Some(m) = XFER_JOBS.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            m.remove(&k);
        }
    }
    out?
}

/// FS-API-2: drop every file watch of app `id` (its frame closed or the app stopped). No-op without watches.
fn drop_fs_watches(id: &str) {
    if let Some(ws) = FS_WATCHES.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        ws.clear_app(id);
    }
    // FS-REMOTE-2: its remote watch streams end too.
    if let Some(m) = REMOTE_WATCHES.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        m.remove(id);
    }
    // FS-REMOTE-3: its running cross-root jobs stop (each removes its own temp; no source is touched).
    if let Some(m) = XFER_JOBS.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        for ((app, _), flag) in m.iter() {
            if app == id {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
}

/// FS-API-2: the shell closed app `id`'s frame: its file watches end (the poller stops telling a frame that is gone). Main only.
#[tauri::command]
pub async fn os_frame_fs_close(window: WebviewWindow, id: String) -> R<()> {
    authorize_shell(window.label(), "os_frame_fs_close").map_err(|e| e.to_string())?;
    drop_fs_watches(&id);
    // OPEN-WITH-1: the one-file grants of "open with" end with the frame.
    OPENS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).close_app(&id);
    Ok(())
}

/// OPEN-WITH-1: the files "open with" handed to apps in this OS session (pending paths, one-file grants).
static OPENS: std::sync::Mutex<Option<battalion_host::openwith::Opens>> = std::sync::Mutex::new(None);

/// OPEN-WITH-1: the installed manifest of every installed app, by name (an app whose manifest no longer loads is left out).
fn installed_manifests(host: &Host) -> Vec<battalion_app_api::Manifest> {
    let list = host.armory.installed().unwrap_or_default();
    let mut out: Vec<_> = list.iter().filter_map(|a| crate::host::manifest_of(&host.paths, &a.id).ok()).collect();
    out.sort_by_key(|m| m.name.to_lowercase());
    out
}

/// MOD-OPENWITH-1: the apps the `openwith.decide` call weighs: id, name, whether it has a page, the file types it declares.
fn open_apps(host: &Host) -> Value {
    json!(installed_manifests(host)
        .iter()
        .map(|m| json!({"id": m.id, "name": m.name, "ui": m.ui.is_some(), "fileTypes": m.file_types.iter().map(|t| json!({"label": t.label, "extensions": t.extensions, "mime": t.mime})).collect::<Vec<_>>()}))
        .collect::<Vec<_>>())
}

/// OPEN-WITH-1: hand file `rel` to app `target`: queue it, grant that one file when the app lacks files.read, open the app's
/// view (`os://app-open`) and tell its frame (`os://open-file` `{id, path}`).
fn deliver_open(app: &AppHandle, host: &Host, target: &str, rel: &str) -> R<Value> {
    let perms = crate::host::permissions_of(&host.paths, target)?;
    let has_read = perms.iter().any(|p| p == battalion_host::fs::PERMISSION);
    OPENS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).deliver(target, rel, has_read);
    let _ = app.emit(crate::events::APP_OPEN, target);
    let _ = app.emit(crate::events::OPEN_FILE, json!({"id": target, "path": rel}));
    Ok(json!({"opened": target, "path": rel}))
}

/// OPEN-WITH-1: app `id`'s page asks the OS to open a file under the OS root (`os_open_with {path, appId?}`). No permission
/// beyond the path, which must resolve to a file under the root (`battalion-host::fs`). With `appId` that app (it must declare
/// the type) opens it; else the remembered default for the type; else `{choose: [{id, name, label}], path, ext}` and the shell
/// asks the person, then calls `os_open_with_pick` (main; a native window has no chooser). Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_open_with(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    crate::access::authorize_frame(window.label(), "os_frame_open_with", &id).map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let args = args.unwrap_or(Value::Null);
    let app_id = match args.get("appId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err("appId must be an app id [bad_args]".into()),
    };
    {
        use battalion_host::openwith::file_to_open;
        let paths = host.user_paths();
        let caller = id.clone();
        let (rel, ext) = blocking(move || -> R<(String, String)> {
            // The caller must be an installed app; it needs no permission beyond knowing the path.
            crate::host::permissions_of(&paths, &caller)?;
            let fs = battalion_host::fs::open_for(&paths).map_err(|e| format!("{e} [{}]", e.code()))?;
            file_to_open(&fs, &args).map_err(|e| format!("{e} [{}]", e.code()))
        })
        .await??;
        let apps = open_apps(&host);
        let decision = host.openwith("openwith.decide", json!({"ext": ext, "appId": app_id, "apps": apps}))?;
        match decision.get("open").and_then(Value::as_str) {
            Some(target) => deliver_open(&app, &host, target, &rel),
            None => Ok(json!({"choose": decision["choose"], "path": rel, "ext": ext})),
        }
    }
}

/// OPEN-WITH-1: the person chose app `appId` in the shell's chooser for file `path`; `always` remembers it for the type. The app
/// must still open the type. Main only.
#[tauri::command]
pub async fn os_open_with_pick(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, path: String, app_id: String, always: Option<bool>) -> R<Value> {
    authorize_shell(window.label(), "os_open_with_pick").map_err(|e| e.to_string())?;
    {
        use battalion_host::openwith::file_to_open;
        let paths = host.user_paths();
        let (rel, ext) = blocking(move || -> R<(String, String)> {
            let fs = battalion_host::fs::open_for(&paths).map_err(|e| format!("{e} [{}]", e.code()))?;
            file_to_open(&fs, &json!({ "path": path })).map_err(|e| format!("{e} [{}]", e.code()))
        })
        .await??;
        host.openwith("openwith.decide", json!({"ext": ext, "appId": app_id, "apps": open_apps(&host)}))?;
        if always == Some(true) {
            host.openwith("openwith.set", json!({"ext": ext, "app": app_id}))?;
        }
        deliver_open(&app, &host, &app_id, &rel)
    }
}

/// OPEN-WITH-1: the default app per file type, for the OS settings: `{ext: appId}`; `clear` forgets the one of that extension
/// first. Main only.
#[tauri::command]
pub async fn os_open_with_defaults(window: WebviewWindow, host: State<'_, Host>, clear: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_open_with_defaults").map_err(|e| e.to_string())?;
    if let Some(ext) = clear {
        host.openwith("openwith.set", json!({"ext": ext, "app": Value::Null}))?;
    }
    host.openwith("openwith.defaults", json!({}))
}

/// OPEN-WITH-1: the files handed to app `id` by "open with" since it last asked (`os_open_file_take`): paths under the OS root,
/// oldest first, each given once. Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_open_file_take(window: WebviewWindow, id: String) -> R<Value> {
    crate::access::authorize_frame(window.label(), "os_frame_open_file_take", &id).map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    Ok(json!(OPENS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).take(&id)))
}

/// FS-API-1: the OS root folder for the OS settings (`{root}`: its real path, created when missing). Main only.
#[tauri::command]
pub async fn os_fs_info(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_fs_info").map_err(|e| e.to_string())?;
    let paths = host.user_paths();
    blocking(move || {
        let fs = battalion_host::fs::open_for(&paths).map_err(|e| format!("{e} [{}]", e.code()))?;
        Ok(json!({"root": battalion_host::fs::display(fs.root())}))
    })
    .await?
}

/// APP-API-1: a store call of an app's page in a frame (`os_store_get`, `os_store_set`, `os_store_delete`, `os_store_list`). The store
/// is app `id`'s own (`<home>/data/<id>/store.json`, `battalion-host::appstore`); `id` is the frame's app, so a page never names
/// another app's store. No manifest permission; the app must be installed. Works on a phone too (it is a file in the OS home). Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_store(window: WebviewWindow, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    crate::access::authorize_frame(window.label(), "os_frame_store", &id).map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let cmd = battalion_host::appstore::COMMANDS.iter().find(|c| **c == cmd).copied().ok_or_else(|| format!("'{cmd}' is not a store call"))?;
    let paths = host.user_paths();
    let args = args.unwrap_or(Value::Null);
    blocking(move || -> R<Value> {
        // Installed apps only: permissions_of fails for an id with no installed manifest.
        crate::host::permissions_of(&paths, &id)?;
        let err = |e: battalion_host::appstore::StoreError| format!("{e} [{}]", e.code());
        battalion_host::appstore::AppStore::open(&paths, &id).map_err(err)?.call(cmd, &args).map_err(err)
    })
    .await?
}

/// AND-4: a native call of an app's page on a phone (`os_pick_folder`, `os_pick_file`, `os_open_external`, `os_notify`, `os_phone_call`,
/// `os_scan_code`). The host checks the app's installed manifest and the arguments; the shell then hands `{call, args}` to the
/// app's own slot, which runs it with Android (document picker, intent, notification channel, code scanner). Main only.
#[tauri::command]
pub async fn os_frame_phone_call(window: WebviewWindow, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_phone_call").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let (paths, id2) = (host.paths.clone(), id.clone());
    let perms = blocking(move || crate::host::permissions_of(&paths, &id2)).await??;
    let out = crate::frame_calls::phone_call(&id, &perms, &cmd, &args.unwrap_or(Value::Null))?;
    // REF-NOTE-2: a phone notice counts against the same per-app rate as a desktop one.
    if cmd == crate::frame_calls::NOTIFY {
        crate::frame_calls::take_notice(&id)?;
    }
    Ok(out)
}

/// Open the sign-in window of the app of the frame (`os_login_window_open`): a window of the OS with no capability and its own
/// data folder, showing `url`. Every web address it reaches is sent to the shell (`os://frame-login-url`), and its end
/// (`os://frame-login-closed`). One per app: a second call replaces the first. Needs `login.window`.
#[tauri::command]
pub async fn os_frame_login_open(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, url: String) -> R<()> {
    crate::access::authorize_frame(window.label(), "os_frame_login_open", &id).map_err(|e| e.to_string())?;
    allowed(&host, &id, crate::frame_calls::LOGIN_WINDOW_OPEN).await?;
    let target: tauri::Url = crate::frame_calls::login_url(&url)?.parse().map_err(|e| format!("not a web address: {e}"))?;
    let label = crate::frame_calls::login_label(&id);
    if let Some(old) = app.get_webview_window(&label) {
        // A second call replaces the first: the old window ends without telling the page it was closed, and its label must be gone
        // before the new one is built (a close is asynchronous).
        REPLACING.lock().unwrap_or_else(|p| p.into_inner()).push(label.clone());
        let _ = old.close();
        let (a2, l2) = (app.clone(), label.clone());
        blocking(move || {
            for _ in 0..80 {
                if a2.get_webview_window(&l2).is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        })
        .await?;
        REPLACING.lock().unwrap_or_else(|p| p.into_inner()).retain(|l| l != &label);
    }
    let data = host.user_paths().webview_dir(&id).map_err(|e| e.0)?;
    let data = data.with_file_name(format!("{}-login", data.file_name().and_then(|n| n.to_str()).unwrap_or("app")));
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    let (seen, app_id) = (app.clone(), id.clone());
    // WINDOW-MODEL-1: the sign-in window carries its app's icon (or the OS icon), never Tauri's default.
    let win = crate::os_window::builder(&app, &label, WebviewUrl::External(target), crate::host::app_icon_path(&host.paths, &id).as_deref())?;
    // AND-1: title, size and placement are desktop calls; on a phone the window fills the screen.
    #[cfg(desktop)]
    let win = win.title("Sign in").inner_size(520.0, 760.0).center();
    let win = win
        .data_directory(data)
        .on_navigation(move |u| {
            if matches!(u.scheme(), "http" | "https") {
                let _ = seen.emit(crate::events::FRAME_LOGIN_URL, json!({"id": app_id, "url": u.to_string()}));
            }
            true
        })
        .build()
        .map_err(|e| e.to_string())?;
    let (closed, app_id) = (app.clone(), id);
    win.on_window_event(move |e| {
        if matches!(e, tauri::WindowEvent::Destroyed) {
            if REPLACING.lock().unwrap_or_else(|p| p.into_inner()).contains(&crate::frame_calls::login_label(&app_id)) {
                return;
            }
            let _ = closed.emit(crate::events::FRAME_LOGIN_CLOSED, json!({"id": app_id}));
        }
    });
    Ok(())
}

/// Close the sign-in window of the app of the frame (`os_login_window_close`). Needs `login.window`; nothing open is not an error.
#[tauri::command]
pub async fn os_frame_login_close(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<()> {
    crate::access::authorize_frame(window.label(), "os_frame_login_close", &id).map_err(|e| e.to_string())?;
    allowed(&host, &id, crate::frame_calls::LOGIN_WINDOW_CLOSE).await?;
    if let Some(w) = app.get_webview_window(&crate::frame_calls::login_label(&id)) {
        w.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Show app `id`'s badge on its window: the taskbar button (overlay dot on Windows, the badge label where the OS has one) and the
/// title. `None` removes it. The desktop icon is the shell's: it reads the badge from `os_list_apps`.
fn paint_badge(app: &AppHandle, id: &str, badge: Option<&str>) {
    let _ = app.emit(crate::events::BADGE, json!({"id": id, "badge": badge}));
    let Ok(label) = crate::access::app_label(id) else { return };
    let Some(w) = app.get_webview_window(&label) else { return };
    let _ = w.set_title(&match badge {
        Some(b) => format!("({b}) {id}"),
        None => id.to_string(),
    });
    paint_window_badge(&w, badge);
}

/// The badge on one window's own taskbar button (an app window, or a native window of WM-6). `None` removes it.
pub(crate) fn paint_window_badge(w: &WebviewWindow, badge: Option<&str>) {
    #[cfg(windows)]
    {
        // Windows has no badge label: a red dot overlay on the taskbar button; the count is in the title.
        let dot = badge.map(|_| {
            let mut rgba = Vec::with_capacity(16 * 16 * 4);
            for y in 0..16i32 {
                for x in 0..16i32 {
                    let inside = (x - 8) * (x - 8) + (y - 8) * (y - 8) <= 49;
                    rgba.extend_from_slice(if inside { &[0xE5, 0x39, 0x35, 0xFF] } else { &[0, 0, 0, 0] });
                }
            }
            tauri::image::Image::new_owned(rgba, 16, 16)
        });
        let _ = w.set_overlay_icon(dot);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = w.set_badge_label(badge.map(str::to_string));
    }
    #[cfg(all(desktop, not(windows), not(target_os = "macos")))]
    {
        // Linux has a number only (the launcher's count): "99+" shows 99, a text badge shows 1.
        let _ = w.set_badge_count(badge.map(|b| b.trim_end_matches('+').parse().unwrap_or(1)));
    }
}

/// The app's own badge: a count, a short text, or null / 0 / "" to clear it. The app is the window making the call
/// (its label), never an argument. The badge goes away when the app stops, is updated or is removed.
#[tauri::command]
pub async fn os_badge(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, count: Option<u64>, text: Option<String>) -> R<()> {
    let id = authorize_self(window.label(), "os_badge").map_err(|e| e.to_string())?;
    let badge = crate::badge::parse(count, text.as_deref())?;
    if host.badges.set(&id, badge.clone()) {
        paint_badge(&app, &id, badge.as_deref());
    }
    Ok(())
}

/// Bring the desktop (the `main` window) to the front and leave the calling app's window open, minimized.
#[tauri::command]
pub async fn os_show_desktop(window: WebviewWindow, app: AppHandle) -> R<()> {
    authorize_self(window.label(), "os_show_desktop").map_err(|e| e.to_string())?;
    // BOS-BG-1: the desktop runs in the background (no window): build it again, in front, and minimize the caller as below.
    #[cfg(not(target_os = "android"))]
    if app.get_webview_window(crate::access::MAIN).is_none() {
        crate::front::bring_main_to_front(&app);
        #[cfg(desktop)]
        return window.minimize().map_err(|e| e.to_string());
        #[cfg(mobile)]
        return Ok(());
    }
    let main = app.get_webview_window(crate::access::MAIN).ok_or("the desktop window is not open")?;
    #[cfg(desktop)]
    main.unminimize().map_err(|e| e.to_string())?;
    main.show().map_err(|e| e.to_string())?;
    main.set_focus().map_err(|e| e.to_string())?;
    // Minimize is the one hide every window manager does the same way (the window stays open, one click on the taskbar returns it).
    #[cfg(desktop)]
    return window.minimize().map_err(|e| e.to_string());
    #[cfg(mobile)]
    Ok(())
}

/// Close the window of app `id`. An app may close its own window; main may close any. The process keeps running.
#[tauri::command]
pub async fn os_close_app_window(window: WebviewWindow, app: AppHandle, id: String) -> R<()> {
    authorize_app(window.label(), &id).map_err(|e| e.to_string())?;
    let label = crate::access::app_label(&id).map_err(|e| e.to_string())?;
    if let Some(w) = app.get_webview_window(&label) {
        w.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn os_catalog(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_catalog").map_err(|e| e.to_string())?;
    catalog(&host).await
}

/// The body of `os_catalog` (and `os_armory_catalog`).
pub(crate) async fn catalog(host: &Host) -> R<Value> {
    let a = host.armory.clone();
    // The offered version needs each app's feed: read here, off the UI thread; a feed that cannot be read is just "no version".
    let (l, offered, switches, extra) = blocking(move || {
        let l = a.catalog()?;
        // AND-2: and whether this device can install it (the catalog's `platforms`, else the feed's packages), with the reason.
        // LOCAL-REPO-1: an app a local repo publishes on another channel only is offered on that channel.
        // APP-COMPAT-1: and whether this OS can run the offered version.
        let offered: Vec<(battalion_host::armory::Offer, Option<battalion_app_api::Compat>)> = l.apps.iter().map(|e| a.offer_full(e, default_channel(&e.app))).collect();
        // DEV-INSTALL-1: a test app from a paired PC's local repo: the fingerprint of its own publisher key, for the confirm.
        let test_keys: Vec<Option<String>> = l.apps.iter().map(|e| a.pc_test_key(e)).collect();
        // KEY-MISMATCH-UPDATE-1: each installed app's sources. Reading them also caches the pinned publisher's feed when another
        // source's entry is the listed one, so "Update" is that publisher's. The other keys' offers are "Test version" switches.
        let switches: std::collections::BTreeMap<String, Vec<battalion_host::armory::SourceOffer>> =
            a.installed_offers(&l).into_iter().map(|(id, o)| (id, o.into_iter().filter(|o| !o.same_key).collect::<Vec<_>>())).filter(|(_, o)| !o.is_empty()).collect();
        // APP-COMPAT-1: each installed app's newer local builds ("Update x (local build: <repo>)") and its origin / release.
        let local_builds = a.local_builds(&l);
        let origins: std::collections::BTreeMap<String, battalion_host::armory::origin::OriginView> =
            a.installed().unwrap_or_default().into_iter().filter_map(|x| a.origin_view(&x.id, &l).map(|v| (x.id, v))).collect();
        let os = json!({"version": a.os_version_text(), "apis": battalion_app_api::OS_APIS.iter().map(|x| json!({"api": x.name, "version": x.version, "oldest": x.oldest})).collect::<Vec<_>>()});
        Ok::<_, battalion_host::armory::ArmoryError>((l, offered.into_iter().zip(test_keys).collect::<Vec<_>>(), switches, json!({"localBuilds": local_builds, "origins": origins, "os": os})))
    })
    .await?
    .map_err(|e| e.to_string())?;
    let mut out = catalog_json(&l, offered, host.armory.settings().max_screenshots);
    // KEY-MISMATCH-UPDATE-1: {id: [{source, fromLocalRepo, channel, version, newer, sameKey: false, fingerprint, unavailable}]}
    out["switches"] = json!(switches);
    // APP-COMPAT-1: {id: [SourceOffer with compat, trusted]}, {id: {origin, release}}, {version, apis: [{api, version, oldest}]}
    out["localBuilds"] = extra["localBuilds"].clone();
    out["origins"] = extra["origins"].clone();
    out["os"] = extra["os"].clone();
    Ok(out)
}

/// The page's view of a listing: every catalog field and, from the offered feed, its version, notes and package size
/// (CATALOG-FIELDS-1). Urls the page would load (icon, screenshots, homepage) pass only as an inline image or https.
pub(crate) fn catalog_json(l: &battalion_host::armory::Listing, offered: Vec<((battalion_host::armory::Offer, Option<battalion_app_api::Compat>), Option<String>)>, max_screenshots: usize) -> Value {
    use battalion_host::armory::info::{catalog_homepage, catalog_screenshots};
    json!({
        "apps": l.apps.iter().zip(offered).map(|(e, ((v, compat), test_key))| json!({
            "id": e.app.id, "name": e.app.name, "publisher": e.app.publisher, "summary": e.app.summary,
            "icon": catalog_icon(e.app.icon.as_deref()), "version": v.version, "unavailable": v.unavailable, "source": e.source, "compatible": e.compatible,
            "fromLocalRepo": e.from_local_repo, "label": e.from_local_repo.then_some(battalion_host::armory::LOCAL_LABEL),
            // PCREPO-4: from a paired PC ("Your PC").
            "fromPc": e.source.starts_with(battalion_host::armory::pcsource::PC_SOURCE_PREFIX),
            "category": e.app.category, "description": e.app.description,
            "screenshots": catalog_screenshots(e.app.screenshots.as_deref(), max_screenshots),
            "permissions": e.app.permissions, "license": e.app.license, "homepage": catalog_homepage(e.app.homepage.as_deref()),
            // A local repo offers what is in it (no channel to pick): `null`, as the Armory expects.
            "channels": (!e.from_local_repo).then(|| e.app.channels.keys().collect::<Vec<_>>()), "platforms": e.app.platforms,
            "notes": v.notes, "size": v.size,
            // OS-CATALOG-META-1: search words and a docs link, under the catalog's reader rules; `[]` and null when it does not say.
            "keywords": battalion_app_api::catalog::catalog_keywords(e.app.keywords.as_deref()), "docs": battalion_app_api::catalog::catalog_docs(e.app.docs.as_deref()),
            // BOS-CATALOG-TOOLS-1: from the offered feed, for a local repo as for a remote one; null when it does not say.
            "toolOnly": v.tool_only, "cli": v.cli,
            // BOS-CATALOG-TOOLS-1: from the offered feed, for a local repo as for a remote one; null when it does not say.
            "toolOnly": v.tool_only, "cli": v.cli,
            "testKey": test_key,
            // APP-COMPAT-1: {status: ok|legacy|needs, needs: [..]} of the offered version; null when its feed cannot be read.
            "compat": compat
        })).collect::<Vec<_>>(),
        "rejected": l.rejected, "sourceErrors": l.source_errors, "fromCache": l.from_cache, "pc": l.pc
    })
}

#[tauri::command]
pub async fn os_install_app(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, channel: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_install_app").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_install_app").map_err(|e| e.to_string())?;
    install_app(&app, &host, id, channel).await
}

/// The body of `os_install_app` (and `os_armory_install`).
pub(crate) async fn install_app(app: &AppHandle, host: &Host, id: String, channel: Option<String>) -> R<Value> {
    let a = host.armory.clone();
    let id2 = id.clone();
    // UR-5: system-wide for a user holding `os.apps.install`; private (trusted sources only) for `os.apps.install.self`.
    let who = host.principal();
    let r = blocking(move || {
        // LOCAL-REPO-1: no channel given and the app has no stable one (a local prerelease-only app): its first channel.
        let ch = match channel {
            Some(c) => c,
            None => a.find(&id).map(|e| default_channel(&e.app).to_string()).unwrap_or_else(|_| "stable".into()),
        };
        a.install_scoped(&id, &ch, &who)
    })
    .await?
    .map_err(|e| e.to_string());
    // REF-AFTER-3: announced on failure too, so a half state shows in the lists.
    after_change(app, host, if r.is_ok() { Change::Installed { id: id2 } } else { Change::Failed { id: id2 } }).await;
    r?;
    Ok(json!({"ok": true}))
}

/// (BOS-19) The app a start from outside asked for (`--open <id>`), once: the shell calls this when it has loaded and when it
/// hears `os://open-request`. `null` when there is none.
#[tauri::command]
pub async fn os_take_open_request(window: WebviewWindow, host: State<'_, Host>) -> R<Option<String>> {
    authorize_shell(window.label(), "os_take_open_request").map_err(|e| e.to_string())?;
    Ok(host.open_request.lock().unwrap_or_else(|p| p.into_inner()).take())
}

/// (OS-NOTIFY-2) The OS's own notices waiting for the shell (the "recovered" ones: safe mode, an OS update rolled back), once,
/// in the shape of `os://os-notice`. `id` is empty: no app is behind them, so there is nothing to open. The shell calls this
/// when it has started listening for notices.
#[tauri::command]
pub async fn os_take_os_notices(window: WebviewWindow, host: State<'_, Host>) -> R<Vec<Value>> {
    authorize_shell(window.label(), "os_take_os_notices").map_err(|e| e.to_string())?;
    let texts = std::mem::take(&mut *host.own_notices.lock().unwrap_or_else(|p| p.into_inner()));
    Ok(texts.into_iter().map(|text| json!({"id": "", "app": "BattalionOS", "title": "BattalionOS recovered", "text": text, "tag": null, "route": null})).collect())
}

/// Keep the Start menu in step with the installed apps (one shortcut each). A failure is logged, never an install failure.
pub async fn sync_shortcuts(host: &Host) {
    let (p, a) = (host.paths.clone(), host.armory.clone());
    if let Ok(Err(e)) = blocking(move || crate::shortcuts::sync(&p, &a)).await {
        eprintln!("start menu shortcuts: {e}");
    }
}

/// REF-AFTER-1: what an install, update or failed try changed, for [after_change].
pub(crate) enum Change {
    /// A new app, or its files changed with no version to reopen on.
    Installed { id: String },
    /// A different version (or a reinstall) is live: its open window reopens on it.
    Updated(battalion_host::armory::Updated),
    /// The try failed: the lists still hear it, so a half state shows.
    Failed { id: String },
}

/// REF-AFTER-1: the one sequence after an app's files change, used by every install and update path: [announce] (every
/// window, the Start menu, the badge), then for an update [updated] (the app's open window reopens on the new version).
pub(crate) async fn after_change(app: &AppHandle, host: &Host, change: Change) {
    match change {
        Change::Installed { id } | Change::Failed { id } => announce(app, host, &id).await,
        Change::Updated(u) => {
            announce(app, host, &u.id).await;
            updated(app, host, &u).await;
        }
    }
}

/// The [Change] an answer names: `from` and `version` set = an update (or a reinstall), else an install.
fn change_of(id: &str, from: Option<&str>, version: Option<&str>) -> Change {
    match (from, version) {
        (Some(from), Some(to)) => Change::Updated(battalion_host::armory::Updated { id: id.into(), from: from.into(), to: to.into() }),
        _ => Change::Installed { id: id.into() },
    }
}

/// Tell every window that app `id` changed: the shell reloads its list.
async fn announce(app: &AppHandle, host: &Host, id: &str) {
    sync_shortcuts(host).await;
    #[cfg(not(target_os = "android"))]
    crate::front::refresh_tray_apps(app);
    // The app was stopped or replaced by this action: its badge goes; a running app sets it again.
    if host.badges.set(id, None) {
        paint_badge(app, id, None);
    }
    let a = host.armory.clone();
    let want = id.to_string();
    let state = blocking(move || a.installed().ok().and_then(|l| l.into_iter().find(|x| x.id == want)).map(|x| x.state)).await.ok().flatten();
    let _ = app.emit(crate::events::APP_STATE, json!({"id": id, "state": state}));
}

/// Update app `id` on its channel. Only that app is stopped and started again; the OS and every other app keep running.
/// UPDATE-LIVE-1: the new version is staged first, then a running app is asked to get ready and the update applies by itself
/// once it is. `now` = "Update now" (the app checkpoints at once). An app that does not get ready in time is not an error: the
/// answer is `{notReady: true, version, reason, etaMs}` and the shell offers "Update now" and "Later".
#[tauri::command]
pub async fn os_update_app(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, now: Option<bool>) -> R<Value> {
    authorize_shell(window.label(), "os_update_app").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_update_app").map_err(|e| e.to_string())?;
    update_app(&app, &host, id, now).await
}

/// The body of `os_update_app` (and `os_armory_update`).
pub(crate) async fn update_app(app: &AppHandle, host: &Host, id: String, now: Option<bool>) -> R<Value> {
    let a = host.armory.clone();
    let id2 = id.clone();
    let opts = UpdateOptions { now: now.unwrap_or(false), ..Default::default() };
    let r = blocking(move || a.update(&id, &opts)).await?;
    match r {
        Ok(u) => {
            let out = json!({"id": u.id, "from": u.from, "to": u.to});
            after_change(app, host, Change::Updated(u)).await;
            Ok(out)
        }
        Err(e) => {
            after_change(app, host, Change::Failed { id: id2.clone() }).await;
            update_err(id2, e)
        }
    }
}

fn update_err(id2: String, e: ArmoryError) -> R<Value> {
    match e {
        ArmoryError::NotReady { version, reason, eta_ms } => Ok(json!({"id": id2, "notReady": true, "version": version, "reason": reason, "etaMs": eta_ms})),
        e => Err(e.to_string()),
    }
}

/// KEY-MISMATCH-UPDATE-1: install the version `source` offers for app `id` in place of the installed one and pin that source's
/// publisher key ("Test version X from <source>", and the way back to the release). `fingerprint` is the key fingerprint the
/// person confirmed; another one is refused with the real one and changes nothing. The app's data is kept.
#[tauri::command]
pub async fn os_switch_app_source(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, source: String, fingerprint: String) -> R<Value> {
    authorize_shell(window.label(), "os_switch_app_source").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_switch_app_source").map_err(|e| e.to_string())?;
    switch_app_source(&app, &host, id, source, fingerprint).await
}

/// The body of `os_switch_app_source` (and `os_armory_switch_source`).
pub(crate) async fn switch_app_source(app: &AppHandle, host: &Host, id: String, source: String, fingerprint: String) -> R<Value> {
    let a = host.armory.clone();
    let id2 = id.clone();
    let r = blocking(move || a.switch_source(&id, &source, &fingerprint, &UpdateOptions::default())).await?;
    match r {
        Ok(u) => {
            let out = json!({"id": u.id, "from": u.from, "to": u.to});
            after_change(app, host, Change::Updated(u)).await;
            Ok(out)
        }
        Err(e) => {
            after_change(app, host, Change::Failed { id: id2.clone() }).await;
            update_err(id2, e)
        }
    }
}

/// APP-COMPAT-1: "Update x (local build: <repo>)": install the newer version local repo `source` offers for app `id`, in place,
/// data and permissions kept. The first build from a repo signed by another key than the app's answers `{confirm: "trustsSource",
/// source, fingerprint, keeps, message}` and changes nothing; called again with that `fingerprint`, the repo is trusted from then
/// on and later builds apply with no confirm. An incompatible build is refused before any download.
#[tauri::command]
pub async fn os_update_app_local(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, source: String, fingerprint: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_update_app_local").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_update_app_local").map_err(|e| e.to_string())?;
    update_app_local(&app, &host, id, source, fingerprint).await
}

/// The body of `os_update_app_local` (and `os_armory_update_local`).
pub(crate) async fn update_app_local(app: &AppHandle, host: &Host, id: String, source: String, fingerprint: Option<String>) -> R<Value> {
    use battalion_host::armory::Confirm;
    let a = host.armory.clone();
    let id2 = id.clone();
    let r = blocking(move || a.update_from(&id, &source, fingerprint.as_deref(), &UpdateOptions::default())).await?;
    match r {
        Ok(u) => {
            let out = json!({"id": u.id, "from": u.from, "to": u.to});
            after_change(app, host, Change::Updated(u)).await;
            Ok(out)
        }
        Err(ArmoryError::NeedsConfirm(c @ Confirm::TrustsSource { .. })) => {
            let Confirm::TrustsSource { source, fingerprint, keeps, .. } = &c else { unreachable!() };
            Ok(json!({"id": id2, "confirm": "trustsSource", "source": source, "fingerprint": fingerprint, "keeps": keeps, "message": c.to_string()}))
        }
        Err(e) => {
            after_change(app, host, Change::Failed { id: id2.clone() }).await;
            update_err(id2, e)
        }
    }
}

/// APP-COMPAT-1: "Back to release": app `id` runs a local build; install the version its release source offers again (newer or
/// older), under the release's key, data and permissions kept.
#[tauri::command]
pub async fn os_app_back_to_release(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_app_back_to_release").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_app_back_to_release").map_err(|e| e.to_string())?;
    app_back_to_release(&app, &host, id).await
}

/// The body of `os_app_back_to_release` (and `os_armory_back_to_release`).
pub(crate) async fn app_back_to_release(app: &AppHandle, host: &Host, id: String) -> R<Value> {
    let a = host.armory.clone();
    let id2 = id.clone();
    let r = blocking(move || a.back_to_release(&id, &UpdateOptions::default())).await?;
    match r {
        Ok(u) => {
            let out = json!({"id": u.id, "from": u.from, "to": u.to});
            after_change(app, host, Change::Updated(u)).await;
            Ok(out)
        }
        Err(e) => {
            after_change(app, host, Change::Failed { id: id2.clone() }).await;
            update_err(id2, e)
        }
    }
}

/// ARMORY-CHANNEL-SWITCH: move app `id` to another channel its catalog entry lists. Nothing is installed: only the channel is
/// saved, the channel's feed is read (so the list shows its version), and every window hears the change. An update from there
/// still refuses a version that is not newer than the installed one (never a silent downgrade).
#[tauri::command]
pub async fn os_set_app_channel(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, channel: String) -> R<()> {
    authorize_shell(window.label(), "os_set_app_channel").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_set_app_channel").map_err(|e| e.to_string())?;
    set_app_channel(&app, &host, id, channel).await
}

/// The body of `os_set_app_channel` (and `os_armory_set_channel`).
pub(crate) async fn set_app_channel(app: &AppHandle, host: &Host, id: String, channel: String) -> R<()> {
    let a = host.armory.clone();
    let id2 = id.clone();
    blocking(move || -> battalion_host::armory::Result<()> {
        a.set_channel(&id, &channel)?;
        // A channel with no feed yet (404, offline, nothing cached) is no offer, not an error.
        let entry = a.update_entry(&id)?;
        let _ = a.feed(&entry.app, &channel);
        Ok(())
    })
    .await?
    .map_err(|e| e.to_string())?;
    announce(app, host, &id2).await;
    Ok(())
}

/// UPDATE-LIVE-1 "Later": app `id` updates by itself at its next start or the next moment it is idle. Answers the version.
#[tauri::command]
pub async fn os_update_later(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_update_later").map_err(|e| e.to_string())?;
    update_later(&app, &host, id).await
}

/// The body of `os_update_later` (and `os_armory_update_later`).
pub(crate) async fn update_later(app: &AppHandle, host: &Host, id: String) -> R<Value> {
    let a = host.armory.clone();
    let id2 = id.clone();
    let v = blocking(move || a.defer_update(&id)).await?.map_err(|e| e.to_string())?;
    announce(app, host, &id2).await;
    Ok(json!({"id": id2, "pending": v}))
}

/// After an update of app `id`: every window hears `os://app-updated` (the shell closes the app's view and opens it again on the
/// new version), and a window of its own (`app-<id>`) is closed and opened again by the host.
pub async fn updated(app: &AppHandle, host: &Host, u: &battalion_host::armory::Updated) {
    let _ = app.emit(crate::events::APP_UPDATED, json!({"id": u.id, "from": u.from, "to": u.to}));
    let Ok(label) = crate::access::app_label(&u.id) else { return };
    let Some(w) = app.get_webview_window(&label) else { return };
    let _ = w.close();
    for _ in 0..50 {
        if app.get_webview_window(&label).is_none() {
            break;
        }
        let _ = blocking(|| std::thread::sleep(std::time::Duration::from_millis(100))).await;
    }
    if let Err(e) = crate::host::open_app_window(app, host, &u.id) {
        eprintln!("reopen {} after its update: {e}", u.id);
    }
}

/// UPDATE-LIVE-1: every app with a pending update ("Later") that is idle now is updated (a busy one stays pending). Called on the
/// desktop's timer.
pub async fn apply_pending_updates(app: &AppHandle, host: &Host) {
    let a = host.armory.clone();
    let ids: Vec<String> = blocking(move || a.installed().map(|l| l.into_iter().map(|x| x.id).filter(|id| a.pending_update(id).is_some()).collect()).unwrap_or_default()).await.unwrap_or_default();
    for id in ids {
        let a = host.armory.clone();
        let id2 = id.clone();
        match blocking(move || a.apply_pending(&id2)).await {
            Ok(Ok(Some(u))) => after_change(app, host, Change::Updated(u)).await,
            Ok(Err(e)) => eprintln!("pending update of {id}: {e}"),
            _ => {}
        }
    }
}

/// Go back to the previous version of app `id` (refused when the state schema changed).
#[tauri::command]
pub async fn os_rollback_app(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_rollback_app").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_rollback_app").map_err(|e| e.to_string())?;
    rollback_app(&app, &host, id).await
}

/// The body of `os_rollback_app` (and `os_armory_rollback`).
pub(crate) async fn rollback_app(app: &AppHandle, host: &Host, id: String) -> R<Value> {
    let a = host.armory.clone();
    let id2 = id.clone();
    let r = blocking(move || a.rollback(&id)).await?.map_err(|e| e.to_string());
    announce(app, host, &id2).await;
    let u = r?;
    Ok(json!({"id": u.id, "from": u.from, "to": u.to}))
}

/// Remove app `id`: its window closes, its process stops, its versions go. Its state folder stays.
#[tauri::command]
pub async fn os_remove_app(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_remove_app").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_remove_app").map_err(|e| e.to_string())?;
    remove_app(&app, &host, id).await
}

/// The body of `os_remove_app` (and `os_armory_remove`).
pub(crate) async fn remove_app(app: &AppHandle, host: &Host, id: String) -> R<Value> {
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let (a0, who, vid) = (host.armory.clone(), host.principal(), id.clone());
    blocking(move || a0.ensure_visible(&vid, &who)).await?.map_err(|e| e.to_string())?; // UR-5B
    close_app_surfaces(app, host, &id)?;
    let a = host.armory.clone();
    let id2 = id.clone();
    let r = blocking(move || a.remove(&id, &RemoveOptions::default())).await?.map_err(|e| e.to_string());
    if r.is_ok() {
        on_removed(app, host, &id2).await;
    } else {
        announce(app, host, &id2).await;
    }
    r?;
    Ok(json!({"ok": true}))
}

/// REF-RM-2: the app's window closes and its server and pages entries go (before its files are removed).
fn close_app_surfaces(app: &AppHandle, host: &Host, id: &str) -> Result<(), String> {
    let label = crate::access::app_label(id).map_err(|e| e.to_string())?;
    if let Some(w) = app.get_webview_window(&label) {
        w.close().map_err(|e| e.to_string())?;
    }
    host.servers.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    host.pages.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    Ok(())
}

/// REF-RM-2: the one shell cleanup after app `id` was removed, for the Armory's Remove and a dev uninstall alike: its window,
/// server and pages entries go, its window file is deleted (OS-WINDOW-1: an update keeps it), and every window hears it.
pub(crate) async fn on_removed(app: &AppHandle, host: &Host, id: &str) {
    if let Err(e) = close_app_surfaces(app, host, id) {
        eprintln!("close {id} after its removal: {e}");
    }
    let _ = host.windows.app_removed(id).await;
    #[cfg(not(target_os = "android"))]
    crate::front::refresh_tray_apps(app);
    announce(app, host, id).await;
}

/// Exit: the exit handler in main.rs stops every running app cleanly, then the OS ends.
#[tauri::command]
pub async fn os_exit(window: WebviewWindow, app: AppHandle) -> R<()> {
    authorize_shell(window.label(), "os_exit").map_err(|e| e.to_string())?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn os_open_login(window: WebviewWindow, app: AppHandle) -> R<()> {
    authorize_shell(window.label(), "os_open_login").map_err(|e| e.to_string())?;
    open_login_window(&app, false)
}

/// UR-7: open (or focus) the login window. `cover`: the session is locked, so the window covers the desktop (full screen, on top)
/// and cannot be closed until a sign-in unlocks it; apps keep running underneath.
pub fn open_login_window(app: &AppHandle, cover: bool) -> R<()> {
    if let Some(w) = app.get_webview_window(crate::access::LOGIN) {
        if cover {
            let _ = w.set_always_on_top(true);
            let _ = w.set_fullscreen(true);
        }
        let _ = w.show();
        return w.set_focus().map_err(|e| e.to_string());
    }
    let b = crate::os_window::builder(app, crate::access::LOGIN, WebviewUrl::App("login.html".into()), None)?.title("Sign in");
    let b = if cover { b.always_on_top(true).fullscreen(true) } else { b.inner_size(420.0, 560.0) };
    let w = b.build().map_err(|e| e.to_string())?;
    let h = app.clone();
    w.on_window_event(move |ev| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = ev {
            if crate::access::shell_locked() {
                // The lock window stays until a sign-in: closing it would uncover a locked desktop.
                api.prevent_close();
                if let Some(w) = h.get_webview_window(crate::access::LOGIN) {
                    let _ = w.set_focus();
                }
            }
        }
    });
    Ok(())
}

/// UR-7: lock the BattalionOS session (the shell's Lock, an OS lock with `login.lockOnOsLock`). Refused with login off. The shell
/// is covered by the login window and refuses its commands until a sign-in; apps keep running.
pub fn lock_session(app: &AppHandle, host: &Host) -> R<()> {
    let users = battalion_host::userreg::load_users(&host.paths.system()).map_err(|e| e.to_string())?;
    host.login.lock().unwrap_or_else(|p| p.into_inner()).lock(&users).map_err(|e| e.to_string())?;
    crate::access::set_shell_locked(true);
    let _ = app.emit(crate::events::LOGIN_CHANGED, json!({ "locked": true }));
    open_login_window(app, true)
}

/// UR-7: lock the session now (main). Refused with login off: nothing but `auto` could unlock it.
#[tauri::command]
pub async fn os_lock(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<()> {
    authorize_shell(window.label(), "os_lock").map_err(|e| e.to_string())?;
    lock_session(&app, &host)
}

/// UR-7: the login state for the shell: `{enabled, locked, user, methods, providers, lockOnOsLock, minPasswordChars, guestEnabled}`. Never a
/// secret. Main.
#[tauri::command]
pub async fn os_login_status(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_login_status").map_err(|e| e.to_string())?;
    let users = battalion_host::userreg::load_users(&host.paths.system()).map_err(|e| e.to_string())?;
    let who = host.principal();
    let methods = battalion_host::auth::methods(&host.paths, &host.auth, &users, &who.uid);
    Ok(json!({
        "enabled": users.login.enabled,
        "locked": host.login.lock().unwrap_or_else(|p| p.into_inner()).locked(),
        "user": who.uid.as_str(),
        "methods": methods,
        "providers": host.auth.ids(),
        "lockOnOsLock": users.login.lock_on_os_lock,
        "minPasswordChars": users.login.min_password_chars,
        "guestEnabled": users.login.guest_enabled,
    }))
}

/// UR-7: turn login on or off (`os.login`). On is refused until the owner has a sign-in method. Returns `os_login_status`'s
/// `enabled`.
#[tauri::command]
pub async fn os_login_set(window: WebviewWindow, host: State<'_, Host>, enabled: bool) -> R<Value> {
    authorize_shell(window.label(), "os_login_set").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_login_set").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    let users = blocking(move || battalion_host::auth::set_login(&paths, &battalion_host::auth::Providers::shipped(), enabled)).await?.map_err(|e| e.to_string())?;
    battalion_host::oslog::line(format!("login: turned {}", if users.login.enabled { "on" } else { "off" }));
    Ok(json!({ "enabled": users.login.enabled }))
}

/// UR-7: set the signed-in person's own password. When they already have one, `current` must match it. Main.
#[tauri::command]
pub async fn os_login_password_set(window: WebviewWindow, host: State<'_, Host>, password: String, current: Option<String>) -> R<()> {
    use battalion_host::auth::{self, Credential, Providers, PASSWORD};
    authorize_shell(window.label(), "os_login_password_set").map_err(|e| e.to_string())?;
    let (paths, uid) = (host.paths.clone(), host.principal().uid);
    let (password, current) = (Credential::secret(password), current.map(Credential::secret));
    blocking(move || {
        let ps = Providers::shipped();
        let users = battalion_host::userreg::load_users(&paths.system()).map_err(|e| e.to_string())?;
        if auth::methods(&paths, &ps, &users, &uid).iter().any(|m| m == PASSWORD) {
            let cur = current.unwrap_or(Credential::None);
            auth::sign_in(&paths, &ps, &uid, PASSWORD, &cur, battalion_host::Transport::Local).map_err(|_| "the current password did not match".to_string())?;
        }
        auth::enroll(&paths, &ps, &uid, PASSWORD, &password).map_err(|e| e.to_string())
    })
    .await?
}

/// UR-8A: everyone in the registry, `[{id, name, role, hasPassword}]`, owner first. Never a secret. Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_list(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_users_list").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_users_list").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    let rows = blocking(move || battalion_host::usermgmt::list(&paths, &battalion_host::auth::Providers::shipped())).await??;
    Ok(Value::Array(rows.into_iter().map(|r| json!({ "id": r.id, "name": r.name, "role": r.role, "hasPassword": r.has_password })).collect()))
}

/// UR-8A: add a person (`id` slug, display `name`, `role` other than `owner`). Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_add(window: WebviewWindow, host: State<'_, Host>, id: String, name: String, role: String) -> R<Value> {
    authorize_shell(window.label(), "os_users_add").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_users_add").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let r = blocking(move || battalion_host::usermgmt::add(&paths, &id, &name, &role, now)).await??;
    battalion_host::oslog::line(format!("users: added '{}' as {}", r.id, r.role));
    Ok(json!({ "id": r.id, "name": r.name, "role": r.role, "hasPassword": r.has_password }))
}

/// UR-8A: remove a person. Their data is kept unless `wipe`. Never the owner, never the last person who can manage users.
/// Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_remove(window: WebviewWindow, host: State<'_, Host>, id: String, wipe: Option<bool>) -> R<()> {
    authorize_shell(window.label(), "os_users_remove").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_users_remove").map_err(|e| e.to_string())?;
    let (paths, me) = (host.paths.clone(), host.principal().uid.to_string());
    let line = format!("users: removed '{id}'");
    blocking(move || battalion_host::usermgmt::remove(&paths, &battalion_host::auth::Providers::shipped(), &id, wipe.unwrap_or(false), &me)).await??;
    battalion_host::oslog::line(line);
    Ok(())
}

/// UR-8A: give a person another role (never `owner`, never the owner's). Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_set_role(window: WebviewWindow, host: State<'_, Host>, id: String, role: String) -> R<()> {
    authorize_shell(window.label(), "os_users_set_role").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_users_set_role").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    let line = format!("users: '{id}' is now {role}");
    blocking(move || battalion_host::usermgmt::set_role(&paths, &id, &role)).await??;
    battalion_host::oslog::line(line);
    Ok(())
}

/// UR-FIX-1: an owner or admin sets or resets another person's password (`password` is hashed with argon2id by the password
/// provider; `login.minPasswordChars` applies). Only the owner sets the owner's. Never logs or returns the secret. Main,
/// `os.users.manage`.
#[tauri::command]
pub async fn os_users_password_set(window: WebviewWindow, host: State<'_, Host>, id: String, password: String) -> R<()> {
    authorize_shell(window.label(), "os_users_password_set").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_users_password_set").map_err(|e| e.to_string())?;
    let (paths, me) = (host.paths.clone(), host.principal().uid.to_string());
    let line = format!("users: password set for '{id}'");
    let password = battalion_host::auth::Credential::secret(password);
    blocking(move || {
        let battalion_host::auth::Credential::Secret(pw) = &password else { return Err("no password given".to_string()) };
        battalion_host::usermgmt::set_password(&paths, &battalion_host::auth::Providers::shipped(), &me, &id, pw)
    })
    .await??;
    battalion_host::oslog::line(line);
    Ok(())
}

/// UR-8B: the migration's backups (`backup/user-migration-<ts>/`), newest first: `[{name, timestamp, size}]` (timestamp in ms,
/// size in bytes). Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_backups_list(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_users_backups_list").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_users_backups_list").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    let rows = blocking(move || battalion_host::usermgmt::backups_list(&paths)).await??;
    Ok(Value::Array(rows.into_iter().map(|r| json!({ "name": r.name, "timestamp": r.timestamp, "size": r.size })).collect()))
}

/// UR-8B: delete one migration backup by folder name. Only a `user-migration-<ts>` folder directly under `backup/`; anything
/// else is refused. Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_backup_delete(window: WebviewWindow, host: State<'_, Host>, name: String) -> R<()> {
    authorize_shell(window.label(), "os_users_backup_delete").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_users_backup_delete").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    let line = format!("users: deleted backup '{name}'");
    blocking(move || battalion_host::usermgmt::backup_delete(&paths, &name)).await??;
    battalion_host::oslog::line(line);
    Ok(())
}

/// UR-8A: let the `guest` role sign in (`login.guestEnabled`) or not. A guest's data is wiped when they sign out. Main,
/// `os.users.manage`. Returns `{guestEnabled}`.
#[tauri::command]
pub async fn os_guest_set(window: WebviewWindow, host: State<'_, Host>, enabled: bool) -> R<Value> {
    authorize_shell(window.label(), "os_guest_set").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_guest_set").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    let on = blocking(move || battalion_host::usermgmt::set_guest(&paths, enabled)).await??;
    Ok(json!({ "guestEnabled": on }))
}

/// UR-7: the people the login window offers: `{enabled, locked, current, users: [{id, name, methods}]}`. Guests only when guest
/// sign-in is on. Never a secret. Login window only.
#[tauri::command]
pub async fn os_login_users(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    if window.label() != crate::access::LOGIN {
        return Err("os_login_users is for the login window only".into());
    }
    let users = battalion_host::userreg::load_users(&host.paths.system()).map_err(|e| e.to_string())?;
    let list: Vec<Value> = users
        .users
        .iter()
        .filter(|u| users.login.guest_enabled || u.role != battalion_host::userreg::GUEST_ROLE)
        .filter_map(|u| {
            let uid = battalion_host::UserId::new(&u.id).ok()?;
            Some(json!({ "id": u.id, "name": u.name, "methods": battalion_host::auth::methods(&host.paths, &host.auth, &users, &uid) }))
        })
        .collect();
    Ok(json!({
        "enabled": users.login.enabled,
        "locked": host.login.lock().unwrap_or_else(|p| p.into_inner()).locked(),
        "current": host.principal().uid.as_str(),
        "users": list,
        "guestEnabled": users.login.guest_enabled,
    }))
}

/// UR-7: a sign-in from the login window: `user` and their `password`. On success the session is unlocked, switched to that
/// person when it is another one (their previous user's apps keep running unless `login.stopAppsOnSwitch`), the shell hears
/// `os://login-changed` `{user, locked: false}` and the login window closes. A failure says only that it did not match.
#[tauri::command]
pub async fn os_login_submit(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, user: String, password: String) -> R<Value> {
    use battalion_host::auth::{Credential, Providers, PASSWORD};
    if window.label() != crate::access::LOGIN {
        return Err("os_login_submit is for the login window only".into());
    }
    let uid = battalion_host::UserId::new(&user).map_err(|_| "unknown user".to_string())?;
    let (paths, cred, uid2) = (host.paths.clone(), Credential::secret(password), uid.clone());
    let who = blocking(move || battalion_host::auth::sign_in(&paths, &Providers::shipped(), &uid2, PASSWORD, &cred, battalion_host::Transport::Local)).await?.map_err(|e| match e {
        battalion_host::auth::AuthError::Wrong => "the password did not match".to_string(),
        e => e.to_string(),
    })?;
    finish_sign_in(&window, &app, &host, who).await
}

/// UR-FIX-1: the Guest button of the login window. Signs a guest in with no password: only while `login.guestEnabled` is on and
/// only on a local transport (the same rule as `auto`). Uses the one guest record (made on first use); the guest's data is
/// wiped when someone else signs in over them (UR-8A). Login window only.
#[tauri::command]
pub async fn os_login_guest(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    if window.label() != crate::access::LOGIN {
        return Err("os_login_guest is for the login window only".into());
    }
    let paths = host.paths.clone();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let who = blocking(move || {
        let users = battalion_host::userreg::load_users(&paths.system()).map_err(|e| e.to_string())?;
        if !users.login.guest_enabled {
            return Err(battalion_host::principal::SignInError::GuestOff.to_string());
        }
        let id = battalion_host::usermgmt::ensure_guest(&paths, now)?;
        let uid = battalion_host::UserId::new(&id).map_err(|e| e.to_string())?;
        battalion_host::auth::sign_in_guest(&paths, &uid, battalion_host::Transport::Local).map_err(|e| e.to_string())
    })
    .await??;
    finish_sign_in(&window, &app, &host, who).await
}

/// The common end of a login-window sign-in: switch the session to `who`, wipe a guest left behind, unlock, tell the shell and
/// close the window.
async fn finish_sign_in(window: &WebviewWindow, app: &AppHandle, host: &Host, who: battalion_host::principal::Principal) -> R<Value> {
    let uid = who.uid.clone();
    let stop_apps = battalion_host::userreg::load_users(&host.paths.system()).map(|u| u.login.stop_apps_on_switch).unwrap_or(false);
    let on_switch = host.session.lock().unwrap_or_else(|p| p.into_inner()).switch(who, stop_apps);
    // UR-FIX-4: the previous user's vault is locked before the next user gets control; signing back in unlocks again.
    if let battalion_host::principal::OnSwitch::Stop(prev) | battalion_host::principal::OnSwitch::KeepRunning(prev) = &on_switch {
        host.vault.lock_user(prev);
    }
    // UR-8A: a guest signing out loses their data: their apps stop, then `users/<guest>/` is wiped (their rows only).
    if let battalion_host::principal::OnSwitch::Stop(prev) | battalion_host::principal::OnSwitch::KeepRunning(prev) = &on_switch {
        let (paths, prev) = (host.paths.clone(), prev.clone());
        if battalion_host::usermgmt::is_guest(&paths, prev.as_str()) {
            let sup = host.sups.for_user(&prev);
            let _ = blocking(move || {
                sup.stop_all();
                battalion_host::usermgmt::wipe_if_guest(&paths, prev.as_str())
            })
            .await;
            battalion_host::oslog::line("login: guest signed out, their data wiped");
        }
    }
    if let battalion_host::principal::OnSwitch::Stop(prev) = &on_switch {
        let sup = host.sups.for_user(prev);
        let _ = blocking(move || sup.stop_all()).await;
    }
    // The sign-in unlocks: whoever signed in is now the session's person.
    *host.login.lock().unwrap_or_else(|p| p.into_inner()) = battalion_host::auth::SessionLock::new();
    crate::access::set_shell_locked(false);
    // UR-FIX-2: the per-user state the shell holds follows the person: window geometry is theirs, the lock indicator shows their vault.
    if let Err(e) = host.windows.set_paths(host.user_paths()).await {
        battalion_host::oslog::line(format!("login: the window state could not follow '{}': {e}", uid.as_str()));
    }
    keystore_changed(app, host);
    battalion_host::oslog::line(format!("login: '{}' signed in", uid.as_str()));
    let _ = app.emit(crate::events::LOGIN_CHANGED, json!({ "user": uid.as_str(), "locked": false }));
    let _ = window.close();
    Ok(json!({ "user": uid.as_str() }))
}

/// The login window says it is finished; the host closes it and tells the shell.
#[tauri::command]
pub async fn os_login_done(window: WebviewWindow, app: AppHandle) -> R<()> {
    if window.label() != crate::access::LOGIN {
        return Err("os_login_done is for the login window only".into());
    }
    let _ = app.emit(crate::events::LOGIN_CHANGED, true);
    window.close().map_err(|e| e.to_string())
}

/// Run the first-run install again (Retry after a failure or while offline). Returns the outcome as text; progress is
/// the `os://first-run` event. A second call while one runs is refused by the Armory's own app lock, not queued.
#[tauri::command]
pub async fn os_first_run_retry(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_first_run_retry").map_err(|e| e.to_string())?;
    let app2 = app.clone();
    let out = blocking(move || crate::host::run_first_run(&app2, &app2.state::<Host>()))
    .await?;
    Ok(json!({"outcome": format!("{out:?}")}))
}

/// BOS-DEFAULT-INF: the apps the first run installed, once (then empty), for the shell's one-line notice.
#[tauri::command]
pub async fn os_take_first_run_notice(window: WebviewWindow, host: State<'_, Host>) -> R<Vec<String>> {
    authorize_shell(window.label(), "os_take_first_run_notice").map_err(|e| e.to_string())?;
    Ok(std::mem::take(&mut *host.first_run_notice.lock().unwrap_or_else(|p| p.into_inner())))
}

// ---- BOS-30: BattalionOS updates itself ------------------------------------------------------------------------------------

fn os_version(app: &AppHandle) -> String {
    app.package_info().version.to_string()
}

/// What the Armory shows about the OS: the version, a newer one if the last check found it, and what the confirm needs to name
/// (apps that report work in flight, apps that will be stopped). Never reads the network.
pub(crate) async fn os_update_json(app: &AppHandle, host: &Host) -> Value {
    let (available, installing, error, refused) = {
        let s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        (s.available.clone(), s.installing, s.error.clone(), s.refused_note.clone())
    };
    let a = host.armory.clone();
    let (busy, running) = blocking(move || (a.os_busy_apps(), a.os_running_apps())).await.unwrap_or_default();
    let a = host.armory.clone();
    let (channel, channels) = blocking(move || (a.os_channel(), a.os_channels())).await.unwrap_or_else(|_| ("stable".into(), battalion_host::armory::osupdate::OS_CHANNELS.to_vec()));
    json!({"current": os_version(app), "available": available.map(|u| json!({"version": u.version, "notes": u.notes})), "installing": installing, "busy": busy, "running": running, "channel": channel, "channels": channels,
        // OS-LOCAL-CHANNEL-2: what the last check could not read, and the last refused installer (version and the real reason).
        "error": error, "refused": refused.map(|(version, reason)| json!({"version": version, "reason": reason}))})
}

/// What the OS knows about its own update now. No network.
#[tauri::command]
pub async fn os_update_state(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_update_state").map_err(|e| e.to_string())?;
    Ok(os_update_json(&app, &host).await)
}

/// Read the OS's own feed. A feed that is missing, 404, offline or broken is not an error here: the Armory keeps working and
/// the answer is what was known before.
#[tauri::command]
pub async fn os_update_check(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_update_check").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_update_check").map_err(|e| e.to_string())?;
    check_os_update(&app, &host).await;
    Ok(os_update_json(&app, &host).await)
}

/// One check of the feed; the result is kept in the host and told to the shell. Used by the command and by the daily timer.
pub async fn check_os_update(app: &AppHandle, host: &Host) {
    let Some(feed) = crate::osupdate::feed() else { return };
    let (a, cur) = (host.armory.clone(), os_version(app));
    let refused = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).refused.clone();
    // BOS-NIGHTLY-CHANNEL-1: the prerelease channel also reads the newest pre-release; stable reads the feed alone, as before.
    // OS-LOCAL-CHANNEL-1: the local channel reads os/latest.json from the local repos; the installer still needs the pinned key.
    // OS-LOCAL-CHANNEL-2: the local channel passes over a bad feed (and an offer refused before) for the next newest valid one,
    // and says what it passed over.
    let list = crate::osupdate::prerelease_list();
    let refused2 = refused.clone();
    let r = blocking(move || {
        let channel = a.os_channel();
        // OS-LOCAL-OFFER-1: stable and prerelease also offer a newer build a local repo holds.
        let r = match (channel.as_str(), list) {
            (battalion_host::armory::osupdate::OS_LOCAL_CHANNEL, _) => a.os_check_local_detail(&feed, &cur, &refused2),
            ("prerelease", Some(l)) => a.os_with_local(a.os_check_prerelease(&feed, &l, &cur), &feed, &cur, &refused2),
            _ => a.os_with_local(a.os_check(&feed, &cur), &feed, &cur, &refused2),
        }
        .map(|c| (c.offer, c.problems));
        // OS-REFUSED-1: a build this OS refused, also in an earlier run (stored in os-update-refused.json), is never offered again.
        let stored = a.os_refused(&feed);
        let r = r.map(|(o, p)| (o.filter(|u| !battalion_host::armory::osupdate::os_is_refused(&stored, u)), p));
        (channel, r)
    })
    .await;
    // Only a real read changes what is known: "nothing newer" clears it, an error (no feed, 404, offline) keeps it.
    {
        let mut s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        match r {
            Ok((channel, Ok((found, problems)))) => {
                // A refused offer is never offered again (stable and prerelease have no other one to fall back to).
                s.available = found.filter(|u| !refused.contains(&u.signature));
                s.error = if problems.is_empty() { None } else { Some(crate::osupdate::short_error(&problems.join("; "))) };
                s.checked_channel = Some(channel);
            }
            Ok((channel, Err(e))) => {
                eprintln!("os update check: {e}");
                s.error = Some(crate::osupdate::short_error(&format!("Could not check for updates: {e}")));
                if s.checked_channel.as_deref() != Some(channel.as_str()) {
                    // What another channel offered is not this channel's.
                    s.available = None;
                }
                s.checked_channel = Some(channel);
            }
            Err(e) => eprintln!("os update check: {e}"),
        }
    }
    let state = os_update_json(app, host).await;
    let _ = app.emit(crate::events::OS_UPDATE, state);
}

/// OS-LOCAL-CHANNEL-2: the OS sources changed (a local repo added, removed, linked, or its files): the channel list the OS row
/// shows may have changed, and so may the effective channel (the last local repo removed puts the OS back on its fallback). On
/// the `local` channel, or when the effective channel is not the one last checked, the OS checks again (the local channel reads
/// only files and loopback); otherwise it only tells the shell and the Armory the new state. No network for an unchanged
/// stable or prerelease channel.
pub async fn os_sources_changed(app: &AppHandle, host: &Host) {
    os_sources_recheck(app, host).await;
    // AUTO-UPDATE-LIVE-1: a build a local repo just published installs now (as the person's setting allows), not at the next
    // timer pass (once a day before): the same pass the timer runs, logged in os-update.log.
    let installing = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).installing;
    if !installing {
        crate::auto_update::tick(app, host, "sources").await;
    }
}

async fn os_sources_recheck(app: &AppHandle, host: &Host) {
    let a = host.armory.clone();
    let channel = blocking(move || a.os_channel()).await.unwrap_or_default();
    let (checked, installing) = {
        let s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        (s.checked_channel.clone(), s.installing)
    };
    if installing {
        return;
    }
    if channel == battalion_host::armory::osupdate::OS_LOCAL_CHANNEL || checked.as_deref().is_some_and(|c| c != channel) {
        if checked.as_deref() != Some(channel.as_str()) {
            host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available = None;
        }
        check_os_update(app, host).await;
    } else {
        // OS-LOCAL-OFFER-1: a local repo's OS feed may have changed: read the files only. A held local offer that is no longer
        // there needs the channel read again (it may have hidden an older channel offer).
        let Some(feed) = crate::osupdate::feed() else { return };
        let (a, cur) = (host.armory.clone(), os_version(app));
        let (held, refused) = {
            let s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
            (s.available.clone(), s.refused.clone())
        };
        let keep = held.clone();
        let merged = blocking(move || a.os_with_local(Ok(keep.filter(|u| !u.from_local_repo)), &feed, &cur, &refused)).await;
        if let (Ok(Ok(m)), true) = (merged, checked.is_some()) {
            if held.as_ref().is_some_and(|h| h.from_local_repo && m.offer.as_ref() != Some(h)) {
                check_os_update(app, host).await;
                return;
            }
            host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available = m.offer;
        }
        let state = os_update_json(app, host).await;
        let _ = app.emit(crate::events::OS_UPDATE, state);
    }
}

/// BOS-NIGHTLY-CHANNEL-1: put the OS on another update channel (`stable` or `prerelease`, the names an app's channel picker
/// uses; OS-LOCAL-CHANNEL-1: or `local` while a local repo is added), then check again at once. What the old channel offered is dropped first, so a stable OS never keeps a pre-release
/// offer. Nothing is installed here; the update itself still needs the person's confirm and the pinned key.
#[tauri::command]
pub async fn os_update_set_channel(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, channel: String) -> R<Value> {
    authorize_shell(window.label(), "os_update_set_channel").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_update_set_channel").map_err(|e| e.to_string())?;
    set_os_channel(&app, &host, channel).await
}

/// The body of `os_update_set_channel` (and `os_armory_os_set_channel`).
pub(crate) async fn set_os_channel(app: &AppHandle, host: &Host, channel: String) -> R<Value> {
    {
        let s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        if s.installing {
            return Err("an update is running".into());
        }
    }
    let a = host.armory.clone();
    blocking(move || a.set_os_channel(&channel)).await?.map_err(|e| e.to_string())?;
    host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available = None;
    check_os_update(app, host).await;
    Ok(os_update_json(app, host).await)
}

/// AUTO-UPDATE-1: the "Install updates automatically" choice of this device: `{os, apps, quietStart, quietEnd, idleOnly, realHome}`.
#[tauri::command]
pub async fn os_auto_update_get(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_auto_update_get").map_err(|e| e.to_string())?;
    let a = host.armory.clone();
    blocking(move || auto_update_json(&a)).await
}

/// AUTO-UPDATE-1: change the choice (any of the fields; the rest stay). Answers the stored choice.
#[tauri::command]
pub async fn os_auto_update_set(window: WebviewWindow, host: State<'_, Host>, os: Option<bool>, apps: Option<bool>, quiet_start: Option<i64>, quiet_end: Option<i64>, idle_only: Option<bool>) -> R<Value> {
    authorize_shell(window.label(), "os_auto_update_set").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_auto_update_set").map_err(|e| e.to_string())?;
    let a = host.armory.clone();
    blocking(move || {
        let mut cur = a.auto_update();
        if let Some(v) = os {
            cur.os = v;
        }
        if let Some(v) = apps {
            cur.apps = v;
        }
        // -1 clears the quiet hours; a value outside 0..=23 is dropped by the store.
        if let (Some(s), Some(e)) = (quiet_start, quiet_end) {
            let h = |x: i64| u8::try_from(x).ok();
            cur.quiet_start = h(s);
            cur.quiet_end = h(e);
        }
        if let Some(v) = idle_only {
            cur.idle_only = v;
        }
        a.set_auto_update(cur).map_err(|e| e.to_string())?;
        Ok::<Value, String>(auto_update_json(&a))
    })
    .await?
}

fn auto_update_json(a: &battalion_host::armory::Armory) -> Value {
    let u = a.auto_update();
    json!({"os": u.os, "apps": u.apps, "quietStart": u.quiet_start, "quietEnd": u.quiet_end, "idleOnly": u.idle_only, "realHome": battalion_host::armory::autoupdate::is_real_home(a.paths())})
}

/// Update BattalionOS: download and verify the signature BEFORE anything stops, then stop every app the normal way, hand over to the
/// installer and end. A bad signature, a broken download or an app that will not stop is an error and the running version, and its
/// apps, are as they were. The installer (per user, no admin) starts the OS again; the apps that ran start again at that start.
#[tauri::command]
pub async fn os_update_install(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_update_install").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_update_install").map_err(|e| e.to_string())?;
    install_os_update(&app, &host).await
}

/// The body of `os_update_install` (and `os_armory_os_install`).
pub async fn install_os_update(app: &AppHandle, host: &Host) -> R<Value> {
    let (upd, feed) = {
        let mut s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        if s.installing {
            return Err("an update is already running".into());
        }
        let upd = s.available.clone().ok_or("there is no newer BattalionOS to install")?;
        s.installing = true;
        (upd, crate::osupdate::feed().ok_or("this build has no update feed")?)
    };
    let feed_kept = feed.clone();
    let a = host.armory.clone();
    let app2 = app.clone();
    let upd2 = upd.clone();
    let r = blocking(move || {
        let mut last = 0u8;
        let r = a.os_prepare(&feed, &upd2, &mut |got, total| {
            let pct = if total > 0 { Some((got.min(total) * 100 / total) as u8) } else { None };
            if pct.is_some() && pct == Some(last) {
                return;
            }
            last = pct.unwrap_or(0);
            let _ = app2.emit(crate::events::ARMORY_PROGRESS, json!({"id": crate::osupdate::OS_ROW, "op": "update", "stage": "download", "bytes": got, "total": if total > 0 { json!(total) } else { Value::Null }, "percent": pct}));
        });
        if r.is_ok() {
            let _ = app2.emit(crate::events::ARMORY_PROGRESS, json!({"id": crate::osupdate::OS_ROW, "op": "update", "stage": "install"}));
        }
        r
    })
    .await?;
    let finish_err = |host: &Host| host.os_update.lock().unwrap_or_else(|p| p.into_inner()).installing = false;
    let (msi, stopped) = match r {
        Ok(x) => x,
        Err(e) => {
            // OS-LOCAL-CHANNEL-2: a refused installer (wrong key, broken signature) clears its offer at once (the "is ready"
            // notice goes), is never offered again, and its real reason is kept for the person. The error ends with a code
            // (`update_refused` / `update_failed`) so the shell never reads the update's own outcome as an Armory that cannot
            // reach the OS.
            let code = crate::osupdate::update_error_code(&e);
            {
                let mut s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
                s.installing = false;
                if code == "update_refused" {
                    if !s.refused.contains(&upd.signature) {
                        s.refused.push(upd.signature.clone());
                    }
                    s.refused_note = Some((upd.version.clone(), e.to_string()));
                    if s.available.as_ref().is_some_and(|a| a.signature == upd.signature) {
                        s.available = None;
                    }
                }
            }
            if code == "update_refused" {
                // OS-REFUSED-1: kept on disk too, so the same build is not offered again after the OS restarts.
                let (a, u, why) = (host.armory.clone(), upd.clone(), e.to_string());
                match blocking(move || a.os_refuse(&feed_kept, &u, &why)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => eprintln!("os update: could not store the refused build: {err}"),
                    Err(err) => eprintln!("os update: could not store the refused build: {err}"),
                }
                // The local channel may hold an older valid build: look again (files only); elsewhere just tell the new state.
                let a = host.armory.clone();
                let local = blocking(move || a.os_channel()).await.is_ok_and(|c| c == battalion_host::armory::osupdate::OS_LOCAL_CHANNEL);
                // OS-LOCAL-OFFER-1: a refused local build on another channel: that channel's own offer comes back.
                if local || upd.from_local_repo {
                    check_os_update(app, host).await;
                } else {
                    let state = os_update_json(app, host).await;
                    let _ = app.emit(crate::events::OS_UPDATE, state);
                }
            }
            return Err(format!("{e} [{code}]"));
        }
    };
    // Every app is stopped. Hand over: a hidden helper outlives this process, waits for it to end, runs the installer and
    // starts the OS again. When it cannot even start, the apps start again here and the OS goes on as it was.
    // BOS-UPDATE-1: the OS ends only once the helper has said it runs; otherwise the apps start again and the error is shown.
    let paths = host.armory.paths().clone();
    let (from, to) = (app.package_info().version.to_string(), upd.version.clone());
    let started = match blocking(move || spawn_installer(&msi, &paths, &from, &to)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(e),
    };
    if let Err(e) = started {
        let a = host.armory.clone();
        let _ = blocking(move || a.os_resume_apps()).await;
        finish_err(host);
        return Err(format!("could not start the installer: {e}"));
    }
    let _ = stopped;
    app.exit(0);
    Ok(json!({"ok": true}))
}

/// BOS-P0-1: the helper is this program, run from a copy in `<home>/staging` (the installer replaces the installed one), with
/// `--bos-os-update` and its inputs in `BOS_UPD_*` (see `update_helper`).
#[cfg(windows)]
fn spawn_installer(msi: &std::path::Path, paths: &battalion_host::Paths, from: &str, to: &str) -> std::io::Result<()> {
    use crate::osupdate::{helper_flags, HELPER_START_TIMEOUT_SECS};
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe()?;
    let logs = paths.logs();
    let _ = std::fs::create_dir_all(&logs);
    // OS-TEST-ISOLATION-1: refuse before anything is copied or started (a sandbox home, a downgrade).
    let guard = crate::update_helper::Plan {
        os_pid: std::process::id(), msi: msi.to_path_buf(), exe: exe.clone(), ready: logs.join("os-update-helper.ready"),
        log: logs.join("os-update.log"), home: paths.root().to_path_buf(), from: from.to_string(), to: to.to_string(), wait_os_ms: 0, health_ms: 0,
    };
    if let Err(why) = crate::update_helper::preflight_here(&guard) {
        battalion_host::oslog::line(format!("update: {why}"));
        return Err(std::io::Error::other(why));
    }
    let helper = paths.staging().join(crate::update_helper::HELPER_EXE);
    std::fs::copy(&exe, &helper)?;
    let ready = logs.join("os-update-helper.ready");
    let _ = std::fs::remove_file(&ready);
    let s = battalion_host::boot::LaunchSettings::load(paths);
    let mut c = std::process::Command::new(&helper);
    c.arg(crate::update_helper::ARG)
        .env("BOS_UPD_PID", std::process::id().to_string())
        .env("BOS_UPD_MSI", msi)
        .env("BOS_UPD_EXE", &exe)
        .env("BOS_UPD_READY", &ready)
        .env("BOS_UPD_LOG", logs.join("os-update.log"))
        .env("BOS_UPD_HOME", paths.root())
        .env("BOS_UPD_FROM", from)
        .env("BOS_UPD_TO", to)
        .env("BOS_UPD_WAIT_MS", s.update_wait_os_ms.to_string())
        .env("BOS_UPD_HEALTH_MS", s.update_health_ms.to_string());
    battalion_host::oslog::line(format!("update: handing over to the installer helper for {from} -> {to}"));
    // A hidden console, its own group, out of any job; a job that forbids breakaway refuses the first try.
    let mut child = match c.creation_flags(helper_flags(true)).spawn() {
        Ok(ch) => ch,
        Err(_) => c.creation_flags(helper_flags(false)).spawn()?,
    };
    let t = std::time::Instant::now();
    while t.elapsed().as_secs() < HELPER_START_TIMEOUT_SECS {
        if ready.is_file() {
            let _ = std::fs::remove_file(&ready);
            return Ok(());
        }
        if let Ok(Some(st)) = child.try_wait() {
            return Err(std::io::Error::other(format!("the installer helper ended before it ran ({st})")));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = child.kill();
    Err(std::io::Error::other(format!("the installer helper did not start within {HELPER_START_TIMEOUT_SECS} s")))
}

#[cfg(not(windows))]
fn spawn_installer(_msi: &std::path::Path, _paths: &battalion_host::Paths, _from: &str, _to: &str) -> std::io::Result<()> {
    Err(std::io::Error::other("updating BattalionOS in place is only done on Windows for now"))
}

// ---- OS-WINDOW-1 (WM-2): the window calls ----
// `os_win_*` are for an app's own window (`app-<id>`, or a native `win-<app>-<n>`): the app is the label's. `os_frame_win_*` are
// main only and serve a page in a frame (the shell names the app of the frame, never the message). Every call checks the `window`
// permission of the app's installed manifest, read at each call; the rules are in `win_calls.rs`.

/// The surface an inline window lives in: the OS window's client area, in logical pixels.
fn win_surface(app: &AppHandle) -> battalion_app_api::geometry::Surface {
    let size = app.get_webview_window(crate::access::MAIN).and_then(|w| {
        let s = w.inner_size().ok()?;
        let f = w.scale_factor().ok()?;
        Some((s.width as f64 / f, s.height as f64 / f))
    });
    let (w, h) = size.filter(|(w, h)| *w > 0.0 && *h > 0.0).unwrap_or((1200.0, 800.0));
    battalion_app_api::geometry::Surface::sized(w, h)
}

/// `os://win` to the owning app's windows only: the shell (it forwards to that app's frames, `{bos:1, event:"os_win", ...}`),
/// the app's own window and its native windows. Never to another app's window.
pub(crate) fn emit_win(app: &AppHandle, id: &str, ev: Value) {
    let mut payload = json!({"bos": 1, "event": "os_win", "id": id});
    if let (Some(p), Value::Object(e)) = (payload.as_object_mut(), ev) {
        p.extend(e);
    }
    let own_app = format!("{}{id}", crate::access::APP_PREFIX);
    let own_win = format!("{}{id}-", crate::access::WIN_PREFIX);
    for label in app.webview_windows().into_keys() {
        let native_of_id = label.strip_prefix(&own_win).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if label == crate::access::MAIN || label == own_app || native_of_id {
            let _ = app.emit_to(label.as_str(), crate::events::WIN, payload.clone());
        }
    }
}

/// WM-6: does this OS open windows of its own (`native`)? A phone opens them as a slot view.
const OS_WINDOWS: bool = cfg!(not(any(target_os = "android", target_os = "ios")));

async fn win_run(app: &AppHandle, host: &Host, id: &str, cmd: &'static str, args: Value) -> R<Value> {
    win_run_as(app, host, id, cmd, args, false).await
}

/// `win_run` as the app (`os` false: its `window` permission, no `bos:` keys) or as the OS (`os` true, WINDOW-MODEL-1: the shell
/// acting on any window of the app, its main window included, from the OS's own taskbar and chrome).
async fn win_run_as(app: &AppHandle, host: &Host, id: &str, cmd: &'static str, args: Value, os: bool) -> R<Value> {
    use crate::native::{self, NativeWindows, Step};
    crate::access::app_label(id).map_err(|e| e.to_string())?;
    // OS-WINMODE-1: the app's ui.window presentations are read with the permissions (the installed manifest, at every call). The
    // OS's own calls need no permission; an app the OS cannot read a manifest for gets none (every window a `window`).
    let (perms, policy) = {
        let (paths, id2) = (host.paths.clone(), id.to_string());
        blocking(move || -> Result<(Vec<String>, crate::win_calls::Policy), String> {
            match crate::host::manifest_of(&paths, &id2) {
                Ok(m) => Ok((if os { Vec::new() } else { m.granted_permissions() }, crate::win_calls::Policy::of(&m))),
                Err(_) if os => Ok((Vec::new(), crate::win_calls::Policy::default())),
                Err(e) => Err(e),
            }
        })
        .await??
    };
    let engine = crate::native_tauri::TauriNative(app.clone());
    // A native window lives on a monitor, not in the OS window: its surface is that monitor's work area (the saved one while it is
    // attached, else the primary), so a window whose monitor is gone is clamped back on screen.
    let mut surface = win_surface(app);
    let mut monitor = None;
    let mut args = args;
    if cmd == crate::win_calls::OPEN && OS_WINDOWS {
        let key = args.get("key").and_then(Value::as_str).unwrap_or_default().to_string();
        let saved = host.windows.saved(id).await.ok().and_then(|m| m.get(&key).cloned());
        let asked = args.get("kind").and_then(Value::as_str);
        if asked == Some("native") || (asked.is_none() && saved.as_ref().is_some_and(|s| s.kind == crate::windows::Kind::Native)) {
            let monitors = engine.monitors();
            if let Some(m) = native::pick_monitor(saved.as_ref(), &monitors) {
                surface = m.work;
                if args.get("bounds").is_none_or(Value::is_null) {
                    args["bounds"] = serde_json::to_value(native::default_bounds(&m.work)).map_err(|e| e.to_string())?;
                }
                monitor = Some(m.name.clone());
            }
        }
    }
    let before = match args.get("wid").and_then(Value::as_str) {
        Some(wid) => host.windows.list(Some(id)).await.map_err(|e| e.to_string())?.into_iter().find(|w| w.wid == wid),
        None => None,
    };
    let done = if os {
        crate::win_calls::call_os_with(&host.windows, id, cmd, &args, surface, OS_WINDOWS, &policy).await?
    } else {
        crate::win_calls::call_with(&host.windows, id, &perms, cmd, &args, surface, OS_WINDOWS, &policy).await?
    };
    match native::step(cmd, &args, &done.result, before.as_ref()) {
        Some(Step::Create { wid }) => open_native(&engine, host, id, &wid, monitor).await?,
        Some(Step::Close(n)) => engine.close(&n),
        Some(Step::State(n, s)) => engine.set_state(&n, s),
        Some(Step::Badge(n, b)) => engine.set_badge(&n, b.as_deref()),
        None => {}
    }
    if let Some(ev) = done.event {
        emit_win(app, id, ev);
    }
    if crate::windows::closing_exits_app(cmd, before.as_ref()) {
        exit_app(app, id);
    }
    let mut result = done.result;
    if cmd == crate::win_calls::LIST {
        add_memory(&engine, &mut result).await;
    }
    Ok(result)
}

/// WM-7 (POPOUT-1: users see what each window costs): `memoryMb` on each native window of an `os_win_list` answer, where the
/// engine tells it. Asked in parallel, each with a short wait, so a slow runtime never holds the list.
async fn add_memory(engine: &crate::native_tauri::TauriNative, result: &mut Value) {
    use crate::native::NativeWindows;
    let Some(m) = engine.memory_level() else { return };
    let Some(list) = result.as_array_mut() else { return };
    let mut asks = Vec::new();
    for (i, w) in list.iter().enumerate() {
        if w.get("kind").and_then(Value::as_str) != Some("native") {
            continue;
        }
        let Some(n) = w.get("wid").and_then(Value::as_str).and_then(crate::native::label_of) else { continue };
        let (tx, rx) = tokio::sync::oneshot::channel();
        m.memory_mb(&n, Box::new(move |mb| {
            let _ = tx.send(mb);
        }));
        asks.push((i, rx));
    }
    for (i, rx) in asks {
        if let Ok(Ok(Some(mb))) = tokio::time::timeout(std::time::Duration::from_millis(1500), rx).await {
            list[i]["memoryMb"] = json!(mb);
        }
    }
}

/// WM-6: put native window `wid` (already in the table) on screen: the OS host page with one frame of the app at its route, in the
/// app's own webview data directory (the same one `open_app_window` uses). A window that cannot be made leaves the table again.
async fn open_native(engine: &crate::native_tauri::TauriNative, host: &Host, id: &str, wid: &str, monitor: Option<String>) -> R<()> {
    use crate::native::{self, NativeWindows};
    let w = host.windows.list(Some(id)).await.map_err(|e| e.to_string())?.into_iter().find(|w| w.wid == wid).ok_or_else(|| format!("no window {wid}"))?;
    let label = native::label_of(wid).ok_or_else(|| format!("no window {wid}"))?;
    let made: R<native::NativeId> = async {
        let (paths, sup, pages, id2) = (host.user_paths(), host.sup.clone(), host.pages.clone(), id.to_string());
        let page = blocking(move || crate::host::page_of(&paths, &sup, &pages, &id2)).await??;
        let data_dir = host.user_paths().webview_dir(id).map_err(|e| e.0)?;
        let route = w.route.clone().unwrap_or_else(|| "/".into());
        let script = native::host_script(id, wid, &w.title, &page.origin, &route);
        let title = if w.title.is_empty() { id.to_string() } else { w.title.clone() };
        let icon = crate::host::app_icon_path(&host.paths, id);
        let spec = native::NativeSpec { id: label, app: id.into(), wid: wid.into(), title, script, bounds: w.bounds, state: w.state, data_dir, icon };
        engine.create(&spec)
    }
    .await;
    match made {
        Ok(_) => {
            if monitor.is_some() {
                let _ = host.windows.update(id, wid, crate::windows::Patch { monitor, ..Default::default() }).await;
            }
            Ok(())
        }
        Err(e) => {
            let _ = host.windows.close(id, wid).await;
            Err(format!("the window could not be opened: {e}"))
        }
    }
}

/// WM-6: app `id` stopped: its native windows close (their geometry stays saved) and its frames hear `closed` for each.
async fn close_native_of(app: &AppHandle, host: &Host, id: &str) {
    use crate::native::NativeWindows;
    let engine = crate::native_tauri::TauriNative(app.clone());
    for w in host.windows.app_stopped(id).await.unwrap_or_default() {
        // WM-8: a float lives in the shell, which drops it on `closed`; a native one is closed on screen here.
        if w.kind == crate::windows::Kind::Native {
            if let Some(n) = crate::native::label_of(&w.wid) {
                engine.close(&n);
            }
        }
        emit_win(app, id, json!({"wid": w.wid, "change": "closed"}));
    }
}

/// WM-6 `bos.windows.restoreOnStart`: app `id` started; reopen the native windows it had (route and geometry are saved).
async fn restore_native_of(app: &AppHandle, host: &Host, id: &str) {
    if !OS_WINDOWS || !crate::windows::WindowSettings::load(&host.paths).restore_on_start {
        return;
    }
    let saved = host.windows.saved(id).await.unwrap_or_default();
    for (key, s) in saved.into_iter().filter(|(_, s)| s.kind == crate::windows::Kind::Native && s.route.is_some()) {
        let args = json!({"key": key, "kind": "native", "title": s.title, "route": s.route});
        if let Err(e) = Box::pin(win_run(app, host, id, crate::win_calls::OPEN, args)).await {
            eprintln!("restore window {key} of {id}: {e}");
        }
    }
}

/// Open a window of the calling app (`key` already open: focus it). `{wid, kind, state, bounds, restored}`.
#[tauri::command]
pub async fn os_win_open(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, key: String, kind: Option<Value>, title: Option<String>, icon: Option<String>, route: Option<String>, bounds: Option<Value>, state: Option<Value>) -> R<Value> {
    let id = crate::access::authorize_win_caller(window.label(), "os_win_open").map_err(|e| e.to_string())?;
    let args = json!({"key": key, "kind": kind, "title": title.unwrap_or_default(), "icon": icon, "route": route, "bounds": bounds, "state": state});
    win_run(&app, &host, &id, crate::win_calls::OPEN, args).await
}

#[tauri::command]
pub async fn os_win_close(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, wid: String) -> R<Value> {
    let id = crate::access::authorize_win_caller(window.label(), "os_win_close").map_err(|e| e.to_string())?;
    win_run(&app, &host, &id, crate::win_calls::CLOSE, json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_minimize(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, wid: String) -> R<Value> {
    let id = crate::access::authorize_win_caller(window.label(), "os_win_minimize").map_err(|e| e.to_string())?;
    win_run(&app, &host, &id, crate::win_calls::MINIMIZE, json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_restore(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, wid: String) -> R<Value> {
    let id = crate::access::authorize_win_caller(window.label(), "os_win_restore").map_err(|e| e.to_string())?;
    win_run(&app, &host, &id, crate::win_calls::RESTORE, json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_maximize(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, wid: String) -> R<Value> {
    let id = crate::access::authorize_win_caller(window.label(), "os_win_maximize").map_err(|e| e.to_string())?;
    win_run(&app, &host, &id, crate::win_calls::MAXIMIZE, json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_focus(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, wid: String) -> R<Value> {
    let id = crate::access::authorize_win_caller(window.label(), "os_win_focus").map_err(|e| e.to_string())?;
    win_run(&app, &host, &id, crate::win_calls::FOCUS, json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_snap(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, wid: String, zone: String) -> R<Value> {
    let id = crate::access::authorize_win_caller(window.label(), "os_win_snap").map_err(|e| e.to_string())?;
    win_run(&app, &host, &id, crate::win_calls::SNAP, json!({"wid": wid, "zone": zone})).await
}

/// Title, icon, badge (`null` clears it), attention, and bounds (inline only). Absent fields stay as they are.
#[tauri::command]
pub async fn os_win_set(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, wid: String, title: Option<String>, icon: Option<String>, badge: Option<Value>, attention: Option<bool>, bounds: Option<Value>) -> R<Value> {
    let id = crate::access::authorize_win_caller(window.label(), "os_win_set").map_err(|e| e.to_string())?;
    let mut args = json!({"wid": wid});
    for (k, v) in [("title", title.map(Value::from)), ("icon", icon.map(Value::from)), ("badge", badge), ("attention", attention.map(Value::from)), ("bounds", bounds)] {
        if let Some(v) = v {
            args[k] = v;
        }
    }
    win_run(&app, &host, &id, crate::win_calls::SET, args).await
}

/// The calling app's own windows, in z order.
#[tauri::command]
pub async fn os_win_list(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    let id = crate::access::authorize_win_caller(window.label(), "os_win_list").map_err(|e| e.to_string())?;
    win_run(&app, &host, &id, crate::win_calls::LIST, json!({})).await
}

/// The shell's half for a page in a frame: `args` are the page's, the app `id` is the frame's. Main only.
async fn frame_win(app: &AppHandle, host: &State<'_, Host>, cmd: &'static str, id: &str, args: Option<Value>) -> R<Value> {
    let mut args = args.filter(|a| a.is_object()).unwrap_or_else(|| json!({}));
    if let Some(o) = args.as_object_mut() {
        o.remove("id"); // the app is the frame's, never the message's
    }
    win_run(app, host, id, cmd, args).await
}

#[tauri::command]
pub async fn os_frame_win_open(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_win_open").map_err(|e| e.to_string())?;
    frame_win(&app, &host, crate::win_calls::OPEN, &id, args).await
}

#[tauri::command]
pub async fn os_frame_win_close(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_win_close").map_err(|e| e.to_string())?;
    frame_win(&app, &host, crate::win_calls::CLOSE, &id, args).await
}

#[tauri::command]
pub async fn os_frame_win_minimize(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_win_minimize").map_err(|e| e.to_string())?;
    frame_win(&app, &host, crate::win_calls::MINIMIZE, &id, args).await
}

#[tauri::command]
pub async fn os_frame_win_restore(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_win_restore").map_err(|e| e.to_string())?;
    frame_win(&app, &host, crate::win_calls::RESTORE, &id, args).await
}

#[tauri::command]
pub async fn os_frame_win_maximize(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_win_maximize").map_err(|e| e.to_string())?;
    frame_win(&app, &host, crate::win_calls::MAXIMIZE, &id, args).await
}

#[tauri::command]
pub async fn os_frame_win_focus(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_win_focus").map_err(|e| e.to_string())?;
    frame_win(&app, &host, crate::win_calls::FOCUS, &id, args).await
}

#[tauri::command]
pub async fn os_frame_win_snap(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_win_snap").map_err(|e| e.to_string())?;
    frame_win(&app, &host, crate::win_calls::SNAP, &id, args).await
}

#[tauri::command]
pub async fn os_frame_win_set(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_win_set").map_err(|e| e.to_string())?;
    frame_win(&app, &host, crate::win_calls::SET, &id, args).await
}

#[tauri::command]
pub async fn os_frame_win_list(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    authorize_shell(window.label(), "os_frame_win_list").map_err(|e| e.to_string())?;
    frame_win(&app, &host, crate::win_calls::LIST, &id, args).await
}

/// WM-8: the shell moved or resized float window `wid` of app `id` (drag, resize, snap-off). Main only: the OS draws floats, an app
/// never moves one itself. `{state, bounds}`; the app's frames hear `os_win` `state`.
#[tauri::command]
pub async fn os_shell_win_bounds(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, wid: String, bounds: battalion_app_api::geometry::Rect) -> R<Value> {
    authorize_shell(window.label(), "os_shell_win_bounds").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let done = crate::win_calls::shell_bounds(&host.windows, &id, &wid, bounds, win_surface(&app)).await?;
    if let Some(ev) = done.event {
        emit_win(&app, &id, ev);
    }
    Ok(done.result)
}

/// WM-8 (owner 11-28): "Pop out to its own window" on a float's title bar: the float closes and a native window of the same key,
/// route and size opens (the WM-6 kind). Main only. Answers the native window's `os_win_open` result.
#[tauri::command]
pub async fn os_shell_win_pop_out(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, wid: String) -> R<Value> {
    authorize_shell(window.label(), "os_shell_win_pop_out").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    if !OS_WINDOWS {
        return Err("this device has no windows of its own".into());
    }
    let (args, done) = crate::win_calls::pop_out(&host.windows, &id, &wid).await?;
    if let Some(ev) = done.event {
        emit_win(&app, &id, ev);
    }
    // WINDOW-MODEL-1: a main window pops out as the OS's (its `bos:main` key, no `window` permission asked).
    let main = args.get("main").and_then(Value::as_bool).unwrap_or(false);
    win_run_as(&app, &host, &id, crate::win_calls::OPEN, args, main).await
}

/// WINDOW-MODEL-1: open app `id`'s main window from its installed `ui.window` (mode `fill` | `windowed` | `external`, size, chrome,
/// taskbar), or bring the open one forward (a minimized one is restored). Main only; the OS owns every app's main window, so no
/// `window` permission is asked. Answers the window row.
#[tauri::command]
pub async fn os_shell_win_main(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_shell_win_main").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let open = host.windows.list(Some(&id)).await.map_err(|e| e.to_string())?.into_iter().find(|w| w.main);
    match open {
        Some(w) => {
            win_run_as(&app, &host, &id, crate::win_calls::FOCUS, json!({"wid": w.wid}), true).await?;
        }
        None => {
            let (paths, id2) = (host.paths.clone(), id.clone());
            let m = blocking(move || crate::host::manifest_of(&paths, &id2)).await??;
            let ui = m.ui.as_ref().ok_or_else(|| format!("app '{id}' has no window"))?;
            let args = crate::win_calls::main_open_args(ui, &m.name);
            win_run_as(&app, &host, &id, crate::win_calls::OPEN, args, true).await?;
        }
    }
    let w = host.windows.list(Some(&id)).await.map_err(|e| e.to_string())?.into_iter().find(|w| w.main).ok_or_else(|| format!("app '{id}' has no main window"))?;
    serde_json::to_value(w).map_err(|e| e.to_string())
}

/// WINDOW-MODEL-1: the OS's own window call on a window of app `id` (the taskbar and the chrome the shell draws: focus, minimize,
/// restore, maximize, snap, close, list). Main, and (BOS-WINCHROME-1) the OS bar of a native window for that one window's
/// [crate::win_calls::CHROME] calls. As the OS, it needs no `window` permission of the app, so an app that never asked for windows
/// still has its windows listed, minimized, maximized and closed. `os_win_open` is not served here (`os_shell_win_main` opens).
#[tauri::command]
pub async fn os_shell_win(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    let native = window.label().starts_with(crate::access::WIN_PREFIX);
    if !native {
        authorize_shell(window.label(), "os_shell_win").map_err(|e| e.to_string())?;
    }
    let cmd: &'static str = crate::win_calls::COMMANDS.iter().copied().find(|c| *c == cmd && *c != crate::win_calls::OPEN).ok_or_else(|| format!("'{cmd}' is not a window call the OS makes here"))?;
    let mut args = args.filter(|a| a.is_object()).unwrap_or_else(|| json!({}));
    if let Some(o) = args.as_object_mut() {
        o.remove("id");
    }
    // OS-WINMODE-1: the window's menu switches its presentation; that is the only os_win_set the OS makes here.
    if cmd == crate::win_calls::SET && (native || !crate::win_calls::shell_set_ok(&args)) {
        return Err("os_shell_win: os_win_set is served for a presentation change only".into());
    }
    if native {
        crate::win_calls::own_chrome(window.label(), &id, cmd, &args)?;
    }
    win_run_as(&app, &host, &id, cmd, args, true).await
}

/// `stable` when the app has it, else its first channel.
fn default_channel(app: &battalion_app_api::CatalogApp) -> &str {
    battalion_host::armory::default_channel(app)
}

// ---- LOCAL-REPO-1: local repos -----------------------------------------------------------------

fn repo_json(r: &battalion_host::armory::LocalRepo) -> Value {
    json!({"name": r.name, "path": r.dir.display().to_string(), "registered": r.registered, "linked": r.link.is_some()})
}

#[tauri::command]
pub async fn os_local_repos(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_local_repos").map_err(|e| e.to_string())?;
    local_repos(&host).await
}

/// The body of `os_local_repos` (and `os_armory_local_repos`).
pub(crate) async fn local_repos(host: &Host) -> R<Value> {
    let a = host.armory.clone();
    let repos = blocking(move || a.local_repos()).await?;
    Ok(json!({"repos": repos.iter().map(repo_json).collect::<Vec<_>>(), "label": battalion_host::armory::LOCAL_LABEL}))
}

#[tauri::command]
pub async fn os_local_repo_add(window: WebviewWindow, host: State<'_, Host>, name: String) -> R<Value> {
    authorize_shell(window.label(), "os_local_repo_add").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_local_repo_add").map_err(|e| e.to_string())?;
    local_repo_add(&host, name).await
}

/// The body of `os_local_repo_add` (and `os_armory_local_repo_add`).
pub(crate) async fn local_repo_add(host: &Host, name: String) -> R<Value> {
    let a = host.armory.clone();
    let r = blocking(move || a.add_local_repo(&name)).await?.map_err(|e| e.to_string())?;
    crate::sources::nudge(crate::sources::Nudge::Local);
    Ok(repo_json(&r))
}

#[tauri::command]
pub async fn os_local_repo_rename(window: WebviewWindow, host: State<'_, Host>, name: String, new_name: String) -> R<Value> {
    authorize_shell(window.label(), "os_local_repo_rename").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_local_repo_rename").map_err(|e| e.to_string())?;
    local_repo_rename(&host, name, new_name).await
}

/// The body of `os_local_repo_rename` (and `os_armory_local_repo_rename`).
pub(crate) async fn local_repo_rename(host: &Host, name: String, new_name: String) -> R<Value> {
    let a = host.armory.clone();
    let r = blocking(move || a.rename_local_repo(&name, &new_name)).await?.map_err(|e| e.to_string())?;
    crate::sources::nudge(crate::sources::Nudge::Local);
    Ok(repo_json(&r))
}

#[tauri::command]
pub async fn os_local_repo_remove(window: WebviewWindow, host: State<'_, Host>, name: String) -> R<Value> {
    authorize_shell(window.label(), "os_local_repo_remove").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_local_repo_remove").map_err(|e| e.to_string())?;
    local_repo_remove(&host, name).await
}

/// The body of `os_local_repo_remove` (and `os_armory_local_repo_remove`).
pub(crate) async fn local_repo_remove(host: &Host, name: String) -> R<Value> {
    let a = host.armory.clone();
    blocking(move || a.remove_local_repo(&name)).await?.map_err(|e| e.to_string())?;
    crate::sources::nudge(crate::sources::Nudge::Local);
    Ok(json!({"ok": true}))
}

// ---- PCREPO-1/2: share "My apps" with paired phones -------------------------------------------------------------
// Shell-only commands (PCREPO-3 draws them in Settings > Your phone). Answers are the serialised pcrepo types (camelCase).

#[tauri::command]
pub async fn os_pc_repo_status(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_status").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    Ok(json!(blocking(move || pc.status()).await?))
}

/// Turns sharing on or off; `lan` is the LAN opt-in (ignored while `enabled` is false). DEV-INSTALL-1: `localRepos`, when given,
/// sets "Share my local repos with my phone" (the PC's other local repos are served too; off by default).
#[tauri::command]
pub async fn os_pc_repo_set(window: WebviewWindow, host: State<'_, Host>, enabled: bool, lan: Option<bool>, local_repos: Option<bool>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_set").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_repo_set").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    Ok(json!(blocking(move || {
        if let Some(on) = local_repos {
            pc.set_local_repos(on)?;
        }
        pc.set_sharing(enabled, lan.unwrap_or(false))
    })
    .await?
    .map_err(|e| e.to_string())?))
}

/// A new one-time code and the short `battalion://pair?v=2` QR payload (PCREPO-8).
#[tauri::command]
pub async fn os_pc_repo_pair(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_pair").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_repo_pair").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    Ok(json!(blocking(move || pc.pair()).await?.map_err(|e| e.to_string())?))
}

/// The pairing dialog closed: the live code is dropped.
#[tauri::command]
pub async fn os_pc_repo_pair_cancel(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_pair_cancel").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_repo_pair_cancel").map_err(|e| e.to_string())?;
    host.pc_repo.cancel_pair();
    Ok(json!({"ok": true}))
}

#[tauri::command]
pub async fn os_pc_repo_devices(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_devices").map_err(|e| e.to_string())?;
    Ok(json!({"devices": host.pc_repo.devices()}))
}

#[tauri::command]
pub async fn os_pc_repo_revoke(window: WebviewWindow, host: State<'_, Host>, device_id: String) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_revoke").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_repo_revoke").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    let removed = blocking(move || pc.revoke(&device_id)).await?.map_err(|e| e.to_string())?;
    Ok(json!({"removed": removed}))
}

/// "Reset phone sharing": every device is removed and the TLS certificate is re-made (phones must pair again).
#[tauri::command]
pub async fn os_pc_repo_reset(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_reset").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_repo_reset").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    Ok(json!(blocking(move || pc.reset()).await?.map_err(|e| e.to_string())?))
}

/// PUSH-1: "Send notifications to my phone" on or off (sharing itself is not changed). Answers the status.
#[tauri::command]
pub async fn os_pc_repo_notices(window: WebviewWindow, host: State<'_, Host>, enabled: bool) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_notices").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    Ok(json!(blocking(move || pc.set_notices(enabled)).await?.map_err(|e| e.to_string())?))
}

/// PUSH-1: "Send a test to your phone": queues a test notice for every paired phone; `{phones}` is how many will get it.
/// Refused in a plain sentence when sharing or the notices switch is off, or no phone is paired.
#[tauri::command]
pub async fn os_pc_repo_test_notice(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_test_notice").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    let phones = blocking(move || pc.send_test()).await?.map_err(|e| e.to_string())?;
    Ok(json!({"phones": phones}))
}

// ---- REMOTE-APPROVE-1: approve installs from the paired phone ----------------------------------------------------------------

/// REMOTE-APPROVE-1: "Approve installs from this phone" for paired device `deviceId` (off by default), or with `kind`
/// "requests" OS-APPROVE-REMOTE-1's "Approve app requests from this phone" (on by default). Off also rejects the answers of
/// that kind it sent that were not acted on yet. Answers the device list.
#[tauri::command]
pub async fn os_pc_repo_device_approve(window: WebviewWindow, host: State<'_, Host>, device_id: String, enabled: bool, kind: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_device_approve").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_repo_device_approve").map_err(|e| e.to_string())?;
    use battalion_host::armory::pcrepo::approvals::Gate;
    // OS-APPROVE-REMOTE-1: `kind` "requests" = "Approve app requests from this phone"; absent or "installs" = the install switch.
    let gate = match kind.as_deref() {
        None | Some("installs") => Gate::Installs,
        Some("requests") => Gate::Requests,
        Some(k) => return Err(format!("unknown approval switch '{k}' (installs or requests) [bad_args]")),
    };
    let pc = host.pc_repo.clone();
    let found = blocking(move || pc.set_device_gate(&device_id, gate, enabled)).await?.map_err(|e| e.to_string())?;
    if !found {
        return Err("no such paired phone [not_found]".into());
    }
    Ok(json!({"devices": host.pc_repo.devices()}))
}

/// REMOTE-APPROVE-1: the requests waiting for a phone's answer and the newest audit lines (who approved what, and when).
#[tauri::command]
pub async fn os_pc_repo_approvals(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_repo_approvals").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    let (pending, audit) = blocking(move || (pc.pending_approvals(), pc.approvals_audit(50))).await?;
    Ok(json!({"pending": pending, "audit": audit}))
}

/// REMOTE-APPROVE-1 (phone): the install requests every paired PC holds for this phone (`{enabled: [pcId], requests: [..]}`).
#[tauri::command]
pub async fn os_pc_approvals(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_approvals").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    Ok(json!(blocking(move || battalion_host::armory::pcsource::fetch_pc_approvals(&paths)).await?))
}

/// REMOTE-APPROVE-1 (phone): the person's Approve / Decline on request `rid` of PC `pc`. The request is read again from the
/// PC (the phone signs exactly what the PC holds), then the decision is signed with this phone's own device key and sent.
#[tauri::command]
pub async fn os_pc_approval_answer(window: WebviewWindow, host: State<'_, Host>, pc: String, rid: String, approve: bool) -> R<Value> {
    authorize_shell(window.label(), "os_pc_approval_answer").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_approval_answer").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    blocking(move || {
        use battalion_host::armory::pcsource::{answer_pc_approval, fetch_pc_approvals};
        let req = fetch_pc_approvals(&paths).requests.into_iter().find(|r| r.pc == pc && r.request.rid == rid).ok_or_else(|| "this request was already answered, on the PC or another phone".to_string())?;
        answer_pc_approval(&paths, &pc, &req.request, approve).map_err(|e| e.to_string())?;
        Ok::<Value, String>(json!({"state": "sent", "approve": approve, "name": req.request.name, "pcName": req.pc_name}))
    })
    .await?
}

// ---- ARMORY-LOCAL-2: install from a folder, linked local repos ---------------------------------------------------

/// `os_list_apps` `local`: where an app installed from a folder came from, and how it was signed.
fn folder_of(app: &battalion_host::armory::InstalledApp) -> Value {
    let battalion_host::armory::InstalledApp { local: from_folder, .. } = app;
    from_folder.as_ref().map_or(Value::Null, |f| json!({"path": f.path, "signing": f.signing}))
}

/// The native folder (or file) picker of the shell window; `None` when cancelled.
async fn shell_pick(window: &WebviewWindow, file: bool, title: &str) -> R<Option<String>> {
    let w = window.clone();
    let title = title.to_string();
    #[cfg(target_os = "android")]
    {
        let _ = (w, title, file);
        Err("choosing a folder is not available on this device yet [not_available]".into())
    }
    #[cfg(not(target_os = "android"))]
    {
        let picked = blocking(move || {
            let d = rfd::FileDialog::new().set_title(title).set_parent(&w);
            if file { d.add_filter("BattalionOS app package", &["bosapp"]).pick_file() } else { d.pick_folder() }
        })
        .await?;
        Ok(picked.map(|p| p.to_string_lossy().into_owned()))
    }
}

/// "Install from folder…": `path` (else the picker: a folder, or a package file with `file`). The answer is
/// `{ok, id, version, from, signing}`, `{cancelled}`, or `{confirm: "unsigned"|"replacesCatalog", message, path}`:
/// call again with that `path` and `allowUnsigned` / `replaceCatalog` once the person agreed.
#[tauri::command]
pub async fn os_install_from_folder(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, path: Option<String>, file: Option<bool>, allow_unsigned: Option<bool>, replace_catalog: Option<bool>) -> R<Value> {
    authorize_shell(window.label(), "os_install_from_folder").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_install_from_folder").map_err(|e| e.to_string())?;
    // DEV-INSTALL-1: on a phone a package file comes from outside (open with, share, the picker), so it needs Developer installs.
    #[cfg(target_os = "android")]
    {
        let a = host.armory.clone();
        if !blocking(move || a.developer_installs()).await? {
            return Err("turn on Developer installs (Armory > Your PC) to install an app from a file [developer_installs_off]".into());
        }
    }
    let path = match path {
        Some(p) => p,
        None => match shell_pick(&window, file.unwrap_or(false), "Install an app from a folder").await? {
            Some(p) => p,
            None => return Ok(json!({"cancelled": true})),
        },
    };
    install_from_folder(&app, &host, path, allow_unsigned, replace_catalog).await
}

/// The body of `os_install_from_folder` once the path is known (and `os_armory_install_from_folder`, whose page picks the path
/// itself with `os_pick_folder` / `os_pick_file`).
pub(crate) async fn install_from_folder(app: &AppHandle, host: &Host, path: String, allow_unsigned: Option<bool>, replace_catalog: Option<bool>) -> R<Value> {
    let a = host.armory.clone();
    let opts = battalion_host::armory::FolderOptions { allow_unsigned: allow_unsigned.unwrap_or(false), replace_catalog: replace_catalog.unwrap_or(false) };
    let p2 = path.clone();
    let r = blocking(move || a.install_from_path(std::path::Path::new(&p2), &opts)).await?;
    use battalion_host::armory::{ArmoryError, Confirm};
    match r {
        Ok(done) => {
            // REF-AFTER-2: picked again over an installed app (`from` set), its open window reopens on the new files.
            after_change(app, host, change_of(&done.id, done.from.as_deref(), Some(&done.version))).await;
            Ok(json!({"ok": true, "id": done.id, "version": done.version, "from": done.from, "signing": done.signing}))
        }
        Err(ArmoryError::NeedsConfirm(c)) => {
            let kind = match &c {
                Confirm::Unsigned { .. } => "unsigned",
                Confirm::ReplacesCatalog { .. } => "replacesCatalog",
                Confirm::ReplacesPublisher { .. } => "replacesPublisher",
                Confirm::TrustsSource { .. } => "trustsSource",
            };
            Ok(json!({"confirm": kind, "message": c.to_string(), "path": path}))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Add a folder kept elsewhere (a local checkout with catalog.json) as a local repo: `path`, else the folder picker.
#[tauri::command]
pub async fn os_local_repo_link(window: WebviewWindow, host: State<'_, Host>, name: String, path: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_local_repo_link").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_local_repo_link").map_err(|e| e.to_string())?;
    let path = match path {
        Some(p) => p,
        None => match shell_pick(&window, false, "Choose a local repo folder (with catalog.json)").await? {
            Some(p) => p,
            None => return Ok(json!({"cancelled": true})),
        },
    };
    local_repo_link(&host, name, path).await
}

/// The body of `os_local_repo_link` once the path is known (and `os_armory_local_repo_link`).
pub(crate) async fn local_repo_link(host: &Host, name: String, path: String) -> R<Value> {
    let a = host.armory.clone();
    let r = blocking(move || a.link_local_repo(&name, std::path::Path::new(&path))).await?.map_err(|e| e.to_string())?;
    crate::sources::nudge(crate::sources::Nudge::Local);
    Ok(repo_json(&r))
}

// ---- PCREPO-4: "Your PC", the phone's paired PC as an Armory source ---------------------------------------------------------------

fn pc_json(l: &battalion_host::armory::PcListing) -> Value {
    json!(l)
}

/// The paired PCs, as last seen (no network), and the pcRepo settings the shell needs.
#[tauri::command]
pub async fn os_pc_sources(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_sources").map_err(|e| e.to_string())?;
    pc_sources(&host).await
}

/// The body of `os_pc_sources` (and `os_armory_pc_sources`).
pub(crate) async fn pc_sources(host: &Host) -> R<Value> {
    let a = host.armory.clone();
    let (list, s, dev) = blocking(move || (a.pc_status(), battalion_host::armory::PcRepoSettings::load(a.paths()), a.developer_installs())).await?;
    Ok(json!({"sources": list.iter().map(pc_json).collect::<Vec<_>>(), "autoUpdate": s.auto_update, "pollMinutes": s.poll_minutes, "developerInstalls": dev}))
}

/// DEV-INSTALL-1: "Developer installs" on this device (os.json `armory.developerInstalls`, off by default): with `on` given it is
/// set, then read back. On: the test apps a paired PC shares from its local repos are listed (each install confirms its
/// publisher key fingerprint first). Off: they are not listed and get no updates; installed ones stay. `{on}`.
#[tauri::command]
pub async fn os_developer_installs(window: WebviewWindow, host: State<'_, Host>, on: Option<bool>) -> R<Value> {
    authorize_shell(window.label(), "os_developer_installs").map_err(|e| e.to_string())?;
    developer_installs(&host, on).await
}

/// The body of `os_developer_installs` (and `os_armory_developer_installs`).
pub(crate) async fn developer_installs(host: &Host, on: Option<bool>) -> R<Value> {
    let a = host.armory.clone();
    let now = blocking(move || match on {
        Some(v) => a.set_developer_installs(v),
        None => Ok(a.developer_installs()),
    })
    .await?
    .map_err(|e| e.to_string())?;
    if on.is_some() {
        // SOURCES-LIVE-1: the lists change with the switch; read them now.
        crate::sources::nudge(crate::sources::Nudge::Resume);
    }
    Ok(json!({"on": now}))
}

/// PCREPO-5: check a `battalion://pair` text (v=2 short, v=1 long) (a deep link or a scanned QR: untrusted) with the same checks as `os_pc_pair`,
/// without contacting the PC or pairing: `{name, endpoints}` for the confirm ("Pair with <name>?"). Nothing pairs here.
#[tauri::command]
pub async fn os_pc_pair_check(window: WebviewWindow, payload: String) -> R<Value> {
    authorize_shell(window.label(), "os_pc_pair_check").map_err(|e| e.to_string())?;
    pc_pair_check(&payload)
}

/// The body of `os_pc_pair_check` (and `os_armory_pc_pair_check`).
pub(crate) fn pc_pair_check(payload: &str) -> R<Value> {
    let p = battalion_host::armory::parse_pair(payload).map_err(|e| e.to_string())?;
    Ok(json!({"name": p.name, "endpoints": p.endpoints}))
}

/// Pair with a PC from its `battalion://pair` text (the QR, pasted). Pinned TLS, then the one-time code (v=2: then /v1/hello for name and key).
#[tauri::command]
pub async fn os_pc_pair(window: WebviewWindow, host: State<'_, Host>, payload: String, device_name: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_pair").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_pair").map_err(|e| e.to_string())?;
    pc_pair(&host, payload, device_name).await
}

/// The body of `os_pc_pair` (and `os_armory_pc_pair`).
pub(crate) async fn pc_pair(host: &Host, payload: String, device_name: Option<String>) -> R<Value> {
    let a = host.armory.clone();
    let src = blocking(move || a.pc_pair(&payload, device_name.as_deref().unwrap_or("Phone"))).await?.map_err(|e| e.to_string())?;
    Ok(json!({"id": src.id, "name": src.name, "source": src.source()}))
}

/// Unpair: the source and its secret go; apps installed from it stay.
#[tauri::command]
pub async fn os_pc_unpair(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    authorize_shell(window.label(), "os_pc_unpair").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_unpair").map_err(|e| e.to_string())?;
    pc_unpair(&host, id).await
}

/// The body of `os_pc_unpair` (and `os_armory_pc_unpair`).
pub(crate) async fn pc_unpair(host: &Host, id: String) -> R<Value> {
    let a = host.armory.clone();
    blocking(move || a.pc_unpair(&id)).await?.map_err(|e| e.to_string())?;
    Ok(json!({"ok": true}))
}

/// `pcRepo.autoUpdate` on: update each app from a paired PC that has a newer version there. Off (the default): nothing; the
/// phone asks through the usual Update button.
#[tauri::command]
pub async fn os_pc_auto_update(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_auto_update").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_auto_update").map_err(|e| e.to_string())?;
    pc_auto_update(&app, &host).await
}

/// The body of `os_pc_auto_update` (and `os_armory_pc_auto_update`).
pub(crate) async fn pc_auto_update(app: &AppHandle, host: &Host) -> R<Value> {
    let a = host.armory.clone();
    let ids = blocking(move || a.pc_auto_updates()).await?;
    let mut out = Vec::new();
    for id in ids {
        let r = update_app(app, host, id.clone(), None).await;
        out.push(json!({"id": id, "ok": r.is_ok(), "error": r.err()}));
    }
    Ok(json!({"updated": out}))
}

// ---- BOS-ARMORY-APP-1: the Armory app's calls, and Repair ----------------------------------------------------------------

/// An Armory page call (`os_armory_*`, `armory_calls.rs`) of app `id` (the app of the calling frame: the shell names it, a native
/// window speaks for its own app only). The app must hold `armory.manage` and be installed signed by the OS key; then the body of
/// the shell command of the same job runs. The page picks folders and files itself (`os_pick_folder` / `os_pick_file`), so
/// `os_armory_install_from_folder` and `os_armory_local_repo_link` take a `path`.
#[tauri::command]
pub async fn os_frame_armory(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    crate::access::authorize_frame(window.label(), "os_frame_armory", &id).map_err(|e| e.to_string())?;
    let (a, who) = (host.armory.clone(), id.clone());
    let holds = blocking(move || a.holds_privileged(&who, battalion_app_api::manifest::PERM_ARMORY_MANAGE)).await?;
    crate::armory_calls::require(&id, holds, &cmd)?;
    if crate::armory_calls::PC_COMMANDS.contains(&cmd.as_str()) {
        let (a, who) = (host.armory.clone(), id.clone());
        let holds_pc = blocking(move || a.holds_privileged(&who, battalion_app_api::manifest::PERM_ARMORY_PC)).await?;
        crate::armory_calls::needs_pc(&id, holds_pc, &cmd)?;
    }
    armory_call(&app, &host, &cmd, &args.unwrap_or(Value::Null)).await
}

/// The dispatch of one checked Armory call to the shell command bodies.
async fn armory_call(app: &AppHandle, host: &Host, cmd: &str, args: &Value) -> R<Value> {
    use crate::armory_calls::{self as c, flag, need, text};
    let target = || need(args, "app", cmd);
    match cmd {
        c::LIST => list_apps(app, host).await,
        c::CATALOG => catalog(host).await,
        c::INSTALL => install_app(app, host, target()?, text(args, "channel")).await,
        c::UPDATE => update_app(app, host, target()?, flag(args, "now")).await,
        c::UPDATE_LATER => update_later(app, host, target()?).await,
        c::ROLLBACK => rollback_app(app, host, target()?).await,
        c::REMOVE => remove_app(app, host, target()?).await,
        c::SET_CHANNEL => set_app_channel(app, host, target()?, need(args, "channel", cmd)?).await.map(|()| Value::Null),
        c::SWITCH_SOURCE => switch_app_source(app, host, target()?, need(args, "source", cmd)?, need(args, "fingerprint", cmd)?).await,
        c::UPDATE_LOCAL => update_app_local(app, host, target()?, need(args, "source", cmd)?, text(args, "fingerprint")).await,
        c::BACK_TO_RELEASE => app_back_to_release(app, host, target()?).await,
        c::INSTALL_FROM_FOLDER => install_from_folder(app, host, need(args, "path", cmd)?, flag(args, "allowUnsigned"), flag(args, "replaceCatalog")).await,
        c::LOCAL_REPOS => local_repos(host).await,
        c::LOCAL_REPO_ADD => local_repo_add(host, need(args, "name", cmd)?).await,
        c::LOCAL_REPO_RENAME => local_repo_rename(host, need(args, "name", cmd)?, need(args, "newName", cmd)?).await,
        c::LOCAL_REPO_REMOVE => local_repo_remove(host, need(args, "name", cmd)?).await,
        c::LOCAL_REPO_LINK => local_repo_link(host, need(args, "name", cmd)?, need(args, "path", cmd)?).await,
        // AND-UPD-1: a host with its own OS updater (Android) answers the OS calls; the desktop has none and runs its own.
        c::OS_STATE | c::OS_CHECK | c::OS_SET_CHANNEL | c::OS_INSTALL if crate::os_updater::get().is_some() => {
            let u = crate::os_updater::get().ok_or("no OS updater")?;
            match cmd {
                c::OS_STATE => u.state(app, host).await,
                c::OS_CHECK => u.check(app, host).await,
                c::OS_SET_CHANNEL => u.set_channel(app, host, need(args, "channel", cmd)?).await,
                _ => u.install(app, host).await,
            }
        }
        c::OS_STATE => Ok(os_update_json(app, host).await),
        c::OS_CHECK => {
            check_os_update(app, host).await;
            Ok(os_update_json(app, host).await)
        }
        c::OS_SET_CHANNEL => set_os_channel(app, host, need(args, "channel", cmd)?).await,
        c::OS_INSTALL => install_os_update(app, host).await,
        // "Open" on an app's page: the shell opens it as from its icon (the `--open` hand-off, BOS-19).
        c::OPEN => {
            let id = target()?;
            crate::access::app_label(&id).map_err(|e| e.to_string())?;
            *host.open_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(id);
            let _ = app.emit(crate::events::OPEN_REQUEST, ());
            Ok(Value::Null)
        }
        // ARMORY-PC-1: Your PC in the Armory app.
        c::PC_SOURCES => pc_sources(host).await,
        c::PC_PAIR_CHECK => pc_pair_check(&need(args, "payload", cmd)?),
        c::PC_PAIR => pc_pair(host, need(args, "payload", cmd)?, text(args, "deviceName")).await,
        c::PC_UNPAIR => pc_unpair(host, need(args, "id", cmd)?).await,
        c::PC_AUTO_UPDATE => pc_auto_update(app, host).await,
        c::DEVELOPER_INSTALLS => developer_installs(host, flag(args, "on")).await,
        _ => Err(format!("'{cmd}' is not an Armory call")),
    }
}

/// "Repair Armory" (Start menu, and the shell's notice when no Armory is installed): every app BattalionOS carries in its
/// install folder (`bundled/`) is put back from that copy, whole or not; its data stays. The OS update and this repair never
/// need the Armory app, so a broken Armory cannot block either.
#[tauri::command]
pub async fn os_armory_repair(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_armory_repair").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_armory_repair").map_err(|e| e.to_string())?;
    let dir = crate::host::bundled_dir().ok_or("BattalionOS cannot find its install folder")?;
    let a = host.armory.clone();
    let d2 = dir.clone();
    let ids: Vec<String> = blocking(move || a.bundled_in(&d2).into_iter().map(|b| b.id).collect()).await?;
    if ids.is_empty() {
        return Err(format!("BattalionOS carries no app to repair from ({} is empty or missing); install BattalionOS again", dir.display()));
    }
    let mut out = Vec::new();
    for id in ids {
        close_app_surfaces(&app, &host, &id)?;
        let (a, d, i) = (host.armory.clone(), dir.clone(), id.clone());
        let r = blocking(move || a.repair_bundled(&d, &i)).await?;
        after_change(&app, &host, if r.is_ok() { Change::Installed { id: id.clone() } } else { Change::Failed { id: id.clone() } }).await;
        out.push(r.map_err(|e| format!("{id}: {e}"))?);
    }
    Ok(json!(out))
}

/// At start (first instance): each bundled app that is missing, broken or older than its bundled copy is installed from it, so
/// the Armory is on the desktop from the first moment. A failure is logged and shown by the shell's "Repair Armory".
pub async fn ensure_bundled(app: &AppHandle, host: &Host) {
    let Some(dir) = crate::host::bundled_dir() else { return };
    let a = host.armory.clone();
    let Ok(results) = blocking(move || a.ensure_bundled(&dir)).await else { return };
    for (id, r) in results {
        match r {
            Ok(o) if o.action == "kept" => {}
            Ok(o) => {
                eprintln!("bundled {id}: {} {}", o.action, o.version);
                after_change(app, host, Change::Installed { id }).await;
            }
            Err(e) => eprintln!("bundled {id}: {e}"),
        }
    }
}

// ---- PERSONAL-APPS-1: an agent's app waits for the person's Install / Decline; dev builds also run headless dev ops ----------

/// One read of the inbox (`<home>/inbox/`): a personal app brings the OS window forward and shows its prompt (`os://personal-request`);
/// a dev op that finished refreshes the lists; `open` (dev builds) opens the app like `--open`. Run on a timer from setup.
pub async fn process_inbox(app: &AppHandle, host: &Host) {
    use battalion_host::armory::InboxEvent;
    remote_answers(app, host).await;
    collection_events(app, host).await;
    let a = host.armory.clone();
    let Ok(events) = blocking(move || a.process_inbox()).await else { return };
    for ev in events {
        // OS-APPROVE-REMOTE-1: every event that asks the person (whatever its kind) also goes to the paired phones.
        approval_offered(host, ev.approval_request(now_ms())).await;
        match ev {
            InboxEvent::Offer(o) => {
                #[cfg(not(target_os = "android"))]
                crate::front::bring_main_to_front(app);
                let _ = app.emit(crate::events::PERSONAL_REQUEST, json!({"rid": o.rid, "id": o.id}));
            }
            InboxEvent::Answered(r) => {
                if let Some(id) = &r.id {
                    if r.state == "done" {
                        let (a, want) = (host.armory.clone(), id.clone());
                        let gone = r.version.is_none() && blocking(move || a.installed().is_ok_and(|l| !l.iter().any(|x| x.id == want))).await.unwrap_or(false);
                        if gone {
                            // REF-RM-2: a dev uninstall cleans up as the Armory's Remove does.
                            on_removed(app, host, id).await;
                        } else {
                            // REF-AFTER-2: a dev-op update (or rollback) reopens the app's open window, as the Armory's does.
                            after_change(app, host, change_of(id, r.from.as_deref(), r.version.as_deref())).await;
                        }
                    }
                }
            }
            InboxEvent::ActionAsked(req) => {
                let ev = action_asked(host, req).await;
                approval_offered(host, ev.approval_request(now_ms())).await;
                handle_action_event(app, ev);
            }
            ev @ (InboxEvent::ActionOffer(_) | InboxEvent::ActionRun(_)) => handle_action_event(app, ev),
            InboxEvent::Open { rid, id } => {
                *host.open_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(id.clone());
                let _ = app.emit(crate::events::OPEN_REQUEST, ());
                let r = battalion_host::armory::InboxResult { schema: 1, rid, state: "done".into(), id: Some(id.clone()), version: None, from: None, message: format!("asked the OS window to open {id}"), result: None };
                let _ = host.armory.inbox_finish(&r);
            }
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ---- OS-APPROVE-REMOTE-1: the one approval service. Every PC prompt that asks the person (an install, an agent's app action, a
// Services plan, a capability grant, any later kind) goes through these three: `approval_offered` when it is shown,
// `approval_answered_here` when the PC's own button answers it, `remote_answers` when a paired phone answered first. The
// guard test (tests/approvals_guard.rs) fails the build when a prompt or an answer command bypasses them.

/// A prompt is shown on the PC: the same request goes to every paired phone whose switch for its kind is on (none when
/// `pcRepo.remoteApprovals` is off or sharing is off). `None` = the event asks nothing.
pub async fn approval_offered(host: &Host, req: Option<battalion_host::armory::pcrepo::approvals::ApprovalRequest>) {
    let Some(req) = req else { return };
    let pc = host.pc_repo.clone();
    let _ = blocking(move || pc.offer_approval(req)).await;
}

/// The PC's own button answered request `rid`: audited (by the PC), and every phone's request closes live (first come).
pub async fn approval_answered_here(host: &Host, rid: String, app_id: String, approve: bool, outcome: String) {
    let pc = host.pc_repo.clone();
    let _ = blocking(move || pc.answered_on_pc(&rid, &app_id, approve, &outcome)).await;
}

/// The phone answers the host has no prompt for: an `os.update` ("Update PC now") is accepted when it names the build the PC
/// offers and the guards pass (`verdict`); a decline is just recorded. Any other kind is a grant prompt.
fn answer_remote(a: &battalion_host::armory::pcrepo::approvals::RemoteAnswer, offered: &str, verdict: &Result<(), String>) -> Result<battalion_host::armory::InboxResult, String> {
    if a.kind != battalion_host::armory::autoupdate::KIND_OS_UPDATE {
        return answer_grant(a);
    }
    let state = if !a.approve {
        "declined"
    } else if a.version != offered {
        return Err(format!("the PC no longer offers {}", a.version));
    } else if let Err(e) = verdict {
        return Err(e.clone());
    } else {
        "approved"
    };
    Ok(battalion_host::armory::InboxResult { schema: 1, rid: a.rid.clone(), state: state.into(), id: Some(a.app_id.clone()), version: Some(a.version.clone()), from: None, message: format!("Update PC to {} {}", a.version, state), result: None })
}

/// The grant prompts (OS-GAP-NET-1 origin prompts) a phone answered: the waiting call gets the answer.
fn answer_grant(a: &battalion_host::armory::pcrepo::approvals::RemoteAnswer) -> Result<battalion_host::armory::InboxResult, String> {
    let tx = NET_PROMPTS.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(r, _)| *r == a.rid).map(|(_, t)| t.clone());
    let sent = tx.is_some_and(|t| t.send(a.approve).is_ok());
    if !sent {
        return Err("the prompt was already answered or timed out on the PC".into());
    }
    let state = if a.approve { "approved" } else { "declined" };
    Ok(battalion_host::armory::InboxResult { schema: 1, rid: a.rid.clone(), state: state.into(), id: Some(a.app_id.clone()), version: None, from: None, message: format!("{} {}", a.app_id, if a.approve { "may connect" } else { "may not connect" }), result: None })
}

/// REMOTE-APPROVE-1 / OS-APPROVE-REMOTE-1: the paired phones' verified answers, acted on as the PC's own buttons (an install:
/// the PC signs with its own key; an action: the call is handed to the app; a grant: the waiting call gets the answer). The
/// PC's prompt closes live with "Approved from <phone>" (`os://personal-answered`, then the kind's own list is read again).
async fn remote_answers(app: &AppHandle, host: &Host) {
    use battalion_host::armory::pcrepo::approvals::{gate_of, Gate, KIND_ACTION, KIND_GRANT};
    let (pc, a) = (host.pc_repo.clone(), host.armory.clone());
    // AUTO-UPDATE-1: what an `os.update` answer may do is decided here (it needs the host), before the answers are taken.
    let offered = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available.as_ref().map(|u| u.version.clone()).unwrap_or_default();
    let verdict = crate::auto_update::phone_request_ok(app, host, &offered);
    let Ok(done) = blocking(move || pc.apply_remote_answers_with(&a, |ans| answer_remote(ans, &offered, &verdict))).await else { return };
    for x in done {
        let ans = &x.answer;
        let (mut state, message) = match &x.result {
            Ok(r) => (r.state.clone(), r.message.clone()),
            Err(e) => ("failed".to_string(), e.clone()),
        };
        if x.handed.is_some() {
            state = "approved".into(); // handed to the app: approved, the app now runs it
        }
        let _ = app.emit(crate::events::PERSONAL_ANSWERED, json!({"rid": ans.rid, "id": ans.app_id, "state": state, "by": ans.device_name, "message": message}));
        match (gate_of(&ans.kind), ans.kind.as_str()) {
            (Gate::Installs, _) => {
                if let Ok(r) = &x.result {
                    if let (Some(id), "approved") = (&r.id, r.state.as_str()) {
                        after_change(app, host, change_of(id, r.from.as_deref(), r.version.as_deref())).await;
                    }
                }
            }
            (_, KIND_ACTION) => {
                let _ = app.emit(crate::events::ACTION_REQUEST, json!({"rid": ans.rid, "id": ans.app_id}));
                if let Some(o) = &x.handed {
                    deliver_action(app, &o.id);
                }
            }
            (_, battalion_host::armory::autoupdate::KIND_OS_UPDATE) => {
                if x.result.as_ref().is_ok_and(|r| r.state == "approved") {
                    let (app2, version, who) = (app.clone(), ans.version.clone(), ans.device_name.clone());
                    // The install ends this process: it runs on its own task so the answers loop finishes first.
                    tauri::async_runtime::spawn(async move {
                        let h = app2.state::<Host>();
                        crate::auto_update::start_from_phone(&app2, &h, &version, &who).await;
                    });
                }
            }
            (_, KIND_GRANT) => {
                let _ = app.emit(crate::events::NET_ORIGIN_ANSWERED, json!({ "rid": ans.rid }));
            }
            _ => {}
        }
    }
}

/// COLL-SYNC-4: a paired phone asked to sync a collection (the window comes forward with the prompt), or a request was answered
/// (on a phone with a signed decision, or here): the shell reads the list again.
async fn collection_events(app: &AppHandle, host: &Host) {
    let pc = host.pc_repo.clone();
    let Ok(events) = blocking(move || pc.take_collection_events()).await else { return };
    for e in events {
        if e.kind == "requested" {
            #[cfg(not(target_os = "android"))]
            crate::front::bring_main_to_front(app);
            let _ = app.emit(crate::events::COLLECTION_REQUEST, json!({"deviceId": e.device_id, "slug": e.slug}));
        } else {
            let _ = app.emit(crate::events::COLLECTION_ANSWERED, json!({"deviceId": e.device_id, "slug": e.slug, "state": e.state, "by": e.by}));
        }
    }
}

/// COLL-SYNC-4: the phones' requests to sync a collection, waiting for the person's Allow / Decline: `[{rid, deviceId, deviceName,
/// slug, title, appId, records, at, prompt}]`, `prompt` = "<device> wants to sync your <title> (N records)". Main only.
#[tauri::command]
pub async fn os_pc_collection_requests(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_pc_collection_requests").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    Ok(json!(blocking(move || pc.collection_prompts()).await?))
}

/// COLL-SYNC-4: the person's Allow / Decline on a phone's request to sync collection `slug`. Only the shell window may call this;
/// no phone, app or agent can (a phone answers only with a decision signed by its own key, `POST /v1/approvals/answer`).
#[tauri::command]
pub async fn os_pc_collection_answer(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, device_id: String, slug: String, allow: bool) -> R<Value> {
    authorize_shell(window.label(), "os_pc_collection_answer").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_pc_collection_answer").map_err(|e| e.to_string())?;
    let pc = host.pc_repo.clone();
    let (d, sl) = (device_id.clone(), slug.clone());
    let prompt = blocking(move || pc.collection_prompts().into_iter().find(|p| p.device_id == d && p.slug == sl)).await?;
    let pc = host.pc_repo.clone();
    let state = blocking(move || pc.answer_collection(&device_id, &slug, allow)).await?.map_err(|e| e.to_string())?;
    // OS-APPROVE-REMOTE-1: the PC's own click goes through the one approval service (audited; every phone's request closes).
    if let Some(p) = prompt {
        approval_answered_here(&host, p.rid, p.app_id, allow, state.clone()).await;
    }
    collection_events(&app, &host).await;
    Ok(json!({"state": state}))
}

// ---- CAL-AGENT-1: app actions agents call. A write waits for the person's Allow / Decline; the app's own page runs it ---------

/// The installed manifest (and icon) of the app an action request names, then the host's decision.
async fn action_asked(host: &Host, req: battalion_host::armory::InboxRequest) -> battalion_host::armory::InboxEvent {
    let (a, paths) = (host.armory.clone(), host.paths.clone());
    let rid = req.rid.clone();
    blocking(move || {
        let id = req.id.clone().unwrap_or_default();
        let manifest = if crate::access::app_label(&id).is_ok() { crate::host::manifest_of(&paths, &id) } else { Err(format!("'{id}' is not an app id")) };
        let icon = a.installed().ok().and_then(|l| l.into_iter().find(|x| x.id == id)).and_then(|x| x.icon);
        a.action_request(&req, manifest, icon)
    })
    .await
    .unwrap_or_else(|e| battalion_host::armory::InboxEvent::Answered(battalion_host::armory::InboxResult { schema: 1, rid, state: "failed".into(), id: None, version: None, from: None, message: e, result: None }))
}

fn handle_action_event(app: &AppHandle, ev: battalion_host::armory::InboxEvent) {
    use battalion_host::armory::InboxEvent;
    match ev {
        InboxEvent::ActionOffer(o) => {
            #[cfg(not(target_os = "android"))]
            crate::front::bring_main_to_front(app);
            let _ = app.emit(crate::events::ACTION_REQUEST, json!({"rid": o.rid, "id": o.id}));
            // CM-UI2: the app's page answers the plan first (its preview read); the prompt shows it when it is in.
            if o.previewing() {
                deliver_action(app, &o.id);
            }
        }
        InboxEvent::ActionRun(o) => deliver_action(app, &o.id),
        _ => {}
    }
}

/// An action call waits for app `id`: open the app's view (it starts when stopped) and tell its frame. The call itself stays
/// in the inbox record until the page answers it, so nothing is lost while the page loads.
fn deliver_action(app: &AppHandle, id: &str) {
    let _ = app.emit(crate::events::APP_OPEN, id);
    let _ = app.emit(crate::events::APP_ACTION, json!({"id": id}));
}

/// The write actions waiting for the person: the app, the agent, the action's title and the exact arguments. Main only.
#[tauri::command]
pub async fn os_action_requests(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_action_requests").map_err(|e| e.to_string())?;
    let a = host.armory.clone();
    Ok(json!(blocking(move || a.action_pending()).await?))
}

/// The person's click on an action prompt: `approve` hands the call to the app, else the app is never asked. Only the shell
/// window may call this; no request, agent or app can.
#[tauri::command]
pub async fn os_action_answer(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, rid: String, approve: bool) -> R<Value> {
    authorize_shell(window.label(), "os_action_answer").map_err(|e| e.to_string())?;
    let a = host.armory.clone();
    let rid2 = rid.clone();
    let (r, handed) = blocking(move || a.action_answer(&rid, approve)).await?.map_err(|e| e.to_string())?;
    // OS-APPROVE-REMOTE-1: answered on the PC: audited, and the phones' requests close live (first come).
    let outcome = if handed.is_some() { "handed".to_string() } else { r.state.clone() };
    approval_answered_here(&host, rid2, r.id.clone().unwrap_or_default(), approve, outcome).await;
    if let Some(o) = handed {
        deliver_action(&app, &o.id);
    }
    Ok(json!(r))
}

/// The action calls handed to app `id` with no answer yet, oldest first (`os_app_action_take`): `[{rid, action, args}]`. A call
/// is given again until it is answered (a page that reloads takes it again). Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_action_take(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    crate::access::authorize_frame(window.label(), "os_frame_action_take", &id).map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let a = host.armory.clone();
    let calls: Vec<_> = blocking(move || a.action_handed(&id)).await?.iter().map(|o| o.call()).collect();
    Ok(json!(calls))
}

/// App `id`'s page answers action call `rid` (`os_app_action_done {rid, ok, result?, error?}`); the agent reads it. Only the
/// app the request named may answer, and only a call handed to it. Main, or a native window of app `id`. CM-UI2: the answer to a
/// preview call is the plan; the request stays waiting and the shell's prompt reads it again (`os://action-request`).
#[tauri::command]
pub async fn os_frame_action_done(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    crate::access::authorize_frame(window.label(), "os_frame_action_done", &id).map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let args = args.unwrap_or(Value::Null);
    let rid = args.get("rid").and_then(Value::as_str).ok_or("os_app_action_done needs rid [bad_args]")?.to_string();
    let ok = args.get("ok").and_then(Value::as_bool).ok_or("os_app_action_done needs ok [bad_args]")?;
    let outcome = if ok { Ok(args.get("result").cloned().unwrap_or(Value::Null)) } else { Err(args.get("error").and_then(Value::as_str).unwrap_or("the app reported a failure").to_string()) };
    let a = host.armory.clone();
    let (rid2, id2) = (rid.clone(), id.clone());
    let r = blocking(move || a.action_done(&id, &rid, outcome)).await?.map_err(|e| format!("{e} [wrong_state]"))?;
    if r.state == "waiting" {
        // OS-APPROVE-REMOTE-1: the plan is in: the phones get the request again with it (a new hash; Allow now works there).
        let (a, r2) = (host.armory.clone(), rid2.clone());
        let req = blocking(move || a.action_approval_request(&r2, now_ms())).await.ok().flatten();
        approval_offered(&host, req).await;
        let _ = app.emit(crate::events::ACTION_REQUEST, json!({"rid": rid2, "id": id2}));
    }
    Ok(json!({"state": r.state}))
}

/// The personal apps waiting for the person: what each prompt shows (name, version, the agent, the permissions, new or update).
#[tauri::command]
pub async fn os_personal_requests(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_personal_requests").map_err(|e| e.to_string())?;
    let a = host.armory.clone();
    let list = blocking(move || a.personal_pending()).await?;
    Ok(json!(list))
}

/// The person's click on a personal app prompt: `approve` installs (or updates) it, else nothing is installed. Only the shell window
/// may call this; no request, agent or app can.
#[tauri::command]
pub async fn os_personal_answer(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, rid: String, approve: bool) -> R<Value> {
    authorize_shell(window.label(), "os_personal_answer").map_err(|e| e.to_string())?;
    let a = host.armory.clone();
    let rid2 = rid.clone();
    let r = blocking(move || a.personal_answer(&rid, approve)).await?;
    // REMOTE-APPROVE-1: answered on the PC: audited, and the phones' requests closed (first come).
    let outcome = match &r { Ok(x) if x.state == "approved" => "installed".to_string(), Ok(x) => x.state.clone(), Err(_) => "failed".to_string() };
    let app_id = r.as_ref().ok().and_then(|x| x.id.clone()).unwrap_or_default();
    approval_answered_here(&host, rid2, app_id, approve, outcome).await;
    let r = r.map_err(|e| e.to_string())?;
    if let (Some(id), "approved") = (&r.id, r.state.as_str()) {
        // PERSONAL-UPDATE-HANG-1: an update reopens the app's open window on the new version, as the Armory's update does.
        after_change(&app, &host, change_of(id, r.from.as_deref(), r.version.as_deref())).await;
    }
    Ok(json!(r))
}

// ---------------------------------------------------------------------------------------------- SVC-APP-2: the OS keystore

/// The running app, for the calls that arrive with no window (an app's process part asking the person to unlock the keystore).
static APP_HANDLE: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

/// Remember the app handle (setup, once).
pub fn set_app_handle(app: AppHandle) {
    let _ = APP_HANDLE.set(app);
}

/// PHONE-CLOSE-X-1: the shell itself was closed while the OS process lives on (on a phone: the BattalionOS task swiped away in
/// Android's Recents, and something such as a bound app slot or the notice service keeps the process). No shell is left to show
/// an app or end it, so every running app is stopped, as the OS's Exit does. Where the process dies instead, its workers go with
/// it, and the next start stops any leftover by its recorded pid (`recover_all`). Returns how many apps could not be stopped
/// (-1 before setup: nothing was started).
pub fn shell_closed() -> i32 {
    let Some(app) = APP_HANDLE.get() else { return -1 };
    // UR-4: every user's apps (the background users' too).
    let failed = app.state::<Host>().sups.stop_all();
    for (user, id, e) in &failed {
        battalion_host::oslog::line(format!("shell closed: could not stop {id} of {user}: {e}"));
    }
    failed.len() as i32
}

/// UR-FIX-2: who is signed in now (the owner before setup), for the keystore capability's unlock sheet.
pub fn signed_in_uid() -> battalion_host::UserId {
    APP_HANDLE.get().and_then(|app| app.try_state::<Host>().map(|h| h.principal().uid)).unwrap_or_else(battalion_host::UserId::owner)
}

/// What the shell's unlock sheet is asked to show: the app that asked and why (`os://keystore-request`).
#[derive(Clone, serde::Serialize)]
pub struct KeystoreRequest {
    pub id: String,
    pub name: String,
    pub reason: Option<String>,
}

/// SVC-APP-2 `keystore.unlock_prompt`: app `id` needs the keystore open. The main window comes to the front and shows the OS's
/// own sheet (create or unlock), naming the app; the app never sees the passphrase and hears the `keystore` event after.
pub fn keystore_request(id: &str, reason: Option<String>) {
    let Some(app) = APP_HANDLE.get() else { return };
    let host = app.state::<Host>();
    let name = crate::host::permissions_and_name(&host.paths, id).map(|(_, n)| n).unwrap_or_else(|_| id.to_string());
    #[cfg(not(target_os = "android"))]
    crate::front::bring_main_to_front(app);
    let _ = app.emit(crate::events::KEYSTORE_REQUEST, KeystoreRequest { id: id.to_string(), name, reason });
}

/// Tell every window the vault's state changed (`os://keystore`, the status), and every app's process part (the `keystore`
/// event). The shell's lock indicator and unlock sheet follow it; the idle lock is seen by [`watch_keystore`].
pub fn keystore_changed(app: &AppHandle, host: &Host) {
    // UR-FIX-2: the state of the signed-in user's vault (the owner's with login off, as before).
    let s = host.my_vault().status();
    if let Some(d) = host.cap_dispatch() {
        d.events().publish("keystore", json!({ "exists": s.exists, "unlocked": s.unlocked }));
    }
    let _ = app.emit(crate::events::KEYSTORE, s);
    // The tray's Lock item follows the state too.
    #[cfg(not(target_os = "android"))]
    crate::front::refresh_tray_apps(app);
}

/// Lock the vault now (the tray's "Lock now", the OS session locking) and say so.
pub fn lock_keystore(app: &AppHandle, host: &Host) {
    host.vault.lock_all(); // UR-4: every user's vault opened in this run

    keystore_changed(app, host);
}

/// The OS session locked or unlocked (`session_lock::watch`): the keystore locks when `keystore.lockOnOsLock` is on, every app's
/// process part hears `session` and every page `os_session` (`os://session` `{locked}`).
pub fn session_changed(app: &AppHandle, locked: bool) {
    let host = app.state::<Host>();
    if locked && host.vault.locks_on_os_lock() {
        lock_keystore(app, &host);
    }
    // UR-7: with login on and `login.lockOnOsLock`, the OS lock also locks the BattalionOS session; the OS unlocking does not
    // unlock it (that needs the person's credential in the login window). Login off: unchanged.
    if locked && battalion_host::userreg::load_users(&host.paths.system()).is_ok_and(|u| battalion_host::auth::SessionLock::follows_os_lock(&u)) {
        if let Err(e) = lock_session(app, &host) {
            battalion_host::oslog::line(format!("login: the OS lock could not lock the session: {e}"));
        }
    }
    if let Some(d) = host.cap_dispatch() {
        d.set_session_locked(locked);
    }
    let _ = app.emit(crate::events::SESSION, json!({ "locked": locked }));
}

/// How often the idle lock is looked for, so the lock indicator turns to Locked without a signature being asked for.
pub const KEYSTORE_WATCH_MS: u64 = 2000;

/// Follow the vault's lock state (the idle lock happens inside the keystore with no call): `os://keystore` on each change.
pub fn watch_keystore(app: AppHandle) {
    std::thread::spawn(move || {
        let host = app.state::<Host>();
        // UR-FIX-2: the signed-in user's vault, looked up each round; a switch to someone else counts as a change too.
        let mine = |h: &Host| {
            let v = h.my_vault();
            (v.user(), v.keystore().is_unlocked())
        };
        let mut was = mine(&host);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(KEYSTORE_WATCH_MS));
            let now = mine(&host);
            if now != was {
                was = now;
                keystore_changed(&app, &host);
            }
        }
    });
}

/// The OS keystore's state: `{exists, unlocked, lockAfterMs, minPassphraseChars, lockOnOsLock}`. Never a secret. Main only.
#[tauri::command]
pub async fn os_keystore_status(window: WebviewWindow, host: State<'_, Host>) -> R<battalion_host::keyvault::VaultStatus> {
    authorize_shell(window.label(), "os_keystore_status").map_err(|e| e.to_string())?;
    let vault = host.my_vault();
    blocking(move || vault.status()).await
}

/// First use: make the (empty) vault, sealed by `passphrase` (Argon2id, ~0.5 s), and leave it unlocked. Refused when one exists
/// (`already-exists`). Main only: the OS's own sheet.
#[tauri::command]
pub async fn os_keystore_create(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, passphrase: String) -> R<battalion_host::keyvault::VaultStatus> {
    authorize_shell(window.label(), "os_keystore_create").map_err(|e| e.to_string())?;
    let pass = battalion_host::keyvault::Zeroizing::new(passphrase);
    // UR-FIX-2: the signed-in user's vault (`users/<uid>/vault/` for anyone but the owner), never the owner's.
    let vault = host.my_vault();
    let s = blocking(move || vault.create(&pass)).await?.map_err(|e| e.to_string())?;
    keystore_changed(&app, &host);
    Ok(s)
}

/// Unlock with the passphrase. Errors start with their code (`wrong-passphrase`, `no-vault`). Main only.
#[tauri::command]
pub async fn os_keystore_unlock(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, passphrase: String) -> R<battalion_host::keyvault::VaultStatus> {
    authorize_shell(window.label(), "os_keystore_unlock").map_err(|e| e.to_string())?;
    let pass = battalion_host::keyvault::Zeroizing::new(passphrase);
    let vault = host.my_vault();
    let s = blocking(move || vault.unlock(&pass)).await?.map_err(|e| e.to_string())?;
    keystore_changed(&app, &host);
    Ok(s)
}

/// "Lock now": the keys are wiped from memory. Main only.
#[tauri::command]
pub async fn os_keystore_lock(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<()> {
    authorize_shell(window.label(), "os_keystore_lock").map_err(|e| e.to_string())?;
    lock_keystore(&app, &host);
    Ok(())
}

/// The Settings control: `lockAfterMs` (the idle lock, 1 minute to 1 day) and `lockOnOsLock`, each optional. Written to os.json
/// `keystore` and applied at once. Returns the status. Main only.
#[tauri::command]
pub async fn os_keystore_settings(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, lock_after_ms: Option<u64>, lock_on_os_lock: Option<bool>) -> R<battalion_host::keyvault::VaultStatus> {
    authorize_shell(window.label(), "os_keystore_settings").map_err(|e| e.to_string())?;
    // The lock settings are the machine's (os.json): saved through the owner's vault, which applies them to every user's vault.
    let (vault, mine, paths) = (host.vault.clone(), host.my_vault(), host.paths.clone());
    let s = blocking(move || vault.save_settings(&paths, lock_after_ms, lock_on_os_lock).map(|_| mine.status())).await?.map_err(|e| e.to_string())?;
    keystore_changed(&app, &host);
    Ok(s)
}

// ---------------------------------------------------------------------------------------------- OS-GAP-NET-1: page capabilities

/// OS-GAP-NET-1: an OS capability call of an app's page (`os_cap_call` `{cmd, args}`): `keystore.*`, `net.*`, `schedule.*`, the
/// same capabilities and checks as an app's process part (battalion-host `caps::Dispatch::page_call`). The app is the frame's (the
/// shell names it from the frame, a native window is its own app), its permissions are its installed manifest's. A refusal ends
/// with its code (`... [permission]`). A `net.request_origin` waits for the person's answer on the OS's own prompt. Main, or a
/// native window of app `id`.
#[tauri::command]
pub async fn os_frame_cap(window: WebviewWindow, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    crate::access::authorize_frame(window.label(), "os_frame_cap", &id).map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let dispatch = host.cap_dispatch().ok_or_else(|| "the OS capabilities are not running on this device [unavailable]".to_string())?;
    let (paths, user) = (host.paths.clone(), host.principal().uid);
    let args = args.unwrap_or(Value::Null);
    blocking(move || -> R<Value> {
        let permissions = crate::host::permissions_of(&paths, &id)?;
        // UR-FIX-2: a page calls as the signed-in user (their vault, Files, ssh keys), as their process part does.
        let caller = battalion_host::caps::Caller { id, permissions, user };
        dispatch.page_call(&caller, &cmd, &args).map_err(|e| format!("{} [{}]", e.message, e.code))
    })
    .await?
}

/// The origin prompts waiting for the person: request id -> where the answer goes.
static NET_PROMPTS: std::sync::Mutex<Vec<(String, std::sync::mpsc::Sender<bool>)>> = std::sync::Mutex::new(Vec::new());
static NET_PROMPT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What the shell's origin sheet shows (`os://net-origin-request`); `localNet`: a local network address.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetOriginRequest {
    pub rid: String,
    pub id: String,
    pub name: String,
    pub origin: String,
    pub local_net: bool,
    pub insecure: bool,
    pub reason: Option<String>,
}

/// OS-GAP-NET-1 `net.request_origin`: the OS's own prompt ("<app> wants to connect to <origin>"). The main window comes to the
/// front and shows the sheet; this waits (on the calling thread, never the UI's) for the person's answer, up to `wait`. No window,
/// no answer, or a closed sheet is a refusal.
pub fn net_origin_prompt(ask: &battalion_host::net::OriginAsk, wait: std::time::Duration) -> bool {
    let Some(app) = APP_HANDLE.get() else { return false };
    let host = app.state::<Host>();
    let name = crate::host::permissions_and_name(&host.paths, &ask.app).map(|(_, n)| n).unwrap_or_else(|_| ask.app.clone());
    let rid = format!("net-{}", NET_PROMPT_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1);
    let (tx, rx) = std::sync::mpsc::channel();
    NET_PROMPTS.lock().unwrap_or_else(|p| p.into_inner()).push((rid.clone(), tx));
    #[cfg(not(target_os = "android"))]
    crate::front::bring_main_to_front(app);
    // OS-APPROVE-REMOTE-1: the same prompt goes to the paired phones as a grant. Offered to a phone, it waits at least the
    // approval window (`pcRepo.approvalWindowMs`), so it does not time out before the phone can see it (PM decision 12-08); it
    // expires when this prompt stops waiting.
    let now = now_ms();
    let window = std::time::Duration::from_millis(host.pc_repo.approval_window_ms());
    let phone_wait = wait.max(window);
    let args = json!({"origin": ask.origin, "localNet": ask.local_net, "insecure": ask.insecure, "reason": ask.reason});
    let grant = battalion_host::armory::pcrepo::approvals::ApprovalRequest::request(battalion_host::armory::pcrepo::approvals::KIND_GRANT, &rid, &ask.app, &name, &name, "net.request_origin", "Connect to a server", Some(args), None, None, false, now, now + phone_wait.as_millis() as u64);
    let wait = if host.pc_repo.offer_approval(grant).unwrap_or(0) > 0 { phone_wait } else { wait };
    let req = NetOriginRequest { rid: rid.clone(), id: ask.app.clone(), name, origin: ask.origin.clone(), local_net: ask.local_net, insecure: ask.insecure, reason: ask.reason.clone() };
    let _ = app.emit(crate::events::NET_ORIGIN_REQUEST, req);
    let answer = rx.recv_timeout(wait);
    NET_PROMPTS.lock().unwrap_or_else(|p| p.into_inner()).retain(|(r, _)| r != &rid);
    if answer.is_err() {
        // A prompt that timed out is closed in the shell and on the phones too.
        let _ = host.pc_repo.close_approval(&rid, "The request timed out on your PC");
        let _ = app.emit(crate::events::NET_ORIGIN_ANSWERED, json!({ "rid": rid }));
    }
    answer.unwrap_or(false)
}

/// The person answered the origin sheet `rid` (Allow / Don't allow). The sheet only lets Allow through for a local or plain-http
/// origin once its warning is ticked. Main only.
#[tauri::command]
pub async fn os_net_origin_answer(window: WebviewWindow, host: State<'_, Host>, rid: String, allow: bool) -> R<bool> {
    authorize_shell(window.label(), "os_net_origin_answer").map_err(|e| e.to_string())?;
    let tx = NET_PROMPTS.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(r, _)| *r == rid).map(|(_, t)| t.clone());
    let sent = tx.is_some_and(|t| t.send(allow).is_ok());
    // OS-APPROVE-REMOTE-1: answered on the PC: audited, and the phones' requests close live (first come).
    if sent {
        approval_answered_here(&host, rid, String::new(), allow, if allow { "allowed" } else { "declined" }.into()).await;
    }
    Ok(sent)
}

/// Settings: every app's allowed origins, `[{id, name, origins: [{origin, local, insecure, grantedAt}]}]`. Main only.
#[tauri::command]
pub async fn os_net_grants(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_net_grants").map_err(|e| e.to_string())?;
    let (grants, paths) = (host.net_grants.clone(), host.paths.clone());
    blocking(move || {
        let list: Vec<Value> = grants
            .all()
            .into_iter()
            .map(|(id, origins)| {
                let name = crate::host::permissions_and_name(&paths, &id).map(|(_, n)| n).unwrap_or_else(|_| id.clone());
                json!({"id": id, "name": name, "origins": origins})
            })
            .collect();
        Value::Array(list)
    })
    .await
}

/// Settings: revoke origin `origin` of app `id`; the app's next `net.fetch` there is refused. Main only.
#[tauri::command]
pub async fn os_net_grant_revoke(window: WebviewWindow, host: State<'_, Host>, id: String, origin: String) -> R<bool> {
    authorize_shell(window.label(), "os_net_grant_revoke").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let grants = host.net_grants.clone();
    let removed = blocking(move || grants.revoke(&id, &origin)).await?.map_err(|e| e.to_string())?;
    Ok(removed)
}

/// OS-BIN-1: Settings' Path page: the BattalionOS Path, folder by folder with its tools (and the app that placed each), the
/// outside-terminals switch and where the user PATH lives (`userPath`, `null` where there is none). Main only.
#[tauri::command]
pub async fn os_path_get(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    authorize_shell(window.label(), "os_path_get").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    blocking(move || path_view(&paths)).await
}

fn path_view(paths: &battalion_host::Paths) -> Value {
    let mut v = serde_json::to_value(battalion_host::tools::view(paths)).unwrap_or(Value::Null);
    v["userPath"] = battalion_host::userpath::system().map(|s| Value::String(s.describe())).unwrap_or(Value::Null);
    v
}

/// OS-BIN-1: Settings: the person's folders of the BattalionOS Path, in order (added, removed, moved). The OS tools folder is not
/// among them (always first). Applies to the next process the OS starts; no restart. Answers the page as `os_path_get`. Main only.
#[tauri::command]
pub async fn os_path_set_folders(window: WebviewWindow, host: State<'_, Host>, folders: Vec<String>) -> R<Value> {
    authorize_shell(window.label(), "os_path_set_folders").map_err(|e| e.to_string())?;
    crate::access::authorize_os(window.label(), &host.principal(), "os_path_set_folders").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    blocking(move || battalion_host::tools::set_folders(&paths, &folders).map(|_| path_view(&paths)).map_err(|e| e.to_string())).await?
}

/// OS-BIN-1: Settings: "Also make these available in outside terminals". On adds the OS tools folder (one entry) to the user PATH,
/// off takes it out. Answers the page as `os_path_get`. Main only.
#[tauri::command]
pub async fn os_path_outside_terminals(window: WebviewWindow, host: State<'_, Host>, on: bool) -> R<Value> {
    authorize_shell(window.label(), "os_path_outside_terminals").map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    blocking(move || {
        let store = battalion_host::userpath::system().ok_or_else(|| "this device has no user PATH to change".to_string())?;
        battalion_host::userpath::set_outside_terminals(&paths, store.as_ref(), on).map(|_| path_view(&paths)).map_err(|e| e.to_string())
    })
    .await?
}

/// BOS-TERM-1: open a command-line tool in a BattalionOS terminal window (Settings > Path, a `kind: cli` tool): `command` is its bare
/// name on the BattalionOS Path, run with `args` in the person's home folder. BOS-TERM-2: from the person's command shell, which stays
/// open (a CLI that needs arguments prints its usage, then the person types `starbase tui`). Main only; apps use `terminal.open`.
#[tauri::command]
pub async fn os_terminal_open(window: WebviewWindow, host: State<'_, Host>, command: String, args: Option<Vec<String>>, title: Option<String>) -> R<Value> {
    authorize_shell(window.label(), "os_terminal_open").map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "android"))]
    {
        let terminals = crate::terminal_win::terminals(&host.paths);
        let (shell, args) = battalion_host::terminal::in_shell(&command, &args.unwrap_or_default())?;
        // OS-ENV-1: the session gets the data folder (BOS_APP_DATA) of the app that placed the tool, not one of the shell's.
        let spec = battalion_host::terminal::OpenSpec { command: shell, args, title: Some(title.unwrap_or(command.clone())), tool: Some(command), ..Default::default() };
        let info = blocking(move || terminals.open("os", &spec).map_err(|e| e.to_string())).await??;
        if let Err(e) = crate::terminal_win::open_window(&info) {
            if let Some(t) = crate::terminal_win::started() {
                let _ = t.kill(info.id);
            }
            return Err(format!("the terminal window did not open: {e}"));
        }
        Ok(json!({ "terminal": info.id, "title": info.title }))
    }
    #[cfg(target_os = "android")]
    {
        let _ = (host, command, args, title);
        Err("a phone has no terminal".into())
    }
}

/// BOS-TERM-1: a terminal window (`term-<id>`) is ready: its session's title, what it printed so far (`backlog`, base64) and its exit
/// (`exited`, `exitCode`) when it ended; from now on the window hears `os://term`. Its own session only (the id is the label's).
#[tauri::command]
pub async fn os_term_attach(window: WebviewWindow, app: AppHandle) -> R<Value> {
    let id = crate::access::authorize_terminal(window.label(), "os_term_attach").map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "android"))]
    {
        use base64::Engine;
        let t = crate::terminal_win::started().ok_or("no terminal is running")?;
        let info = t.info(id).map_err(|e| e.to_string())?;
        let (backlog, exit) = t.attach(id, crate::terminal_win::sink(app, id)).map_err(|e| e.to_string())?;
        Ok(json!({ "terminal": id, "title": info.title, "command": info.command, "backlog": base64::engine::general_purpose::STANDARD.encode(backlog), "exited": exit.is_some(), "exitCode": exit.flatten() }))
    }
    #[cfg(target_os = "android")]
    {
        let _ = (id, app);
        Err("a phone has no terminal".into())
    }
}

/// BOS-TERM-1: keys the person typed or pasted in a terminal window, to its own session.
#[tauri::command]
pub async fn os_term_write(window: WebviewWindow, data: String) -> R<()> {
    let id = crate::access::authorize_terminal(window.label(), "os_term_write").map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "android"))]
    {
        let t = crate::terminal_win::started().ok_or("no terminal is running")?;
        blocking(move || t.write(id, data.as_bytes()).map_err(|e| e.to_string())).await?
    }
    #[cfg(target_os = "android")]
    {
        let _ = (id, data);
        Err("a phone has no terminal".into())
    }
}

/// BOS-TERM-1: a terminal window's size in character cells, for its own session.
#[tauri::command]
pub async fn os_term_resize(window: WebviewWindow, cols: u16, rows: u16) -> R<()> {
    let id = crate::access::authorize_terminal(window.label(), "os_term_resize").map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "android"))]
    {
        let t = crate::terminal_win::started().ok_or("no terminal is running")?;
        t.resize(id, cols, rows).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "android")]
    {
        let _ = (id, cols, rows);
        Err("a phone has no terminal".into())
    }
}

/// OS-GAP-NET-1: the OS's timer woke app `id` for its schedule `name`: its page hears `os_schedule` (`os://app-wake` `{id, name}`,
/// the shell tells that app's frames only) and its process part the `schedule` event (that app only).
pub fn app_wake(id: &str, name: &str) {
    let Some(app) = APP_HANDLE.get() else { return };
    let host = app.state::<Host>();
    if let Some(d) = host.cap_dispatch() {
        d.events().publish_to(id, "schedule", json!({ "name": name }));
    }
    let _ = app.emit(crate::events::APP_WAKE, json!({ "id": id, "name": name }));
}

/// The quietest gap between two `network` events (an address change comes in bursts).
pub const NETWORK_EVENT_GAP_MS: u64 = 5000;
static NETWORK_LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// OS-GAP-NET-1: the network changed (SOURCES-LIVE-1's address watch): every page hears `os_network` `{changed: true}`
/// (`os://network`) and every process part the `network` event. A sync app tries again now instead of polling. No permission: it
/// says nothing about any app.
pub fn network_changed() {
    let Some(app) = APP_HANDLE.get() else { return };
    {
        let mut last = NETWORK_LAST.lock().unwrap_or_else(|p| p.into_inner());
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(NETWORK_EVENT_GAP_MS)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let host = app.state::<Host>();
    if let Some(d) = host.cap_dispatch() {
        d.events().publish("network", json!({ "changed": true }));
    }
    let _ = app.emit(crate::events::NETWORK, json!({ "changed": true }));
}

#[cfg(test)]
mod catalog_json_tests {
    use super::*;
    use battalion_host::armory::{CatalogEntry, Listing, Offer};

    fn entry(extra: Value, source: &str, local: bool) -> CatalogEntry {
        let mut v = json!({"id": "demo-app", "name": "Demo", "publicKey": "RWQabc", "contract": {"min": 1, "max": 1}, "channels": {"stable": "https://x.example/f.json", "beta": "https://x.example/b.json"}});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        CatalogEntry { app: serde_json::from_value(v).unwrap(), source: source.into(), compatible: true, from_local_repo: local }
    }

    #[test]
    fn the_catalog_command_passes_every_catalog_and_feed_field() {
        // CATALOG-FIELDS-1: what the Armory's detail page and category rows read.
        let full = entry(
            json!({"summary": "One line", "publisher": "Pub", "license": "MPL-2.0", "homepage": "https://x.example", "permissions": ["window", "files.read"],
                   "category": "Productivity", "description": "Longer.", "screenshots": ["data:image/png;base64,AA==", "file:///c:/x.png", "https://x.example/s.png"],
                   "platforms": ["windows-x86_64"], "keywords": ["notes", " Notes ", "markdown"], "docs": "https://x.example/docs"}),
            "https://x.example/catalog.json",
            false,
        );
        let l = Listing { apps: vec![full, entry(json!({"homepage": "javascript:x"}), "local:Mine", true)], ..Default::default() };
        let offers = vec![Offer { version: Some("1.2.0".into()), notes: Some("Faster.".into()), size: Some(2_400_000), tool_only: Some(true), cli: Some(vec![battalion_app_api::catalog::FeedTool { name: "demo-run".into(), kind: "mcp".into() }]), ..Default::default() }, Offer::default()];
        let out = catalog_json(&l, offers.into_iter().map(|o| ((o, None), None)).collect(), 8);
        let a = &out["apps"][0];
        assert_eq!((&a["toolOnly"], &a["cli"]), (&json!(true), &json!([{"name": "demo-run", "kind": "mcp"}])));
        // OS-CATALOG-META-1: search words (reader rules: a repeat left out) and the docs link.
        assert_eq!((&a["keywords"], &a["docs"]), (&json!(["notes", "markdown"]), &json!("https://x.example/docs")));
        assert_eq!(a["category"], "Productivity");
        assert_eq!(a["description"], "Longer.");
        assert_eq!(a["screenshots"], json!(["data:image/png;base64,AA==", "https://x.example/s.png"]), "only what the page may load");
        assert_eq!(a["permissions"], json!(["window", "files.read"]));
        assert_eq!(a["license"], "MPL-2.0");
        assert_eq!(a["homepage"], "https://x.example");
        assert_eq!(a["channels"], json!(["beta", "stable"]), "names only, never the feed urls");
        assert_eq!(a["platforms"], json!(["windows-x86_64"]));
        assert_eq!((a["version"].as_str(), a["notes"].as_str(), a["size"].as_u64()), (Some("1.2.0"), Some("Faster."), Some(2_400_000)));
        assert_eq!((a["summary"].as_str(), a["publisher"].as_str()), (Some("One line"), Some("Pub")));
        // An old entry (none of the new fields) and a local repo's: nulls and empties, never an error.
        let b = &out["apps"][1];
        assert!(b["toolOnly"].is_null() && b["cli"].is_null(), "a feed that does not say");
        assert_eq!((&b["keywords"], &b["docs"]), (&json!([]), &Value::Null), "a catalog entry that does not say");
        assert!(b["category"].is_null() && b["description"].is_null() && b["notes"].is_null() && b["size"].is_null());
        assert_eq!(b["screenshots"], json!([]));
        assert!(b["homepage"].is_null(), "not https");
        assert!(b["channels"].is_null(), "a local repo has no channel to pick");
    }
}
