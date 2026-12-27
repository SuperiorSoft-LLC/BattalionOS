// SPDX-License-Identifier: MPL-2.0
//! The os_* commands. Every one is async (a blocking call goes through spawn_blocking), and every one
//! checks the calling window's label (from the runtime, not from the arguments) before it acts.

use crate::access::{authorize_app, authorize_self, authorize_shell};
use crate::host::Host;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow};

type R<T> = Result<T, String>;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())
}

/// Who calls: the calling window and its person, both from its runtime label. LOCK-PERSON-1: a window speaks for the person it was made
/// for, never for whoever is signed in now, so what is left running of someone who is away works with their files and their rights.
fn caller(window: &WebviewWindow, host: &Host) -> R<battalion_host::shell::ShellCtx> {
    let now = host.principal();
    let (label, uid) = crate::access::person_of_label(window.label()).ok_or_else(|| format!("unknown window '{}'", window.label()))?;
    // A phone has one window, the person's who is signed in; the sign-in window is no one's.
    let principal = if cfg!(bos_mobile) || label == crate::access::LOGIN || uid == now.uid {
        now
    } else {
        use battalion_host::userreg::{load_roles, load_users};
        let sys = host.paths.system();
        let (users, roles) = (load_users(&sys).map_err(|e| e.to_string())?, load_roles(&sys).map_err(|e| e.to_string())?);
        battalion_host::Principal::of(&users, &roles, &uid, battalion_host::auth::PASSWORD).map_err(|e| e.to_string())?
    };
    Ok(battalion_host::shell::ShellCtx { principal, label: label.to_string(), transport: battalion_host::Transport::Local })
}

/// [`caller`] of a command that stays here (`shell_lists::DESKTOP_ONLY`), behind the same gate as the shell table's.
fn present(window: &WebviewWindow, cmd: &str) -> R<battalion_host::shell::ShellCtx> {
    let host = window.state::<Host>();
    let me = caller(window, &host)?;
    host.shell.authorize_present(&me, cmd).map_err(|e| e.message)?;
    Ok(me)
}

/// WEB-1: the Tauri adapter of a transport-neutral shell command (`battalion_host::shell::ShellApi`). The caller is the calling
/// webview's label (from the runtime, never from the arguments) and the session principal, over the local transport; the body
/// runs its own access checks on the blocking pool and answers the same JSON and error text as before the move.
pub(crate) async fn shell_call(window: &WebviewWindow, host: &Host, cmd: &'static str, args: Value) -> R<Value> {
    let ctx = caller(window, host)?;
    let shell = host.shell.clone();
    blocking(move || shell.call(&ctx, cmd, args)).await?.map_err(|e| e.message)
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
    let me = present(&window, "os_main_inset")?;
    authorize_shell(&me.label, "os_main_inset").map_err(|e| e.to_string())?;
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

/// The calling native webview: `{label, app}`. UNIFY-4: a shell table body (the label is the caller's own, from the runtime).
#[tauri::command]
pub async fn os_window_info(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_window_info", json!({})).await
}

#[tauri::command]
pub async fn os_platform(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_platform", json!({})).await
}

#[tauri::command]
pub async fn os_list_apps(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_list_apps", json!({})).await
}

#[tauri::command]
pub async fn os_app_status(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_app_status", json!({"id": id})).await
}

#[tauri::command]
pub async fn os_app_health(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_app_health", json!({"id": id})).await
}

#[tauri::command]
pub async fn os_start_app(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_start_app", json!({"id": id})).await
}

#[tauri::command]
pub async fn os_stop_app(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_stop_app", json!({"id": id})).await
}



/// BOS-EXIT-TASKBAR-2 (owner: "minimize keeps it in the taskbar, exit removes it from the task bar and its processes until it reopens
/// again"): the app's main window was closed (its X, the taskbar, a native window's own close), so the app exits: it stops and its
/// button goes. Minimize never comes here. Runs on its own task: a close answers at once while the app takes its stop timeout.
pub(crate) fn exit_app(app: &AppHandle, uid: &str, id: &str) {
    let (app, uid, id) = (app.clone(), uid.to_string(), id.to_string());
    tauri::async_runtime::spawn(async move {
        let shell = app.state::<Host>().shell.clone();
        let (shell2, uid2, id2) = (shell.clone(), uid.clone(), id.clone());
        match blocking(move || shell2.stop_app(&uid2, &id2)).await.and_then(|r| r) {
            Ok(s) => shell.emit_user(&uid, crate::events::APP_STATE, json!({"id": id, "state": s.state})),
            Err(e) => eprintln!("exit {id}: {e}"),
        }
    });
}

/// Open app `id` inside the OS window (it fills the app area above the taskbar). The window of an app of its own is not opened
/// now; the shell opens the view when it hears `os://app-open`. The app must be installed and have a page. Nothing is started here:
/// the shell starts a stopped app first and shows its state while the frame waits.
#[tauri::command]
pub async fn os_open_app_window(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<()> {
    let me = present(&window, "os_open_app_window")?;
    authorize_shell(&me.label, "os_open_app_window").map_err(|e| e.to_string())?;
    crate::access::authorize_os(&me.label, &me.principal, "os_open_app_window").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let paths = host.paths.clone();
    let id2 = id.clone();
    blocking(move || crate::host::page_exists(&paths, &id2)).await??;
    // BOS-BG-1: the desktop runs in the background (no window): build it again; its shell opens the app from the open request.
    #[cfg(not(bos_mobile))]
    if app.get_webview_window(&main_label()).is_none() {
        *host.open_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(id);
        crate::front::bring_main_to_front(&app);
        return Ok(());
    }
    if let Some(main) = app.get_webview_window(&main_label()) {
        #[cfg(desktop)]
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
    host.shell.emit_user(me.principal.uid.as_str(), crate::events::APP_OPEN, &id);
    Ok(())
}

/// The page of app `id` for a frame in the OS window: `{id, version, origin, url}`. The origin is the app's one kept page origin.
#[tauri::command]
pub async fn os_app_page(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    let me = present(&window, "os_app_page")?;
    authorize_shell(&me.label, "os_app_page").map_err(|e| e.to_string())?;
    crate::access::authorize_os(&me.label, &me.principal, "os_app_page").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    let (paths, sup, pages) = (me.principal.scoped(&host.paths), host.sups.for_user(&me.principal.uid), host.pages.clone());
    // AUDIT-FIX-1: page_of runs the COLL-SYNC-8 migration before the frame gets the url (desktop frame and phone slot alike).
    let r = blocking(move || crate::host::page_of(&paths, &sup, &pages, &id)).await??;
    crate::host::emit_migration_notices(&host, me.principal.uid.as_str(), &r.migrated);
    let mut v = json!({"id": r.id, "version": r.version, "origin": r.origin, "url": r.url});
    if let Some(f) = r.files {
        v["files"] = json!({"root": f.root, "pageDir": f.page_dir, "csp": f.csp});
    }
    Ok(v)
}

/// The badge of the app whose frame sent the message. The shell names the app from the frame (never from the message); an app
/// window sets its own badge with `os_badge`. Main only.
#[tauri::command]
pub async fn os_frame_badge(window: WebviewWindow, host: State<'_, Host>, id: String, count: Option<u64>, text: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_frame_badge", json!({"id": id, "count": count, "text": text})).await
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

/// Choose a folder for the app of the frame (`os_pick_folder`): the path, or null when cancelled. Needs `files.user`. UNIFY-4: the
/// host's picker is `ShellHooks::pick` (rfd here, the system picker on a phone).
#[tauri::command]
pub async fn os_frame_pick_folder(window: WebviewWindow, host: State<'_, Host>, id: String, title: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_frame_pick_folder", json!({"id": id, "title": title})).await
}

/// Choose one file for the app of the frame (`os_pick_file`): the path, or null when cancelled. Needs `files.user`.
#[tauri::command]
pub async fn os_frame_pick_file(window: WebviewWindow, host: State<'_, Host>, id: String, title: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_frame_pick_file", json!({"id": id, "title": title})).await
}

/// Open a link in the system browser for the app of the frame (`os_open_external`). http, https and mailto only. Needs `network`.
/// UNIFY-4: the default handler is `ShellHooks::open_external`.
#[tauri::command]
pub async fn os_frame_open_external(window: WebviewWindow, host: State<'_, Host>, id: String, url: String) -> R<Value> {
    shell_call(&window, &host, "os_frame_open_external", json!({"id": id, "url": url})).await
}

/// Show a desktop notice for the app of the frame (`os_notify` on the desktop). OS-NOTIFY-1 ("It is an OS"): the notice shows
/// inside BattalionOS, never as a host OS toast: the host tells the shell `os://os-notice` `{id, app, title, text, tag, route}`
/// and the shell draws a toast on its desktop and keeps it in the tray's notice list. `args` is the page's (`title`, `text?`,
/// `tag?`, `route?`; a repeat with the same tag replaces the shown one). A click is `os_notice_click`. Needs `notifications`; at
/// most `NOTIFY_PER_MINUTE` a minute per app.
#[tauri::command]
pub async fn os_frame_notify(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_notify", json!({"id": id, "args": args})).await
}

/// OS-NOTIFY-1 / PUSH-1: the payloads of an app's notice (WEB-1B: in `battalion_host::shell` with `os_frame_notify`).
pub use battalion_host::shell::{os_notice, phone_notice};

/// OS-NOTIFY-1: the person clicked an in-OS notice of app `id` (its toast or its row in the tray list). As a click on the old
/// host toast: BattalionOS comes to the front, the app opens (`os://app-open`) and `os://frame-notify-click` `{id, tag, route}`
/// tells that app's frame (`os_notify_click`, in the main window or the app's native window). The shell only.
#[tauri::command]
pub async fn os_notice_click(window: WebviewWindow, host: State<'_, Host>, id: String, tag: Option<String>, route: Option<String>) -> R<()> {
    let me = present(&window, "os_notice_click")?;
    authorize_shell(&me.label, "os_notice_click").map_err(|e| e.to_string())?;
    crate::access::app_label(&id).map_err(|e| e.to_string())?;
    // UNIFY-4: the window step is the host's hook (`ShellHooks::bring_to_front`), so the command carries no platform cfg.
    host.shell.bring_to_front();
    let uid = me.principal.uid.as_str();
    host.shell.emit_user(uid, crate::events::APP_OPEN, id.as_str());
    host.shell.emit_user(uid, crate::events::FRAME_NOTIFY_CLICK, json!({"id": id, "tag": tag, "route": route}));
    Ok(())
}

/// FS-API-1: a file call of an app's page in a frame (`os_fs_list`, `os_fs_stat`, `os_fs_read`, `os_fs_watch`, `os_fs_unwatch`;
/// FS-API-2 adds `os_fs_write`, `os_fs_mkdir`, `os_fs_rename`, `os_fs_copy`, `os_fs_trash`, `os_fs_delete`, needing `files.write`),
/// under the OS root only (`battalion-host::fs` resolves and checks every path). Needs `files.read` in the installed manifest. A
/// watch's changes go to the shell as `os://frame-fs-changed` `{id, watch, path, change}`, for that app's frame only. Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_fs(window: WebviewWindow, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_fs", json!({"id": id, "cmd": cmd, "args": args})).await
}

/// FS-API-2: the shell closed app `id`'s frame: its file watches end (the poller stops telling a frame that is gone). Main only.
#[tauri::command]
pub async fn os_frame_fs_close(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_frame_fs_close", json!({"id": id})).await
}

/// OPEN-WITH-1: app `id`'s page asks the OS to open a file under the OS root (`os_open_with {path, appId?}`). No permission
/// beyond the path, which must resolve to a file under the root (`battalion-host::fs`). With `appId` that app (it must declare
/// the type) opens it; else the remembered default for the type; else `{choose: [{id, name, label}], path, ext}` and the shell
/// asks the person, then calls `os_open_with_pick` (main; a native window has no chooser). Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_open_with(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_open_with", json!({"id": id, "args": args})).await
}

/// OPEN-WITH-1: the person chose app `appId` in the shell's chooser for file `path`; `always` remembers it for the type. The app
/// must still open the type. Main only.
#[tauri::command]
pub async fn os_open_with_pick(window: WebviewWindow, host: State<'_, Host>, path: String, app_id: String, always: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_open_with_pick", json!({"path": path, "appId": app_id, "always": always})).await
}

/// OPEN-WITH-1: the default app per file type, for the OS settings: `{ext: appId}`; `clear` forgets the one of that extension
/// first. Main only.
#[tauri::command]
pub async fn os_open_with_defaults(window: WebviewWindow, host: State<'_, Host>, clear: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_open_with_defaults", json!({"clear": clear})).await
}

/// OPEN-WITH-1: the files handed to app `id` by "open with" since it last asked (`os_open_file_take`): paths under the OS root,
/// oldest first, each given once. Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_open_file_take(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_frame_open_file_take", json!({"id": id})).await
}

/// FS-API-1: the OS root folder for the OS settings (`{root}`: its real path, created when missing). Main only.
#[tauri::command]
pub async fn os_fs_info(window: WebviewWindow, host: State<'_, Host>, path: Option<String>, cursor: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_fs_info", json!({"path": path, "cursor": cursor})).await
}

/// APP-API-1: a store call of an app's page in a frame (`os_store_get`, `os_store_set`, `os_store_delete`, `os_store_list`). The store
/// is app `id`'s own (`<home>/data/<id>/store.json`, `battalion-host::appstore`); `id` is the frame's app, so a page never names
/// another app's store. No manifest permission; the app must be installed. Works on a phone too (it is a file in the OS home). Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_store(window: WebviewWindow, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_store", json!({"id": id, "cmd": cmd, "args": args})).await
}

/// AND-4: a native call of an app's page on a phone (`os_pick_folder`, `os_pick_file`, `os_open_external`, `os_notify`, `os_phone_call`,
/// `os_scan_code`). The host checks the app's installed manifest and the arguments; the shell then hands `{call, args}` to the
/// app's own slot, which runs it with Android (document picker, intent, notification channel, code scanner). Main only.
#[tauri::command]
pub async fn os_frame_phone_call(window: WebviewWindow, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_phone_call", json!({"id": id, "cmd": cmd, "args": args})).await
}

/// Open the sign-in window of the app of the frame (`os_login_window_open`): a window of the OS with no capability and its own
/// data folder, showing `url`. Every web address it reaches is sent to the shell (`os://frame-login-url`), and its end
/// (`os://frame-login-closed`). One per app: a second call replaces the first. Needs `login.window`.
#[tauri::command]
pub async fn os_frame_login_open(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String, url: String) -> R<()> {
    let me = present(&window, "os_frame_login_open")?;
    crate::access::authorize_frame(&me.label, "os_frame_login_open", &id).map_err(|e| e.to_string())?;
    allowed(&host, &id, crate::frame_calls::LOGIN_WINDOW_OPEN).await?;
    let target: tauri::Url = crate::frame_calls::login_url(&url)?.parse().map_err(|e| format!("not a web address: {e}"))?;
    let uid = me.principal.uid.to_string();
    let label = crate::access::person_label(&crate::frame_calls::login_label(&id), &uid);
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
    let data = me.principal.scoped(&host.paths).webview_dir(&id).map_err(|e| e.0)?;
    let data = data.with_file_name(format!("{}-login", data.file_name().and_then(|n| n.to_str()).unwrap_or("app")));
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    let (seen, seen_by, app_id) = (host.shell.clone(), uid.clone(), id.clone());
    // WINDOW-MODEL-1: the sign-in window carries its app's icon (or the OS icon), never Tauri's default.
    let win = crate::os_window::builder(&app, &label, WebviewUrl::External(target), crate::host::app_icon_path(&host.paths, &id).as_deref())?;
    // AND-1: title, size and placement are desktop calls; on a phone the window fills the screen.
    #[cfg(desktop)]
    let win = win.title("Sign in").inner_size(520.0, 760.0).center();
    let win = win
        .data_directory(data)
        // PAIR-FIX-1: the page is another site's.
        .initialization_script(crate::os_window::NO_BRIDGE)
        .on_navigation(move |u| {
            if matches!(u.scheme(), "http" | "https") {
                seen.emit_user(&seen_by, crate::events::FRAME_LOGIN_URL, json!({"id": app_id, "url": u.to_string()}));
            }
            true
        })
        .build()
        .map_err(|e| e.to_string())?;
    let (closed, app_id) = (host.shell.clone(), id);
    win.on_window_event(move |e| {
        if matches!(e, tauri::WindowEvent::Destroyed) {
            if REPLACING.lock().unwrap_or_else(|p| p.into_inner()).contains(&label) {
                return;
            }
            closed.emit_user(&uid, crate::events::FRAME_LOGIN_CLOSED, json!({"id": app_id}));
        }
    });
    Ok(())
}

/// Close the sign-in window of the app of the frame (`os_login_window_close`). Needs `login.window`; nothing open is not an error.
#[tauri::command]
pub async fn os_frame_login_close(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, id: String) -> R<()> {
    let me = present(&window, "os_frame_login_close")?;
    crate::access::authorize_frame(&me.label, "os_frame_login_close", &id).map_err(|e| e.to_string())?;
    allowed(&host, &id, crate::frame_calls::LOGIN_WINDOW_CLOSE).await?;
    if let Some(w) = app.get_webview_window(&crate::access::person_label(&crate::frame_calls::login_label(&id), me.principal.uid.as_str())) {
        w.close().map_err(|e| e.to_string())?;
    }
    Ok(())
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
pub async fn os_badge(window: WebviewWindow, host: State<'_, Host>, count: Option<u64>, text: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_badge", json!({"count": count, "text": text})).await
}

/// Bring the desktop (the `main` window) to the front and leave the calling app's window open, minimized.
#[tauri::command]
pub async fn os_show_desktop(window: WebviewWindow, app: AppHandle) -> R<()> {
    let me = present(&window, "os_show_desktop")?;
    authorize_self(&me.label, "os_show_desktop").map_err(|e| e.to_string())?;
    // FAR-LOCK-1: an app asked while the session is locked (LOCK-PERSON-1: or its person is away): nothing comes into view.
    if crate::cover::hidden(window.label()) {
        return Ok(());
    }
    // BOS-BG-1: the desktop runs in the background (no window): build it again, in front, and minimize the caller as below.
    #[cfg(not(bos_mobile))]
    if app.get_webview_window(&main_label()).is_none() {
        crate::front::bring_main_to_front(&app);
        #[cfg(desktop)]
        return window.minimize().map_err(|e| e.to_string());
        #[cfg(mobile)]
        return Ok(());
    }
    let main = app.get_webview_window(&main_label()).ok_or("the desktop window is not open")?;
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
    let me = present(&window, "os_close_app_window")?;
    authorize_app(&me.label, &id).map_err(|e| e.to_string())?;
    let label = crate::access::person_label(&crate::access::app_label(&id).map_err(|e| e.to_string())?, me.principal.uid.as_str());
    if let Some(w) = app.get_webview_window(&label) {
        w.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn os_catalog(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_catalog", json!({})).await
}

#[tauri::command]
pub async fn os_install_app(window: WebviewWindow, host: State<'_, Host>, id: String, channel: Option<String>, accept: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_install_app", json!({"id": id, "channel": channel, "accept": accept})).await
}

/// (BOS-19) The app a start from outside asked for (`--open <id>`), once: the shell calls this when it has loaded and when it
/// hears `os://open-request`. `null` when there is none.
#[tauri::command]
pub async fn os_take_open_request(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_take_open_request", json!({})).await
}

/// (OS-NOTIFY-2) The OS's own notices waiting for the shell (the "recovered" ones: safe mode, an OS update rolled back), once,
/// in the shape of `os://os-notice`. `id` is empty: no app is behind them, so there is nothing to open. The shell calls this
/// when it has started listening for notices.
#[tauri::command]
pub async fn os_take_os_notices(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_take_os_notices", json!({})).await
}

/// Keep the Start menu in step with the installed apps (one shortcut each). A failure is logged, never an install failure.
pub async fn sync_shortcuts(host: &Host) {
    let (p, a) = (host.paths.clone(), host.armory.clone());
    if let Ok(Err(e)) = blocking(move || crate::shortcuts::sync(&p, &a)).await {
        eprintln!("start menu shortcuts: {e}");
    }
}

/// REF-AFTER-1: the one sequence after an app's files change (WEB-1B: `ShellApi::after_change`), on the blocking pool.
pub(crate) async fn after_change(host: &Host, change: battalion_host::shell::Change) {
    let shell = host.shell.clone();
    let uid = shell.signed_in_uid();
    let _ = blocking(move || shell.after_change(&uid, change)).await;
}

/// Update app `id` on its channel. Only that app is stopped and started again; the OS and every other app keep running.
/// UPDATE-LIVE-1: the new version is staged first, then a running app is asked to get ready and the update applies by itself
/// once it is. `now` = "Update now" (the app checkpoints at once). An app that does not get ready in time is not an error: the
/// answer is `{notReady: true, version, reason, etaMs}` and the shell offers "Update now" and "Later".
#[tauri::command]
pub async fn os_update_app(window: WebviewWindow, host: State<'_, Host>, id: String, now: Option<bool>, accept: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_update_app", json!({"id": id, "now": now, "accept": accept})).await
}

/// UPDATE-LIVE-1 "Later" (WEB-1B: `ShellApi::update_later`), for the desktop's own callers (AUTO-UPDATE-1).
pub(crate) async fn update_later(host: &Host, id: String) -> R<Value> {
    let shell = host.shell.clone();
    let uid = shell.signed_in_uid();
    blocking(move || shell.update_later(&uid, id)).await?
}

/// The body of `os_update_app` (WEB-1B: `ShellApi::update_app`), for the desktop's own callers (AUTO-UPDATE-1).
pub(crate) async fn update_app(host: &Host, id: String, now: Option<bool>) -> R<Value> {
    let shell = host.shell.clone();
    let uid = shell.signed_in_uid();
    blocking(move || shell.update_app(&uid, id, now)).await?
}

/// KEY-MISMATCH-UPDATE-1: install the version `source` offers for app `id` in place of the installed one and pin that source's
/// publisher key ("Test version X from <source>", and the way back to the release). `fingerprint` is the key fingerprint the
/// person confirmed; another one is refused with the real one and changes nothing. The app's data is kept.
#[tauri::command]
pub async fn os_switch_app_source(window: WebviewWindow, host: State<'_, Host>, id: String, source: String, fingerprint: String) -> R<Value> {
    shell_call(&window, &host, "os_switch_app_source", json!({"id": id, "source": source, "fingerprint": fingerprint})).await
}

/// APP-COMPAT-1: "Update x (local build: <repo>)": install the newer version local repo `source` offers for app `id`, in place,
/// data and permissions kept. The first build from a repo signed by another key than the app's answers `{confirm: "trustsSource",
/// source, fingerprint, keeps, message}` and changes nothing; called again with that `fingerprint`, the repo is trusted from then
/// on and later builds apply with no confirm. An incompatible build is refused before any download.
#[tauri::command]
pub async fn os_update_app_local(window: WebviewWindow, host: State<'_, Host>, id: String, source: String, fingerprint: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_update_app_local", json!({"id": id, "source": source, "fingerprint": fingerprint})).await
}

/// APP-COMPAT-1: "Back to release": app `id` runs a local build; install the version its release source offers again (newer or
/// older), under the release's key, data and permissions kept.
#[tauri::command]
pub async fn os_app_back_to_release(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_app_back_to_release", json!({"id": id})).await
}

/// ARMORY-CHANNEL-SWITCH: move app `id` to another channel its catalog entry lists. Nothing is installed: only the channel is
/// saved, the channel's feed is read (so the list shows its version), and every window hears the change. An update from there
/// still refuses a version that is not newer than the installed one (never a silent downgrade).
#[tauri::command]
pub async fn os_set_app_channel(window: WebviewWindow, host: State<'_, Host>, id: String, channel: String) -> R<Value> {
    shell_call(&window, &host, "os_set_app_channel", json!({"id": id, "channel": channel})).await
}

/// UPDATE-LIVE-1 "Later": app `id` updates by itself at its next start or the next moment it is idle. Answers the version.
#[tauri::command]
pub async fn os_update_later(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_update_later", json!({"id": id})).await
}

/// UPDATE-LIVE-1: every app with a pending update ("Later") that is idle now is updated (a busy one stays pending). Called on the
/// desktop's timer.
pub async fn apply_pending_updates(_app: &AppHandle, host: &Host) {
    let shell = host.shell.clone();
    let uid = shell.signed_in_uid();
    let _ = blocking(move || shell.apply_pending_updates(&uid)).await;
}

/// Go back to the previous version of app `id` (refused when the state schema changed).
#[tauri::command]
pub async fn os_rollback_app(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_rollback_app", json!({"id": id})).await
}

/// Remove app `id`: its window closes, its process stops, its versions go. Its state folder stays.
#[tauri::command]
pub async fn os_remove_app(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_remove_app", json!({"id": id})).await
}

/// REF-RM-2: the app's window closes and its server and pages entries go (before its files are removed). WEB-1B: the desktop's
/// `ShellHooks::close_app_surfaces`.
pub(crate) fn close_app_surfaces(app: &AppHandle, host: &Host, id: &str) -> Result<(), String> {
    crate::access::app_label(id).map_err(|e| e.to_string())?;
    // Everyone's: the app's files are one copy.
    for (label, _) in crate::host::app_windows(app, id) {
        if let Some(w) = app.get_webview_window(&label) {
            w.close().map_err(|e| e.to_string())?;
        }
        host.servers.lock().unwrap_or_else(|p| p.into_inner()).remove(&label);
    }
    host.pages.lock().unwrap_or_else(|p| p.into_inner()).retain(|k, _| k.split('/').nth(1) != Some(id));
    Ok(())
}

/// REF-RM-2: the one shell cleanup after app `id` was removed (WEB-1B: `ShellApi::on_removed`), on the blocking pool.
pub(crate) async fn on_removed(host: &Host, id: &str) {
    let (shell, id) = (host.shell.clone(), id.to_string());
    let uid = shell.signed_in_uid();
    let _ = blocking(move || shell.on_removed(&uid, &id)).await;
}

/// Exit: the exit handler in main.rs stops every running app cleanly, then the OS ends.
#[tauri::command]
pub async fn os_exit(window: WebviewWindow, app: AppHandle) -> R<()> {
    let me = present(&window, "os_exit")?;
    authorize_shell(&me.label, "os_exit").map_err(|e| e.to_string())?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn os_open_login(window: WebviewWindow, app: AppHandle) -> R<()> {
    let me = present(&window, "os_open_login")?;
    authorize_shell(&me.label, "os_open_login").map_err(|e| e.to_string())?;
    open_login_window(&app, false)
}

/// UNIFY-4: the desktop's `ShellHooks::pick`: the native dialog (rfd) over the calling window `label`. A phone: the system picker
/// (tauri-plugin-dialog), files only; it has no general folder pick, so a folder answers `not_available`. Runs on the blocking pool
/// (the shell table's body), so it may wait for the person.
pub(crate) fn native_pick(app: &AppHandle, label: &str, what: &battalion_host::shell::Pick) -> Result<Option<String>, battalion_host::shell::ShellError> {
    use battalion_host::shell::Pick;
    #[cfg(not(bos_mobile))]
    {
        let mut d = rfd::FileDialog::new();
        // Only a window of the person at the screen asks here (`ShellApi::authorize_present`).
        if let Some(w) = app.get_webview_window(&crate::access::person_label(label, signed_in_uid().as_str())) {
            d = d.set_parent(&w);
        }
        let picked = match what {
            Pick::Folder { title } => d.set_title(title).pick_folder(),
            Pick::File { title, filter: Some((name, exts)) } => d.set_title(title).add_filter(name, exts).pick_file(),
            Pick::File { title, filter: None } => d.set_title(title).pick_file(),
        };
        Ok(picked.map(|p| p.to_string_lossy().into_owned()))
    }
    #[cfg(bos_mobile)]
    {
        use tauri_plugin_dialog::DialogExt;
        let _ = label;
        match what {
            Pick::Folder { .. } => Err(battalion_host::shell::ShellError::new("not_available", "choosing a folder is not available on this device [not_available]")),
            Pick::File { title, filter } => {
                let mut d = app.dialog().file().set_title(title);
                if let Some((name, exts)) = filter {
                    let exts: Vec<&str> = exts.iter().map(String::as_str).collect();
                    d = d.add_filter(name, &exts);
                }
                Ok(d.blocking_pick_file().map(|f| f.to_string()))
            }
        }
    }
}

/// UNIFY-4: the desktop's `ShellHooks::open_external`: the host OS's default handler (`open`); a phone's through
/// tauri-plugin-opener. `url` is already checked (http, https, mailto).
pub(crate) fn native_open(app: &AppHandle, url: &str) -> R<()> {
    #[cfg(not(bos_mobile))]
    {
        let _ = app;
        open::that_detached(url).map_err(|e| e.to_string())
    }
    #[cfg(bos_mobile)]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
    }
}

/// UNIFY-4: the desktop's `ShellHooks::login_done`: a sign-in finished, the login window closes (the session is already unlocked,
/// so its close guard lets it go).
pub(crate) fn close_login_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(crate::access::LOGIN) {
        let _ = w.close();
    }
}

/// BOS-SIGNIN-WINDOW-1: how the desktop sign-in window is made. Always a normal window (title bar, move, minimize, resize): the owner
/// could not minimize or move the old full-screen cover. No kiosk/shell mode exists in this OS, so none is kept. A phone's one window
/// is full screen already and never reads this.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LoginWindowPlan {
    pub fullscreen: bool,
    pub always_on_top: bool,
    pub decorations: bool,
    pub resizable: bool,
}

pub(crate) fn login_window_plan(_cover: bool) -> LoginWindowPlan {
    LoginWindowPlan { fullscreen: false, always_on_top: false, decorations: true, resizable: true }
}

/// The sign-in window's size and the room its title bar takes above the page (logical px).
const LOGIN_SIZE: (f64, f64) = (420.0, 560.0);
const LOGIN_TITLE_PX: f64 = 40.0;

/// The sign-in page's size on a screen whose work area is `work`: its own, smaller where the screen is (a 1366x768 laptop at 150%
/// has about 911x470), so the title bar and the Sign in button are on it; the page scrolls.
pub(crate) fn login_window_size(work: Option<battalion_app_api::geometry::Surface>) -> (f64, f64) {
    work.map_or(LOGIN_SIZE, |s| (LOGIN_SIZE.0.min(s.w), LOGIN_SIZE.1.min(s.h - LOGIN_TITLE_PX)))
}

/// UR-7: open (or focus) the login window. `cover`: the session is locked, so the window cannot be closed until a sign-in unlocks
/// it; apps keep running. BOS-SIGNIN-WINDOW-1: it is a normal window, never full screen or on top; what hides the others is `cover`.
pub fn open_login_window(app: &AppHandle, cover: bool) -> R<()> {
    #[cfg(mobile)]
    let _ = cover;
    // A test build only (release-os.ps1 refuses to sign a program that names it): the sign-in fails, to prove that an update nobody
    // can sign in to goes back.
    #[cfg(feature = "test-update")]
    if std::env::var_os("BOS_QA_NO_SIGN_IN").is_some() {
        return Err("the sign-in window is off (BOS_QA_NO_SIGN_IN)".into());
    }
    #[cfg(not(bos_mobile))]
    let Some(_one) = crate::cover::one_sign_in(true) else { return Ok(()) };
    // Waited for another one, and a person signed in meanwhile.
    #[cfg(not(bos_mobile))]
    if cover && !crate::cover::covered() {
        return Ok(());
    }
    if let Some(w) = app.get_webview_window(crate::access::LOGIN) {
        // BOS-SIGNIN-WINDOW-1: a window left full screen by an older build is put back to a normal one.
        #[cfg(desktop)]
        {
            let plan = login_window_plan(cover);
            let _ = w.set_fullscreen(plan.fullscreen);
            let _ = w.set_always_on_top(plan.always_on_top);
            let _ = w.unminimize();
        }
        #[cfg(not(bos_mobile))]
        crate::cover::show_for_certain(&w);
        #[cfg(bos_mobile)]
        let _ = w.show();
        // FAR-LOCK-1: it is there: one that Windows would not bring forward is no reason to take a lock back.
        let _ = w.set_focus();
        return Ok(());
    }
    let b = crate::os_window::builder(app, crate::access::LOGIN, WebviewUrl::App("login.html".into()), None)?.title("Sign in");
    #[cfg(desktop)]
    let b = {
        let plan = login_window_plan(cover);
        use crate::native::NativeWindows;
        let (w, h) = login_window_size(crate::native_tauri::TauriNative::of(app, signed_in_uid().as_str()).monitors().first().map(|m| m.work));
        b.fullscreen(plan.fullscreen).always_on_top(plan.always_on_top).decorations(plan.decorations).resizable(plan.resizable).inner_size(w, h).center()
    };
    // SIGNIN-COVER-1: made out of view, so that the cover knows it before it is in view.
    #[cfg(not(bos_mobile))]
    let b = b.visible(false);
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
    #[cfg(not(bos_mobile))]
    {
        crate::cover::mark_sign_in(&w);
        crate::cover::show_for_certain(&w);
        let _ = w.set_focus();
        // The sign-in came in between (another way in): no window is left over.
        if cover && !crate::cover::covered() {
            let _ = w.close();
        }
    }
    Ok(())
}

/// UR-7: lock the BattalionOS session (the shell's Lock, an OS lock with `login.lockOnOsLock`). Refused with login off. UNIFY-4: the
/// shell's (`ShellApi::lock_session`); covering the desktop and opening the login window is `ShellHooks::show_login`.
pub fn lock_session(_app: &AppHandle, host: &Host) -> R<()> {
    host.shell.lock_session()
}

/// UR-7: lock the session now (main). Refused with login off: nothing but `auto` could unlock it.
#[tauri::command]
pub async fn os_lock(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_lock", json!({})).await
}

/// UR-7: the login state for the shell: `{enabled, locked, user, methods, providers, lockOnOsLock, minPasswordChars, guestEnabled}`. Never a
/// secret. Main.
#[tauri::command]
pub async fn os_login_status(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_login_status", json!({})).await
}

/// UR-7: turn login on or off (`os.login`). On is refused until the owner has a sign-in method. Returns `os_login_status`'s
/// `enabled`.
#[tauri::command]
pub async fn os_login_set(window: WebviewWindow, host: State<'_, Host>, enabled: bool) -> R<Value> {
    shell_call(&window, &host, "os_login_set", json!({"enabled": enabled})).await
}

/// UR-7: set the signed-in person's own password. When they already have one, `current` must match it. Main.
#[tauri::command]
pub async fn os_login_password_set(window: WebviewWindow, host: State<'_, Host>, password: String, current: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_login_password_set", json!({"password": password, "current": current})).await
}

/// UR-8A: everyone in the registry, `[{id, name, role, hasPassword}]`, owner first. Never a secret. Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_list(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_users_list", json!({})).await
}

/// UR-8A: add a person (`id` slug, display `name`, `role` other than `owner`). Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_add(window: WebviewWindow, host: State<'_, Host>, id: String, name: String, role: String) -> R<Value> {
    shell_call(&window, &host, "os_users_add", json!({"id": id, "name": name, "role": role})).await
}

/// UR-8A: remove a person. Their data is kept unless `wipe`. Never the owner, never the last person who can manage users.
/// Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_remove(window: WebviewWindow, host: State<'_, Host>, id: String, wipe: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_users_remove", json!({"id": id, "wipe": wipe})).await
}

/// UR-8A: give a person another role (never `owner`, never the owner's). Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_set_role(window: WebviewWindow, host: State<'_, Host>, id: String, role: String) -> R<Value> {
    shell_call(&window, &host, "os_users_set_role", json!({"id": id, "role": role})).await
}

/// UR-FIX-1: an owner or admin sets or resets another person's password (`password` is hashed with argon2id by the password
/// provider; `login.minPasswordChars` applies). Only the owner sets the owner's. Never logs or returns the secret. Main,
/// `os.users.manage`.
#[tauri::command]
pub async fn os_users_password_set(window: WebviewWindow, host: State<'_, Host>, id: String, password: String) -> R<Value> {
    shell_call(&window, &host, "os_users_password_set", json!({"id": id, "password": password})).await
}

/// UR-8B: the migration's backups (`backup/user-migration-<ts>/`), newest first: `[{name, timestamp, size}]` (timestamp in ms,
/// size in bytes). Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_backups_list(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_users_backups_list", json!({})).await
}

/// UR-8B: delete one migration backup by folder name. Only a `user-migration-<ts>` folder directly under `backup/`; anything
/// else is refused. Main, `os.users.manage`.
#[tauri::command]
pub async fn os_users_backup_delete(window: WebviewWindow, host: State<'_, Host>, name: String) -> R<Value> {
    shell_call(&window, &host, "os_users_backup_delete", json!({"name": name})).await
}

/// UR-8A: let the `guest` role sign in (`login.guestEnabled`) or not. A guest's data is wiped when they sign out. Main,
/// `os.users.manage`. Returns `{guestEnabled}`.
#[tauri::command]
pub async fn os_guest_set(window: WebviewWindow, host: State<'_, Host>, enabled: bool) -> R<Value> {
    shell_call(&window, &host, "os_guest_set", json!({"enabled": enabled})).await
}

/// UR-7: the people the login window offers: `{enabled, locked, current, users: [{id, name, methods}]}`. Guests only when guest
/// sign-in is on. Never a secret. Login window only.
#[tauri::command]
pub async fn os_login_users(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_login_users", json!({})).await
}

/// UR-7: a sign-in from the login window: `user` and their `password`. UNIFY-4: the check and the session switch are the shell's;
/// closing the login window is `ShellHooks::login_done`.
#[tauri::command]
pub async fn os_login_submit(window: WebviewWindow, host: State<'_, Host>, user: String, password: String) -> R<Value> {
    shell_call(&window, &host, "os_login_submit", json!({"user": user, "password": password})).await
}

/// UR-FIX-1: the Guest button of the login window (guest sign-in on, this device only, never on a phone). Login window only.
#[tauri::command]
pub async fn os_login_guest(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_login_guest", json!({})).await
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
pub async fn os_first_run_retry(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_first_run_retry", json!({})).await
}

/// BOS-DEFAULT-INF: the apps the first run installed, once (then empty), for the shell's one-line notice.
#[tauri::command]
pub async fn os_take_first_run_notice(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_take_first_run_notice", json!({})).await
}

// ---- BOS-30: BattalionOS updates itself ------------------------------------------------------------------------------------

fn os_version(app: &AppHandle) -> String {
    app.package_info().version.to_string()
}

/// What the Armory shows about the OS: the version, a newer one if the last check found it, and what the confirm needs to name
/// (apps that report work in flight, apps that will be stopped). Never reads the network.
pub(crate) async fn os_update_json(app: &AppHandle, host: &Host) -> Value {
    let a = host.armory.clone();
    let (busy, running) = blocking(move || (a.os_busy_apps(), a.os_running_apps())).await.unwrap_or_default();
    let a = host.armory.clone();
    let (channel, channels) = blocking(move || (a.os_channel(), a.os_channels())).await.unwrap_or_else(|_| ("stable".into(), battalion_host::armory::osupdate::OS_CHANNELS.to_vec()));
    // UNIFY-7: the one answer shape (`battalion_host::osupdate::state_json`), the desktop's with its channels.
    let s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
    battalion_host::osupdate::state_json(&s, battalion_host::osupdate::StateView { current: &os_version(app), busy: json!(busy), running: json!(running), channels: Some((channel, channels)), extra: None })
}

/// What the OS knows about its own update now. No network. UNIFY-7: a row of the shell table (`authorize_os`), answered by the
/// host's updater through `ShellHooks::os_update_call` ([`armory_os_call`]).
#[tauri::command]
pub async fn os_update_state(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_update_state", json!({})).await
}

/// Read the OS's own feed. A feed that is missing, 404, offline or broken is not an error here: the Armory keeps working and
/// the answer is what was known before.
#[tauri::command]
pub async fn os_update_check(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_update_check", json!({})).await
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
    // Only a real read changes what is known: "nothing newer" clears it, an error (no feed, 404, offline) keeps it; a refused
    // offer is never offered again (UNIFY-7: the one state machine's `checked`).
    match r {
        Ok((channel, read)) => {
            if let Err(e) = &read {
                eprintln!("os update check: {e}");
            }
            host.os_update.lock().unwrap_or_else(|p| p.into_inner()).checked(&channel, read.map_err(|e| e.to_string()));
        }
        Err(e) => eprintln!("os update check: {e}"),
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
pub async fn os_update_set_channel(window: WebviewWindow, host: State<'_, Host>, channel: String) -> R<Value> {
    shell_call(&window, &host, "os_update_set_channel", json!({"channel": channel})).await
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
    shell_call(&window, &host, "os_auto_update_get", json!({})).await
}

/// AUTO-UPDATE-1: change the choice (any of the fields; the rest stay). Answers the stored choice.
#[tauri::command]
pub async fn os_auto_update_set(window: WebviewWindow, host: State<'_, Host>, os: Option<bool>, apps: Option<bool>, quiet_start: Option<i64>, quiet_end: Option<i64>, idle_only: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_auto_update_set", json!({"os": os, "apps": apps, "quietStart": quiet_start, "quietEnd": quiet_end, "idleOnly": idle_only})).await
}

/// MOD-HEADLESS-1: the module host from the shell (`modules.status|swap|rollback|grants|grant|revoke|sync`, right `os.update`).
#[tauri::command]
pub async fn os_modules(window: WebviewWindow, host: State<'_, Host>, cmd: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_modules", json!({"cmd": cmd, "args": args})).await
}

/// WEB-7: Settings > System: the settings, the live minute and the histogram bounds (right `os.telemetry.read`).
#[tauri::command]
pub async fn os_telemetry_get(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_telemetry_get", json!({})).await
}

/// WEB-7: the written minutes of `[from, to)` seconds, grouped by `minute`, `hour` or `day`.
#[tauri::command]
pub async fn os_telemetry_range(window: WebviewWindow, host: State<'_, Host>, from: Option<u64>, to: Option<u64>, group: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_telemetry_range", json!({"from": from, "to": to, "group": group})).await
}

/// WEB-7: switch the sampler or change its retention (right `os.settings`).
#[tauri::command]
pub async fn os_telemetry_set(window: WebviewWindow, host: State<'_, Host>, enabled: Option<bool>, retain_days: Option<u64>, max_mb: Option<u64>, prometheus: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_telemetry_set", json!({"enabled": enabled, "retainDays": retain_days, "maxMb": max_mb, "prometheus": prometheus})).await
}

/// WEB-7: "Clear telemetry": delete the telemetry folder (right `os.settings`).
#[tauri::command]
pub async fn os_telemetry_clear(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_telemetry_clear", json!({})).await
}

/// Update BattalionOS: download and verify the signature BEFORE anything stops, then stop every app the normal way, hand over to the
/// installer and end. A bad signature, a broken download or an app that will not stop is an error and the running version, and its
/// apps, are as they were. The installer (per user, no admin) starts the OS again; the apps that ran start again at that start.
#[tauri::command]
pub async fn os_update_install(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_update_install", json!({})).await
}

/// UNIFY-7: take back an update handed to an installer that answers later (the phone's PackageInstaller cancelled, refused or
/// without permission): the apps start again, the staged file goes, the offer stays. On the desktop the MSI hand-over ends the
/// OS, so there is never one to take back: the answer is the state (or `update_busy` while the update is being prepared).
#[tauri::command]
pub async fn os_update_abort(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_update_abort", json!({})).await
}

/// FS-PRIVATE-1: Settings, "Folders apps can't see": the list.
#[tauri::command]
pub async fn os_fs_private_get(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_fs_private_get", json!({})).await
}

/// FS-PRIVATE-1: hide one more folder (no `path`: the folder dialog); answers the list.
#[tauri::command]
pub async fn os_fs_private_add(window: WebviewWindow, host: State<'_, Host>, path: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_fs_private_add", json!({"path": path})).await
}

/// FS-PRIVATE-1: show one folder to apps again; answers the list.
#[tauri::command]
pub async fn os_fs_private_remove(window: WebviewWindow, host: State<'_, Host>, path: String) -> R<Value> {
    shell_call(&window, &host, "os_fs_private_remove", json!({"path": path})).await
}

/// UNIFY-WEB-1: Settings > Browser access: the saved choice, whether it serves and the addresses to open (the host's hook).
#[tauri::command]
pub async fn os_browser_access_get(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_browser_access_get", json!({})).await
}

/// UNIFY-WEB-1: turn browser access on or off, its port, loopback or LAN (each optional); answers the state.
#[tauri::command]
pub async fn os_browser_access_set(window: WebviewWindow, host: State<'_, Host>, enabled: Option<bool>, port: Option<u64>, lan: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_browser_access_set", json!({"enabled": enabled, "port": port, "lan": lan})).await
}

/// UNIFY-7: the abort of the one state machine, for every host: `staged_ext` names the staged files to drop (`.apk` on the
/// phone). `Ok(true)`: a pending update was taken back and the apps started again.
pub async fn abort_os_update(host: &Host, staged_ext: &'static str) -> R<bool> {
    let taken = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).abort()?;
    if !taken {
        return Ok(false);
    }
    let a = host.armory.clone();
    let failed = blocking(move || {
        if let Ok(rd) = std::fs::read_dir(a.paths().staging()) {
            for e in rd.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(staged_ext)) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        a.os_resume_apps()
    })
    .await?;
    for (id, e) in &failed {
        eprintln!("start {id} after a cancelled update: {e}");
    }
    Ok(true)
}

/// The body of `os_update_install` (and `os_armory_os_install`). UNIFY-7: the moves are the one state machine's
/// (`battalion_host::osupdate::OsUpdateState`); this host adds its install step, the MSI helper ([`InstallStep::Exit`]).
///
/// [`InstallStep::Exit`]: battalion_host::osupdate::InstallStep::Exit
pub async fn install_os_update(app: &AppHandle, host: &Host) -> R<Value> {
    let (upd, feed) = {
        let mut s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        let feed = crate::osupdate::feed().ok_or("this build has no update feed")?;
        (s.begin_install()?, feed)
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
    let finish_err = |host: &Host| host.os_update.lock().unwrap_or_else(|p| p.into_inner()).hand_over_failed();
    let (msi, stopped) = match r {
        Ok(x) => x,
        Err(e) => {
            // OS-LOCAL-CHANNEL-2: a refused installer (wrong key, broken signature) clears its offer at once (the "is ready"
            // notice goes), is never offered again, and its real reason is kept for the person. The error ends with a code
            // (`update_refused` / `update_failed`) so the shell never reads the update's own outcome as an Armory that cannot
            // reach the OS.
            let code = crate::osupdate::update_error_code(&e);
            let why = e.to_string();
            host.os_update.lock().unwrap_or_else(|p| p.into_inner()).staging_failed(&upd, (code == "update_refused").then_some(why.as_str()));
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
    host.os_update.lock().unwrap_or_else(|p| p.into_inner()).handed_over(&battalion_host::osupdate::InstallStep::Exit);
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

/// The OS window's own size (logical px): the area the shell's floats live in and a snap's halves. UNIFY-1: the desktop's
/// `ShellHooks::win_surface`.
pub(crate) fn win_surface(app: &AppHandle) -> battalion_app_api::geometry::Surface {
    let size = app.get_webview_window(&main_label()).and_then(|w| {
        let s = w.inner_size().ok()?;
        let f = w.scale_factor().ok()?;
        Some((s.width as f64 / f, s.height as f64 / f))
    });
    let (w, h) = size.filter(|(w, h)| *w > 0.0 && *h > 0.0).unwrap_or((battalion_host::shell::DEFAULT_SURFACE.w, battalion_host::shell::DEFAULT_SURFACE.h));
    battalion_app_api::geometry::Surface::sized(w, h)
}

/// `os://win` to the owning app's windows only (UNIFY-1: `ShellApi::emit_win`, the one sender the shell table's window bodies use).
pub(crate) fn emit_win(app: &AppHandle, uid: &str, id: &str, ev: Value) {
    let Some(host) = app.try_state::<Host>() else { return };
    host.shell.emit_win(uid, id, ev);
}

/// A phone has no windows of its own.
pub(crate) const OS_WINDOWS: bool = cfg!(not(bos_mobile));

/// UNIFY-1 (the desktop's `ShellHooks::win_place`): a native window lives on a monitor, not in the OS window: its surface is that
/// monitor's work area (the saved one while it is attached, else the primary), so a window whose monitor is gone is clamped back on
/// screen; with no position asked it gets the monitor's default box. Answers the monitor's name.
pub(crate) fn win_place(app: &AppHandle, args: &mut Value, saved: Option<&crate::windows::Saved>, surface: &mut battalion_app_api::geometry::Surface) -> R<Option<String>> {
    use crate::native::{self, NativeWindows};
    let asked = args.get("kind").and_then(Value::as_str);
    if asked == Some("native") || (asked.is_none() && saved.is_some_and(|s| s.kind == crate::windows::Kind::Native)) {
        let engine = crate::native_tauri::TauriNative::of(app, signed_in_uid().as_str());
        let monitors = engine.monitors();
        if let Some(m) = native::pick_monitor(saved, &monitors) {
            *surface = m.work;
            if args.get("bounds").is_none_or(Value::is_null) {
                args["bounds"] = serde_json::to_value(native::default_bounds(&m.work)).map_err(|e| e.to_string())?;
            }
            return Ok(Some(m.name.clone()));
        }
    }
    Ok(None)
}

/// UNIFY-1 (the desktop's `ShellHooks::win_native`): the engine step one window call takes for a native window, after the shell's
/// rules changed the table.
#[allow(clippy::too_many_arguments)]
pub(crate) fn win_native(app: &AppHandle, host: &Host, wm: &crate::windows::Windows, id: &str, cmd: &str, args: &Value, result: &Value, before: Option<&crate::windows::Window>, monitor: Option<String>) -> R<()> {
    use crate::native::{self, NativeWindows, Step};
    // The desk is its person's, and so is the window.
    let engine = crate::native_tauri::TauriNative::of(app, wm.paths().user().as_str());
    match native::step(cmd, args, result, before) {
        Some(Step::Create { wid }) => open_native(&engine, host, wm, id, &wid, monitor)?,
        Some(Step::Close(n)) => engine.close(&n),
        Some(Step::State(n, s)) => engine.set_state(&n, s),
        Some(Step::Badge(n, b)) => engine.set_badge(&n, b.as_deref()),
        None => {}
    }
    Ok(())
}

/// WM-7 (POPOUT-1: users see what each window costs): `memoryMb` on each native window of an `os_win_list` answer, where the
/// engine tells it. Asked all at once, each answer with a short wait, so a slow runtime never holds the list.
pub(crate) fn add_memory(app: &AppHandle, uid: &str, result: &mut Value) {
    use crate::native::NativeWindows;
    let engine = crate::native_tauri::TauriNative::of(app, uid);
    let Some(m) = engine.memory_level() else { return };
    let Some(list) = result.as_array_mut() else { return };
    let mut asks = Vec::new();
    for (i, w) in list.iter().enumerate() {
        if w.get("kind").and_then(Value::as_str) != Some("native") {
            continue;
        }
        let Some(n) = w.get("wid").and_then(Value::as_str).and_then(crate::native::label_of) else { continue };
        let (tx, rx) = std::sync::mpsc::channel();
        m.memory_mb(&n, Box::new(move |mb| {
            let _ = tx.send(mb);
        }));
        asks.push((i, rx));
    }
    for (i, rx) in asks {
        if let Ok(Some(mb)) = rx.recv_timeout(std::time::Duration::from_millis(1500)) {
            list[i]["memoryMb"] = json!(mb);
        }
    }
}

/// WM-6: put native window `wid` (already in the table) on screen: the OS host page with one frame of the app at its route, in the
/// app's own webview data directory (the same one `open_app_window` uses). A window that cannot be made leaves the table again.
fn open_native(engine: &crate::native_tauri::TauriNative, host: &Host, wm: &crate::windows::Windows, id: &str, wid: &str, monitor: Option<String>) -> R<()> {
    use crate::native::{self, NativeWindows};
    let w = wm.list(Some(id)).map_err(|e| e.to_string())?.into_iter().find(|w| w.wid == wid).ok_or_else(|| format!("no window {wid}"))?;
    let label = native::label_of(wid).ok_or_else(|| format!("no window {wid}"))?;
    let made = (|| -> R<native::NativeId> {
        let mine = wm.paths();
        let page = crate::host::page_of(&mine, &host.sups.for_user(&mine.user()), &host.pages, id)?;
        let data_dir = mine.webview_dir(id).map_err(|e| e.0)?;
        let route = w.route.clone().unwrap_or_else(|| "/".into());
        let script = native::host_script(id, wid, &w.title, &page.origin, &route);
        let title = if w.title.is_empty() { id.to_string() } else { w.title.clone() };
        let icon = crate::host::app_icon_path(&host.paths, id);
        let spec = native::NativeSpec { id: label, app: id.into(), wid: wid.into(), title, script, bounds: w.bounds, state: w.state, data_dir, icon };
        engine.create(&spec)
    })();
    match made {
        Ok(_) => {
            if monitor.is_some() {
                let _ = wm.update(id, wid, crate::windows::Patch { monitor, ..Default::default() });
            }
            Ok(())
        }
        Err(e) => {
            let _ = wm.close(id, wid);
            Err(format!("the window could not be opened: {e}"))
        }
    }
}

/// UNIFY-1 (the desktop's `ShellHooks::win_closed`): window `w` left the table because its app stopped: a native one is closed on
/// screen (a float lives in the shell, which drops it on `closed`).
pub(crate) fn close_native(app: &AppHandle, uid: &str, w: &crate::windows::Window) {
    use crate::native::NativeWindows;
    if w.kind == crate::windows::Kind::Native {
        if let Some(n) = crate::native::label_of(&w.wid) {
            crate::native_tauri::TauriNative::of(app, uid).close(&n);
        }
    }
}

/// WM-6 `bos.windows.restoreOnStart`: app `id` started; reopen the native windows it had (route and geometry are saved), through
/// the shell's window rules as the app.
pub(crate) fn restore_native_of(host: &Host, uid: &str, id: &str) {
    if !OS_WINDOWS || !crate::windows::WindowSettings::load(&host.paths).restore_on_start {
        return;
    }
    let Ok(wm) = host.shell.windows_of(uid) else { return };
    let saved = wm.saved(id).unwrap_or_default();
    for (key, s) in saved.into_iter().filter(|(_, s)| s.kind == crate::windows::Kind::Native && s.route.is_some()) {
        let args = json!({"key": key, "kind": "native", "title": s.title, "route": s.route});
        if let Err(e) = host.shell.win_run(uid, id, crate::win_calls::OPEN, args, false, None) {
            eprintln!("restore window {key} of {id}: {e}");
        }
    }
}

/// Open a window of the calling app (`key` already open: focus it). `{wid, kind, state, bounds, restored}`.
#[tauri::command]
pub async fn os_win_open(window: WebviewWindow, host: State<'_, Host>, key: String, kind: Option<Value>, title: Option<String>, icon: Option<String>, route: Option<String>, bounds: Option<Value>, state: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_win_open", json!({"key": key, "kind": kind, "title": title, "icon": icon, "route": route, "bounds": bounds, "state": state})).await
}

#[tauri::command]
pub async fn os_win_close(window: WebviewWindow, host: State<'_, Host>, wid: String) -> R<Value> {
    shell_call(&window, &host, "os_win_close", json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_minimize(window: WebviewWindow, host: State<'_, Host>, wid: String) -> R<Value> {
    shell_call(&window, &host, "os_win_minimize", json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_restore(window: WebviewWindow, host: State<'_, Host>, wid: String) -> R<Value> {
    shell_call(&window, &host, "os_win_restore", json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_maximize(window: WebviewWindow, host: State<'_, Host>, wid: String) -> R<Value> {
    shell_call(&window, &host, "os_win_maximize", json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_focus(window: WebviewWindow, host: State<'_, Host>, wid: String) -> R<Value> {
    shell_call(&window, &host, "os_win_focus", json!({"wid": wid})).await
}

#[tauri::command]
pub async fn os_win_snap(window: WebviewWindow, host: State<'_, Host>, wid: String, zone: String) -> R<Value> {
    shell_call(&window, &host, "os_win_snap", json!({"wid": wid, "zone": zone})).await
}

/// Title, icon, badge, attention, and bounds (inline only). Absent fields stay as they are.
#[tauri::command]
pub async fn os_win_set(window: WebviewWindow, host: State<'_, Host>, wid: String, title: Option<String>, icon: Option<String>, badge: Option<Value>, attention: Option<bool>, bounds: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_win_set", json!({"wid": wid, "title": title, "icon": icon, "badge": badge, "attention": attention, "bounds": bounds})).await
}

/// The calling app's own windows, in z order.
#[tauri::command]
pub async fn os_win_list(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_win_list", json!({})).await
}

#[tauri::command]
pub async fn os_frame_win_open(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_win_open", json!({"id": id, "args": args})).await
}

#[tauri::command]
pub async fn os_frame_win_close(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_win_close", json!({"id": id, "args": args})).await
}

#[tauri::command]
pub async fn os_frame_win_minimize(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_win_minimize", json!({"id": id, "args": args})).await
}

#[tauri::command]
pub async fn os_frame_win_restore(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_win_restore", json!({"id": id, "args": args})).await
}

#[tauri::command]
pub async fn os_frame_win_maximize(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_win_maximize", json!({"id": id, "args": args})).await
}

#[tauri::command]
pub async fn os_frame_win_focus(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_win_focus", json!({"id": id, "args": args})).await
}

#[tauri::command]
pub async fn os_frame_win_snap(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_win_snap", json!({"id": id, "args": args})).await
}

#[tauri::command]
pub async fn os_frame_win_set(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_win_set", json!({"id": id, "args": args})).await
}

#[tauri::command]
pub async fn os_frame_win_list(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_win_list", json!({"id": id, "args": args})).await
}

/// WM-8: the shell moved or resized float window `wid` of app `id` (drag, resize, snap-off). `{state, bounds}`.
#[tauri::command]
pub async fn os_shell_win_bounds(window: WebviewWindow, host: State<'_, Host>, id: String, wid: String, bounds: battalion_app_api::geometry::Rect) -> R<Value> {
    shell_call(&window, &host, "os_shell_win_bounds", json!({"id": id, "wid": wid, "bounds": bounds})).await
}

/// WIN-POPIN-1: "Dock back into BattalionOS": the popped-out native window `wid` closes and its float opens in the OS.
#[tauri::command]
pub async fn os_shell_win_pop_in(window: WebviewWindow, host: State<'_, Host>, id: String, wid: String) -> R<Value> {
    shell_call(&window, &host, "os_shell_win_pop_in", json!({"id": id, "wid": wid})).await
}

/// WM-8 (owner 11-28): "Pop out to its own window" on a float's title bar.
#[tauri::command]
pub async fn os_shell_win_pop_out(window: WebviewWindow, host: State<'_, Host>, id: String, wid: String) -> R<Value> {
    shell_call(&window, &host, "os_shell_win_pop_out", json!({"id": id, "wid": wid})).await
}

/// WINDOW-MODEL-1: open (from its `ui.window`) or bring forward app `id`'s main window. Answers the window row.
#[tauri::command]
pub async fn os_shell_win_main(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_shell_win_main", json!({"id": id})).await
}

/// WINDOW-MODEL-1: the OS's own window call on a window of app `id` (taskbar, the chrome the shell draws, a native window's bar).
#[tauri::command]
pub async fn os_shell_win(window: WebviewWindow, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_shell_win", json!({"id": id, "cmd": cmd, "args": args})).await
}

// ---- LOCAL-REPO-1: local repos -----------------------------------------------------------------

#[tauri::command]
pub async fn os_local_repos(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_local_repos", json!({})).await
}

#[tauri::command]
pub async fn os_local_repo_add(window: WebviewWindow, host: State<'_, Host>, name: String) -> R<Value> {
    shell_call(&window, &host, "os_local_repo_add", json!({"name": name})).await
}

#[tauri::command]
pub async fn os_local_repo_rename(window: WebviewWindow, host: State<'_, Host>, name: String, new_name: String) -> R<Value> {
    shell_call(&window, &host, "os_local_repo_rename", json!({"name": name, "newName": new_name})).await
}

#[tauri::command]
pub async fn os_local_repo_remove(window: WebviewWindow, host: State<'_, Host>, name: String) -> R<Value> {
    shell_call(&window, &host, "os_local_repo_remove", json!({"name": name})).await
}

// ---- PCREPO-1/2: share "My apps" with paired phones -------------------------------------------------------------
// Shell-only commands (PCREPO-3 draws them in Settings > Your phone). Answers are the serialised pcrepo types (camelCase).

#[tauri::command]
pub async fn os_pc_repo_status(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_status", json!({})).await
}

/// Turns sharing on or off; `lan` is the LAN opt-in (ignored while `enabled` is false). DEV-INSTALL-1: `localRepos`, when given,
/// sets "Share my local repos with my phone" (the PC's other local repos are served too; off by default).
#[tauri::command]
pub async fn os_pc_repo_set(window: WebviewWindow, host: State<'_, Host>, enabled: bool, lan: Option<bool>, local_repos: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_set", json!({"enabled": enabled, "lan": lan, "localRepos": local_repos})).await
}

/// A new one-time code and the short `battalion://pair?v=2` QR payload (PCREPO-8).
#[tauri::command]
pub async fn os_pc_repo_pair(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_pair", json!({})).await
}

/// The pairing dialog closed: the live code is dropped.
#[tauri::command]
pub async fn os_pc_repo_pair_cancel(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_pair_cancel", json!({})).await
}

#[tauri::command]
pub async fn os_pc_repo_devices(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_devices", json!({})).await
}

#[tauri::command]
pub async fn os_pc_repo_revoke(window: WebviewWindow, host: State<'_, Host>, device_id: String) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_revoke", json!({"deviceId": device_id})).await
}

/// "Reset phone sharing": every device is removed and the TLS certificate is re-made (phones must pair again).
#[tauri::command]
pub async fn os_pc_repo_reset(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_reset", json!({})).await
}

/// PUSH-1: "Send notifications to my phone" on or off (sharing itself is not changed). Answers the status.
#[tauri::command]
pub async fn os_pc_repo_notices(window: WebviewWindow, host: State<'_, Host>, enabled: bool) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_notices", json!({"enabled": enabled})).await
}

/// PUSH-1: "Send a test to your phone": queues a test notice for every paired phone; `{phones}` is how many will get it.
/// Refused in a plain sentence when sharing or the notices switch is off, or no phone is paired.
#[tauri::command]
pub async fn os_pc_repo_test_notice(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_test_notice", json!({})).await
}

// ---- REMOTE-APPROVE-1: approve installs from the paired phone ----------------------------------------------------------------

/// REMOTE-APPROVE-1: "Approve installs from this phone" for paired device `deviceId` (off by default), or with `kind`
/// "requests" OS-APPROVE-REMOTE-1's "Approve app requests from this phone" (on by default). Off also rejects the answers of
/// that kind it sent that were not acted on yet. Answers the device list.
#[tauri::command]
pub async fn os_pc_repo_device_approve(window: WebviewWindow, host: State<'_, Host>, device_id: String, enabled: bool, kind: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_device_approve", json!({"deviceId": device_id, "enabled": enabled, "kind": kind})).await
}

/// REMOTE-APPROVE-1: the requests waiting for a phone's answer and the newest audit lines (who approved what, and when).
#[tauri::command]
pub async fn os_pc_repo_approvals(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_repo_approvals", json!({})).await
}

/// REMOTE-APPROVE-1 (phone): the install requests every paired PC holds for this phone (`{enabled: [pcId], requests: [..]}`).
#[tauri::command]
pub async fn os_pc_approvals(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_approvals", json!({})).await
}

/// REMOTE-APPROVE-1 (phone): the person's Approve / Decline on request `rid` of PC `pc`. The request is read again from the
/// PC (the phone signs exactly what the PC holds), then the decision is signed with this phone's own device key and sent.
#[tauri::command]
pub async fn os_pc_approval_answer(window: WebviewWindow, host: State<'_, Host>, pc: String, rid: String, approve: bool) -> R<Value> {
    shell_call(&window, &host, "os_pc_approval_answer", json!({"pc": pc, "rid": rid, "approve": approve})).await
}

// ---- ARMORY-LOCAL-2: install from a folder, linked local repos ---------------------------------------------------

/// "Install from folder…": `path` (else the host's picker: a folder, or a package file with `file`). The answer is
/// `{ok, id, version, from, signing}`, `{cancelled}`, or `{confirm: "unsigned"|"replacesCatalog", message, path}`:
/// call again with that `path` and `allowUnsigned` / `replaceCatalog` once the person agreed. UNIFY-4: a shell table body.
#[tauri::command]
pub async fn os_install_from_folder(window: WebviewWindow, host: State<'_, Host>, path: Option<String>, file: Option<bool>, allow_unsigned: Option<bool>, replace_catalog: Option<bool>, accept: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_install_from_folder", json!({"path": path, "file": file, "allowUnsigned": allow_unsigned, "replaceCatalog": replace_catalog, "accept": accept})).await
}

/// Add a folder kept elsewhere (a local checkout with catalog.json) as a local repo: `path`, else the host's folder picker.
#[tauri::command]
pub async fn os_local_repo_link(window: WebviewWindow, host: State<'_, Host>, name: String, path: Option<String>, in_files: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_local_repo_link", json!({"name": name, "path": path, "inFiles": in_files})).await
}

// ---- PCREPO-4: "Your PC", the phone's paired PC as an Armory source ---------------------------------------------------------------

/// The paired PCs, as last seen (no network), and the pcRepo settings the shell needs.
#[tauri::command]
pub async fn os_pc_sources(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_sources", json!({})).await
}

/// DEV-INSTALL-1: "Developer installs" on this device (os.json `armory.developerInstalls`, off by default): with `on` given it is
/// set, then read back. On: the test apps a paired PC shares from its local repos are listed (each install confirms its
/// publisher key fingerprint first). Off: they are not listed and get no updates; installed ones stay. `{on}`.
#[tauri::command]
pub async fn os_developer_installs(window: WebviewWindow, host: State<'_, Host>, on: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_developer_installs", json!({"on": on})).await
}

/// PCREPO-5: check a `battalion://pair` text (v=2 short, v=1 long) (a deep link or a scanned QR: untrusted) with the same checks as `os_pc_pair`,
/// without contacting the PC or pairing: `{name, endpoints}` for the confirm ("Pair with <name>?"). Nothing pairs here.
#[tauri::command]
pub async fn os_pc_pair_check(window: WebviewWindow, host: State<'_, Host>, payload: String) -> R<Value> {
    shell_call(&window, &host, "os_pc_pair_check", json!({"payload": payload})).await
}

/// Pair with a PC from its `battalion://pair` text (the QR, pasted). Pinned TLS, then the one-time code (v=2: then /v1/hello for name and key).
#[tauri::command]
pub async fn os_pc_pair(window: WebviewWindow, host: State<'_, Host>, payload: String, device_name: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_pc_pair", json!({"payload": payload, "deviceName": device_name})).await
}

/// Unpair: the source and its secret go; apps installed from it stay.
#[tauri::command]
pub async fn os_pc_unpair(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_pc_unpair", json!({"id": id})).await
}

/// KEYS-UI-1: the signing keys, as facts (docs/signing-keys.md). Never a key or a password.
#[tauri::command]
pub async fn os_signing_keys(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_signing_keys", json!({})).await
}

/// KEYS-UI-1: a new signing key, made in the keystore.
#[tauri::command]
pub async fn os_signing_key_make(window: WebviewWindow, host: State<'_, Host>, kind: String, name: String) -> R<Value> {
    shell_call(&window, &host, "os_signing_key_make", json!({"kind": kind, "name": name})).await
}

/// KEYS-UI-1: a signing key from a file (the host's own dialog) and its password.
#[tauri::command]
pub async fn os_signing_key_add(window: WebviewWindow, host: State<'_, Host>, kind: String, name: String, password: String) -> R<Value> {
    shell_call(&window, &host, "os_signing_key_add", json!({"kind": kind, "name": name, "password": password})).await
}

/// KEYS-UI-1: a sealed backup of a signing key in a folder the person picks.
#[tauri::command]
pub async fn os_signing_key_backup(window: WebviewWindow, host: State<'_, Host>, id: String, passphrase: String, backup_passphrase: String) -> R<Value> {
    shell_call(&window, &host, "os_signing_key_backup", json!({"id": id, "passphrase": passphrase, "backupPassphrase": backup_passphrase})).await
}

/// KEYS-UI-1: forget a signing key.
#[tauri::command]
pub async fn os_signing_key_remove(window: WebviewWindow, host: State<'_, Host>, id: String, passphrase: String) -> R<Value> {
    shell_call(&window, &host, "os_signing_key_remove", json!({"id": id, "passphrase": passphrase})).await
}

/// KEYS-UI-1: the signatures release jobs wait for.
#[tauri::command]
pub async fn os_signing_requests(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_signing_requests", json!({})).await
}

/// KEYS-UI-1: the person's answer to one; Allow needs the keystore passphrase.
#[tauri::command]
pub async fn os_signing_answer(window: WebviewWindow, host: State<'_, Host>, rid: String, allow: bool, key: Option<String>, sha256: Option<String>, passphrase: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_signing_answer", json!({"rid": rid, "allow": allow, "key": key, "sha256": sha256, "passphrase": passphrase})).await
}

/// PAIR-1: show a pairing code (and link) another BattalionOS computer enters (right `os.peers.manage`).
#[tauri::command]
pub async fn os_peer_pair_start(window: WebviewWindow, host: State<'_, Host>, url: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_peer_pair_start", json!({"url": url})).await
}

/// PAIR-1: drop the live pairing code.
#[tauri::command]
pub async fn os_peer_pair_cancel(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_peer_pair_cancel", json!({})).await
}

/// PAIR-1: pair with the computer of a `battalion://peer` link (or its address and code); the secret goes to the keystore.
#[tauri::command]
pub async fn os_peer_add(window: WebviewWindow, host: State<'_, Host>, link: Option<String>, url: Option<String>, code: Option<String>, allow_write: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_peer_add", json!({"link": link, "url": url, "code": code, "allowWrite": allow_write})).await
}

/// PAIR-1: the computers the signed-in person paired, the live code's expiry and the capabilities a pairing can share.
#[tauri::command]
pub async fn os_peer_list(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_peer_list", json!({})).await
}

/// PAIR-1: rename a paired computer and/or change what it may do here (`grants`, per capability).
#[tauri::command]
pub async fn os_peer_set(window: WebviewWindow, host: State<'_, Host>, id: String, name: Option<String>, grants: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_peer_set", json!({"id": id, "name": name, "grants": grants})).await
}

/// PAIR-1: unpair: the record goes at once; a dialer also forgets its secret.
#[tauri::command]
pub async fn os_peer_remove(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_peer_remove", json!({"id": id})).await
}

/// SWITCH-1: open a paired computer's own desktop: the address to open (`<its url>/?ticket=<one-time sign-in ticket>`).
#[tauri::command]
pub async fn os_peer_open(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_peer_open", json!({"id": id})).await
}

/// SERVER-SETUP-1: one step of getting a paired computer ready for a job (`check`, `install`, `grant`, `call`), asked of it over
/// the link. Each step takes its own fields (`apps`, `ports`; `app`; `capability`, `write`; `cmd`, `args`).
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn os_peer_setup(window: WebviewWindow, host: State<'_, Host>, id: String, step: String, apps: Option<Value>, ports: Option<Value>, app: Option<String>, capability: Option<String>, write: Option<bool>, cmd: Option<String>, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_peer_setup", json!({"id": id, "step": step, "apps": apps, "ports": ports, "app": app, "capability": capability, "write": write, "cmd": cmd, "args": args})).await
}

/// PEER-UPDATE-1: update BattalionOS or an app on a paired computer: `state` (`apps`, `check`) or `start` (`app`; none = BattalionOS).
#[tauri::command]
pub async fn os_peer_update(window: WebviewWindow, host: State<'_, Host>, id: String, step: String, apps: Option<Value>, check: Option<bool>, app: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_peer_update", json!({"id": id, "step": step, "apps": apps, "check": check, "app": app})).await
}

/// SERVER-KIT-1: "Add a server" over SSH: `state` (`check`), `key` (`address`, `port`), `start` (and `user`, `fingerprint`, `domain`,
/// `signIn`, `password`), `cancel`, `pair`, `forget`, `save` (`domain`).
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn os_server_setup(window: WebviewWindow, host: State<'_, Host>, step: String, check: Option<bool>, address: Option<String>, port: Option<u64>, user: Option<String>, fingerprint: Option<String>, domain: Option<String>, sign_in: Option<String>, password: Option<String>) -> R<Value> {
    shell_call(&window, &host, "os_server_setup", json!({"step": step, "check": check, "address": address, "port": port, "user": user, "fingerprint": fingerprint, "domain": domain, "signIn": sign_in, "password": password})).await
}

/// `pcRepo.autoUpdate` on: update each app from a paired PC that has a newer version there. Off (the default): nothing; the
/// phone asks through the usual Update button.
#[tauri::command]
pub async fn os_pc_auto_update(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_auto_update", json!({})).await
}

// ---- BOS-ARMORY-APP-1: the Armory app's calls, and Repair ----------------------------------------------------------------

/// An Armory page call (`os_armory_*`, `armory_calls.rs`) of app `id` (the app of the calling frame: the shell names it, a native
/// window speaks for its own app only). The app must hold `armory.manage` and be installed signed by the OS key; then the body of
/// the shell command of the same job runs. The page picks folders and files itself (`os_pick_folder` / `os_pick_file`), so
/// `os_armory_install_from_folder` and `os_armory_local_repo_link` take a `path`.
#[tauri::command]
pub async fn os_frame_armory(window: WebviewWindow, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_armory", json!({"id": id, "cmd": cmd, "args": args})).await
}

/// WEB-1B: an Armory page's OS-update call (`os_armory_os_*`, `ShellHooks::os_update_call`): the OS's own updater, the host's
/// (AND-UPD-1: a host with its own, Android; else the desktop's MSI updater).
/// UNIFY-7: also the shell's own `os_update_*` (the table rows in `battalion_host::shell::cmds`): one entry for every OS update
/// call of this host.
pub(crate) async fn armory_os_call(app: &AppHandle, host: &Host, cmd: &str, args: &Value) -> R<Value> {
    use battalion_host::osupdate::Op;
    let op = Op::parse(cmd, args)?;
    if let Some(u) = crate::os_updater::get() {
        return match op {
            Op::State => u.state(app, host).await,
            Op::Check => u.check(app, host).await,
            Op::SetChannel(channel) => u.set_channel(app, host, channel).await,
            Op::Install => u.install(app, host).await,
            Op::Abort => u.abort(app, host).await,
        };
    }
    match op {
        Op::State => Ok(os_update_json(app, host).await),
        Op::Check => {
            check_os_update(app, host).await;
            Ok(os_update_json(app, host).await)
        }
        Op::SetChannel(channel) => set_os_channel(app, host, channel).await,
        Op::Install => install_os_update(app, host).await,
        Op::Abort => {
            if abort_os_update(host, ".msi").await? {
                let state = os_update_json(app, host).await;
                let _ = app.emit(crate::events::OS_UPDATE, state);
            }
            Ok(os_update_json(app, host).await)
        }
    }
}

/// "Repair Armory" (Start menu, and the shell's notice when no Armory is installed): every app BattalionOS carries in its
/// install folder (`bundled/`) is put back from that copy, whole or not; its data stays. The OS update and this repair never
/// need the Armory app, so a broken Armory cannot block either.
#[tauri::command]
pub async fn os_armory_repair(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_armory_repair", json!({})).await
}

/// At start (first instance): each bundled app that is missing, broken or older than its bundled copy is installed from it, so
/// the Armory is on the desktop from the first moment. A failure is logged and shown by the shell's "Repair Armory".
pub async fn ensure_bundled(_app: &AppHandle, host: &Host) {
    let shell = host.shell.clone();
    let uid = shell.signed_in_uid();
    let _ = blocking(move || shell.ensure_bundled(&uid)).await;
}

// ---- PERSONAL-APPS-1: an agent's app waits for the person's Install / Decline; dev builds also run headless dev ops ----------

/// One read of the inbox (`<home>/inbox/`): a personal app brings the OS window forward and shows its prompt (`os://personal-request`);
/// a dev op that finished refreshes the lists; `open` (dev builds) opens the app like `--open`. Run on a timer from setup.
pub async fn process_inbox(app: &AppHandle, host: &Host) {
    use crate::inbox_guard::{run_stage, Health, Report};
    use std::time::Duration;
    static HEALTH: std::sync::OnceLock<Health> = std::sync::OnceLock::new();
    let health = HEALTH.get_or_init(|| Health::new(3, battalion_host::oslog::line));
    // OS-INBOX-1: every stage has its own limit and panic catch; the read of the requests runs even when the phones' answers hang.
    let mut clean = true;
    let o = run_stage(Duration::from_secs(20), remote_answers(app, host)).await;
    clean &= health.stage_result("remote_answers", &o);
    let o = run_stage(Duration::from_secs(10), collection_events(app, host)).await;
    clean &= health.stage_result("collection_events", &o);
    let o = run_stage(Duration::from_secs(60), read_requests(app, host)).await;
    clean &= health.stage_result("read_requests", &o);
    match health.pass_done(clean) {
        Some(Report::Trouble(m)) => {
            let uid = host.shell.signed_in_uid();
            host.shell.emit_user(&uid, crate::events::INBOX_TROUBLE, json!({"message": m, "trouble": true}));
        }
        Some(Report::Recovered) => {
            let uid = host.shell.signed_in_uid();
            host.shell.emit_user(&uid, crate::events::INBOX_TROUBLE, json!({"message": "", "trouble": false}));
        }
        None => {}
    }
}

/// The read of `<home>/inbox/` and the answer to each request (stage 3 of a pass).
async fn read_requests(_app: &AppHandle, host: &Host) {
    use battalion_host::armory::InboxEvent;
    let a = host.armory.clone();
    let Ok(events) = blocking(move || a.process_inbox()).await else { return };
    // NEXT-BASE-1: an agent's request is for the person at the screen. Another person's desktop, alive out of view (LOCK-PERSON-1), does
    // not hear it.
    let uid = host.shell.signed_in_uid();
    for ev in events {
        // OS-APPROVE-REMOTE-1: every event that asks the person (whatever its kind) also goes to the paired phones.
        approval_offered(host, ev.approval_request(now_ms())).await;
        match ev {
            InboxEvent::Offer(o) => {
                host.shell.bring_to_front_for(&uid);
                host.shell.emit_user(&uid, crate::events::PERSONAL_REQUEST, json!({"rid": o.rid, "id": o.id}));
            }
            InboxEvent::Answered(r) => {
                if let Some(id) = &r.id {
                    if r.state == "done" {
                        let (a, want) = (host.armory.clone(), id.clone());
                        let gone = r.version.is_none() && blocking(move || a.installed().is_ok_and(|l| !l.iter().any(|x| x.id == want))).await.unwrap_or(false);
                        if gone {
                            // REF-RM-2: a dev uninstall cleans up as the Armory's Remove does.
                            on_removed(host, id).await;
                        } else {
                            // REF-AFTER-2: a dev-op update (or rollback) reopens the app's open window, as the Armory's does.
                            after_change(host, battalion_host::shell::change_of(id, r.from.as_deref(), r.version.as_deref())).await;
                        }
                    }
                }
            }
            InboxEvent::SignOffer(o) => host.shell.sign_offered(&host.shell.core.principal(), &o.rid),
            // ENGINE-ACTIONS-1: the host's one action path (also what a server with no window runs).
            InboxEvent::ActionAsked(req) => {
                let shell = host.shell.clone();
                let _ = blocking(move || shell.action_asked(req)).await;
            }
            ev @ (InboxEvent::ActionOffer(_) | InboxEvent::ActionRun(_)) => host.shell.action_event(ev),
            InboxEvent::Open { rid, id } => {
                *host.open_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(id.clone());
                host.shell.emit_user(&uid, crate::events::OPEN_REQUEST, ());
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
    let shell = host.shell.clone();
    let _ = blocking(move || shell.approval_offered(req)).await;
}

/// The PC's own button answered a request: `ShellApi::approval_answered_here` (WEB-1B: the answer commands are shell bodies).

/// The phone answers the host has no prompt for: an `os.update` ("Update PC now") is accepted when it names the build the PC
/// offers and the guards pass (`verdict`); a decline is just recorded. Any other kind is a grant prompt.
fn answer_remote(shell: &battalion_host::shell::ShellApi, a: &battalion_host::armory::pcrepo::approvals::RemoteAnswer, offered: &str, verdict: &Result<(), String>) -> Result<battalion_host::armory::InboxResult, String> {
    if a.kind != battalion_host::armory::autoupdate::KIND_OS_UPDATE {
        return answer_grant(shell, a);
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
fn answer_grant(shell: &battalion_host::shell::ShellApi, a: &battalion_host::armory::pcrepo::approvals::RemoteAnswer) -> Result<battalion_host::armory::InboxResult, String> {
    if !shell.net_prompt_answer(None, &a.rid, a.approve) {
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
    let (pc, a, shell) = (host.pc_repo.clone(), host.armory.clone(), host.shell.clone());
    // AUTO-UPDATE-1: what an `os.update` answer may do is decided here (it needs the host), before the answers are taken.
    let offered = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available.as_ref().map(|u| u.version.clone()).unwrap_or_default();
    let verdict = crate::auto_update::phone_request_ok(app, host, &offered);
    let Ok(done) = blocking(move || pc.apply_remote_answers_with(&a, |ans| answer_remote(&shell, ans, &offered, &verdict))).await else { return };
    let uid = host.shell.signed_in_uid();
    for x in done {
        let ans = &x.answer;
        let (mut state, message) = match &x.result {
            Ok(r) => (r.state.clone(), r.message.clone()),
            Err(e) => ("failed".to_string(), e.clone()),
        };
        if x.handed.is_some() {
            state = "approved".into(); // handed to the app: approved, the app now runs it
        }
        host.shell.emit_user(&uid, crate::events::PERSONAL_ANSWERED, json!({"rid": ans.rid, "id": ans.app_id, "state": state, "by": ans.device_name, "message": message}));
        match (gate_of(&ans.kind), ans.kind.as_str()) {
            (Gate::Installs, _) => {
                if let Ok(r) = &x.result {
                    if let (Some(id), "approved") = (&r.id, r.state.as_str()) {
                        after_change(host, battalion_host::shell::change_of(id, r.from.as_deref(), r.version.as_deref())).await;
                    }
                }
            }
            (_, KIND_ACTION) => {
                host.shell.emit_user(&uid, crate::events::ACTION_REQUEST, json!({"rid": ans.rid, "id": ans.app_id}));
                if let Some(o) = &x.handed {
                    host.shell.deliver_action(&uid, &o.id);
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
            // The prompt is closed by `net_prompt_answer`, for the person whose app asked.
            (_, KIND_GRANT) => {}
            _ => {}
        }
    }
}

/// COLL-SYNC-4: a paired phone asked to sync a collection (the window comes forward with the prompt), or a request was answered
/// (on a phone with a signed decision, or here): the shell reads the list again.
async fn collection_events(_app: &AppHandle, host: &Host) {
    let shell = host.shell.clone();
    let uid = shell.signed_in_uid();
    let _ = blocking(move || shell.collection_events(&uid)).await;
}

/// COLL-SYNC-4: the phones' requests to sync a collection, waiting for the person's Allow / Decline: `[{rid, deviceId, deviceName,
/// slug, title, appId, records, at, prompt}]`, `prompt` = "<device> wants to sync your <title> (N records)". Main only.
#[tauri::command]
pub async fn os_pc_collection_requests(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_pc_collection_requests", json!({})).await
}

/// COLL-SYNC-4: the person's Allow / Decline on a phone's request to sync collection `slug`. Only the shell window may call this;
/// no phone, app or agent can (a phone answers only with a decision signed by its own key, `POST /v1/approvals/answer`).
#[tauri::command]
pub async fn os_pc_collection_answer(window: WebviewWindow, host: State<'_, Host>, device_id: String, slug: String, allow: bool) -> R<Value> {
    shell_call(&window, &host, "os_pc_collection_answer", json!({"deviceId": device_id, "slug": slug, "allow": allow})).await
}

// ---- CAL-AGENT-1: app actions agents call. A write waits for the person's Allow / Decline; the app's own page runs it ---------

/// The write actions waiting for the person: the app, the agent, the action's title and the exact arguments. Main only.
#[tauri::command]
pub async fn os_action_requests(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_action_requests", json!({})).await
}

/// The person's click on an action prompt: `approve` hands the call to the app, else the app is never asked. Only the shell
/// window may call this; no request, agent or app can.
#[tauri::command]
pub async fn os_action_answer(window: WebviewWindow, host: State<'_, Host>, rid: String, approve: bool, plan_gave_up: Option<String>, always: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_action_answer", json!({"rid": rid, "approve": approve, "planGaveUp": plan_gave_up, "always": always})).await
}

/// ALWAYS-ALLOW-1: the standing "Always allow" rules (Settings lists them).
#[tauri::command]
pub async fn os_action_rules(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_action_rules", json!({})).await
}

/// ALWAYS-ALLOW-1: remove one rule; the next request asks the person again.
#[tauri::command]
pub async fn os_action_rule_remove(window: WebviewWindow, host: State<'_, Host>, agent: String, id: String, action: String) -> R<Value> {
    shell_call(&window, &host, "os_action_rule_remove", json!({"agent": agent, "id": id, "action": action})).await
}

/// The action calls handed to app `id` with no answer yet, oldest first (`os_app_action_take`): `[{rid, action, args}]`. A call
/// is given again until it is answered (a page that reloads takes it again). Main, or a native window of app `id`.
#[tauri::command]
pub async fn os_frame_action_take(window: WebviewWindow, host: State<'_, Host>, id: String) -> R<Value> {
    shell_call(&window, &host, "os_frame_action_take", json!({"id": id})).await
}

/// App `id`'s page answers action call `rid` (`os_app_action_done {rid, ok, result?, error?}`); the agent reads it. Only the
/// app the request named may answer, and only a call handed to it. Main, or a native window of app `id`. CM-UI2: the answer to a
/// preview call is the plan; the request stays waiting and the shell's prompt reads it again (`os://action-request`).
#[tauri::command]
pub async fn os_frame_action_done(window: WebviewWindow, host: State<'_, Host>, id: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_action_done", json!({"id": id, "args": args})).await
}

/// The personal apps waiting for the person: what each prompt shows (name, version, the agent, the permissions, new or update).
#[tauri::command]
pub async fn os_personal_requests(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_personal_requests", json!({})).await
}

/// The person's click on a personal app prompt: `approve` installs (or updates) it, else nothing is installed. Only the shell window
/// may call this; no request, agent or app can.
#[tauri::command]
pub async fn os_personal_answer(window: WebviewWindow, host: State<'_, Host>, rid: String, approve: bool) -> R<Value> {
    shell_call(&window, &host, "os_personal_answer", json!({"rid": rid, "approve": approve})).await
}

// ---------------------------------------------------------------------------------------------- SVC-APP-2: the OS keystore

/// The running app, for the calls that arrive with no window (an app's process part asking the person to unlock the keystore).
static APP_HANDLE: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

/// The window an event target names.
#[cfg(not(bos_mobile))]
fn target_label(t: &tauri::EventTarget) -> Option<&str> {
    use tauri::EventTarget::{AnyLabel, Webview, WebviewWindow, Window};
    match t {
        AnyLabel { label } | Window { label } | Webview { label } | WebviewWindow { label } => Some(label),
        _ => None,
    }
}

/// Remember the app handle (setup, once).
pub fn set_app_handle(app: AppHandle) {
    // WEB-1B: the shell's events (`os://...`, `ShellApi::emit`) reach the webviews through this one listener, as the Tauri emits
    // of the bodies did: same name, same payload, to every webview or to the one window named.
    if let Some(host) = app.try_state::<Host>() {
        let a = app.clone();
        host.shell.events().listen(std::sync::Arc::new(move |e: &battalion_host::caps::Event| {
            // UNIFY-WEB-2: a browser's own window events (browser access: its floats, an app it opened) are never this screen's.
            if !e.for_transport(battalion_host::Transport::Local) {
                return;
            }
            // WEB-FIX-3, LOCK-PERSON-1: a person's event goes to that person's windows only, in view or not (the page listens by its own
            // label, ui `os.ts`).
            if let Some((_window, name, payload)) = crate::shell_events::tauri_target(e) {
                #[cfg(not(bos_mobile))]
                let _ = a.emit_filter(name, payload, |t| target_label(t).is_some_and(|l| crate::shell_events::hears(e, l)));
                // A phone's one window is the signed-in person's.
                #[cfg(bos_mobile)]
                if e.for_user(Some(signed_in_uid().as_str())) {
                    let _ = match _window {
                        Some(w) => a.emit_to(w, name, payload),
                        None => a.emit(name, payload),
                    };
                }
            }
        }));
    }
    let _ = APP_HANDLE.set(app);
}

/// WEB-1B: the running app, for the desktop's `ShellHooks` (set once at setup).
pub(crate) fn app_handle() -> Option<&'static AppHandle> {
    APP_HANDLE.get()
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

/// The label of the desktop window of the person at the screen (LOCK-PERSON-1: each person has their own). A phone has one window.
pub fn main_label() -> String {
    if cfg!(bos_mobile) {
        return crate::access::MAIN.into();
    }
    crate::access::person_label(crate::access::MAIN, signed_in_uid().as_str())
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
pub fn keystore_request(uid: &str, id: &str, reason: Option<String>) {
    let Some(app) = APP_HANDLE.get() else { return };
    let host = app.state::<Host>();
    let name = crate::host::permissions_and_name(&host.paths, id).map(|(_, n)| n).unwrap_or_else(|_| id.to_string());
    host.shell.bring_to_front_for(uid);
    host.shell.emit_user(uid, crate::events::KEYSTORE_REQUEST, KeystoreRequest { id: id.to_string(), name, reason });
}

/// Tell every window the vault's state changed (`os://keystore`, the status), and every app's process part (the `keystore`
/// event). The shell's lock indicator and unlock sheet follow it; the idle lock is seen by [`watch_keystore`].
pub fn keystore_changed(_app: &AppHandle, host: &Host) {
    host.shell.keystore_changed(&host.shell.core.principal().uid);
}

/// Lock the vault now (the tray's "Lock now", the OS session locking) and say so.
pub fn lock_keystore(_app: &AppHandle, host: &Host) {
    host.shell.lock_keystore(&host.shell.core.principal().uid);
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
pub async fn os_keystore_status(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_keystore_status", json!({})).await
}

/// First use: make the (empty) vault, sealed by `passphrase` (Argon2id, ~0.5 s), and leave it unlocked. Refused when one exists
/// (`already-exists`). Main only: the OS's own sheet.
#[tauri::command]
pub async fn os_keystore_create(window: WebviewWindow, host: State<'_, Host>, passphrase: String) -> R<Value> {
    shell_call(&window, &host, "os_keystore_create", json!({"passphrase": passphrase})).await
}

/// Unlock with the passphrase. Errors start with their code (`wrong-passphrase`, `no-vault`). Main only. KEEP-OPEN-1: `stay_open`
/// (the sheet's "stay open until I lock it or close" box, `stayOpen` from the UI) must reach the host: a parameter left out here is
/// dropped by Tauri and the box does nothing (`tests/shell_calls_guard.rs` checks every argument the UI sends).
#[tauri::command]
pub async fn os_keystore_unlock(window: WebviewWindow, host: State<'_, Host>, passphrase: String, stay_open: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_keystore_unlock", json!({"passphrase": passphrase, "stayOpen": stay_open.unwrap_or(false)})).await
}

/// "Lock now": the keys are wiped from memory. Main only.
#[tauri::command]
pub async fn os_keystore_lock(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_keystore_lock", json!({})).await
}

/// The Settings control: `lockAfterMs` (the idle lock, 1 minute to 1 day) and `lockOnOsLock`, each optional. Written to os.json
/// `keystore` and applied at once. Returns the status. Main only.
#[tauri::command]
pub async fn os_keystore_settings(window: WebviewWindow, host: State<'_, Host>, lock_after_ms: Option<u64>, lock_on_os_lock: Option<bool>) -> R<Value> {
    shell_call(&window, &host, "os_keystore_settings", json!({"lockAfterMs": lock_after_ms, "lockOnOsLock": lock_on_os_lock})).await
}

// ---------------------------------------------------------------------------------------------- OS-GAP-NET-1: page capabilities

/// OS-GAP-NET-1: an OS capability call of an app's page (`os_cap_call` `{cmd, args}`): `keystore.*`, `net.*`, `schedule.*`, the
/// same capabilities and checks as an app's process part (battalion-host `caps::Dispatch::page_call`). The app is the frame's (the
/// shell names it from the frame, a native window is its own app), its permissions are its installed manifest's. A refusal ends
/// with its code (`... [permission]`). A `net.request_origin` waits for the person's answer on the OS's own prompt. Main, or a
/// native window of app `id`.
#[tauri::command]
pub async fn os_frame_cap(window: WebviewWindow, host: State<'_, Host>, id: String, cmd: String, args: Option<Value>) -> R<Value> {
    shell_call(&window, &host, "os_frame_cap", json!({"id": id, "cmd": cmd, "args": args})).await
}

/// What the shell's origin sheet shows (`os://net-origin-request`; WEB-1B: in `battalion_host::shell`).
pub use battalion_host::shell::NetOriginRequest;

/// OS-GAP-NET-1 `net.request_origin`: the OS's own prompt ("<app> wants to connect to <origin>"). The main window comes to the
/// front and shows the sheet; this waits (on the calling thread, never the UI's) for the person's answer, up to `wait`. No window,
/// no answer, or a closed sheet is a refusal.
pub fn net_origin_prompt(ask: &battalion_host::net::OriginAsk, wait: std::time::Duration) -> bool {
    let Some(app) = APP_HANDLE.get() else { return false };
    app.state::<Host>().shell.net_origin_prompt(ask, wait)
}

/// The person answered the origin sheet `rid` (Allow / Don't allow). The sheet only lets Allow through for a local or plain-http
/// origin once its warning is ticked. Main only.
#[tauri::command]
pub async fn os_net_origin_answer(window: WebviewWindow, host: State<'_, Host>, rid: String, allow: bool) -> R<Value> {
    shell_call(&window, &host, "os_net_origin_answer", json!({"rid": rid, "allow": allow})).await
}

/// OS-ASK-QUEUE-5: the open requests in the OS queue for the person at this window, oldest first. Main only.
#[tauri::command]
pub async fn os_ask_list(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_ask_list", json!({})).await
}

/// OS-ASK-QUEUE-5: the person's answer to request `id` (`answer`: `{decline?, values, keep}`). A hidden value is handed over or
/// saved by the OS and is not in the reply. Main only.
#[tauri::command]
pub async fn os_ask_reply(window: WebviewWindow, host: State<'_, Host>, id: String, answer: Value) -> R<Value> {
    shell_call(&window, &host, "os_ask_reply", json!({"id": id, "answer": answer})).await
}

/// Settings: every app's allowed origins, `[{id, name, origins: [{origin, local, insecure, grantedAt}]}]`. Main only.
#[tauri::command]
pub async fn os_net_grants(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_net_grants", json!({})).await
}

/// Settings: revoke origin `origin` of app `id`; the app's next `net.fetch` there is refused. Main only.
#[tauri::command]
pub async fn os_net_grant_revoke(window: WebviewWindow, host: State<'_, Host>, id: String, origin: String) -> R<Value> {
    shell_call(&window, &host, "os_net_grant_revoke", json!({"id": id, "origin": origin})).await
}

/// OS-BIN-1: Settings' Path page: the BattalionOS Path, folder by folder with its tools (and the app that placed each), the
/// outside-terminals switch and where the user PATH lives (`userPath`, `null` where there is none). Main only.
#[tauri::command]
pub async fn os_path_get(window: WebviewWindow, host: State<'_, Host>) -> R<Value> {
    shell_call(&window, &host, "os_path_get", json!({})).await
}

/// OS-BIN-1: Settings: the person's folders of the BattalionOS Path, in order (added, removed, moved). The OS tools folder is not
/// among them (always first). Applies to the next process the OS starts; no restart. Answers the page as `os_path_get`. Main only.
#[tauri::command]
pub async fn os_path_set_folders(window: WebviewWindow, host: State<'_, Host>, folders: Vec<String>) -> R<Value> {
    shell_call(&window, &host, "os_path_set_folders", json!({"folders": folders})).await
}

/// OS-BIN-1: Settings: "Also make these available in outside terminals". On adds the OS tools folder (one entry) to the user PATH,
/// off takes it out. Answers the page as `os_path_get`. Main only.
#[tauri::command]
pub async fn os_path_outside_terminals(window: WebviewWindow, host: State<'_, Host>, on: bool) -> R<Value> {
    shell_call(&window, &host, "os_path_outside_terminals", json!({"on": on})).await
}

/// BOS-TERM-1: open a command-line tool in a BattalionOS terminal window (Settings > Path, a `kind: cli` tool): `command` is its bare
/// name on the BattalionOS Path, run with `args` in the person's home folder. BOS-TERM-2: from the person's command shell, which stays
/// open (a CLI that needs arguments prints its usage, then the person types `starbase tui`). Main only; apps use `terminal.open`.
#[tauri::command]
pub async fn os_terminal_open(window: WebviewWindow, host: State<'_, Host>, command: String, args: Option<Vec<String>>, title: Option<String>) -> R<Value> {
    let me = present(&window, "os_terminal_open")?;
    authorize_shell(&me.label, "os_terminal_open").map_err(|e| e.to_string())?;
    #[cfg(not(bos_mobile))]
    {
        let terminals = crate::terminal_win::terminals(&host.paths);
        let (shell, args) = battalion_host::terminal::in_shell(&command, &args.unwrap_or_default())?;
        // OS-ENV-1: the session gets the data folder (BOS_APP_DATA) of the app that placed the tool, not one of the shell's.
        let spec = battalion_host::terminal::OpenSpec { command: shell, args, title: Some(title.unwrap_or(command.clone())), tool: Some(command), ..Default::default() };
        let info = blocking(move || terminals.open_as(&me.principal.uid, battalion_host::terminal::OS_OWNER, &spec).map_err(|e| e.to_string())).await??;
        if let Err(e) = crate::terminal_win::open_window(&info) {
            if let Some(t) = crate::terminal_win::started() {
                let _ = t.kill(info.id);
            }
            return Err(format!("the terminal window did not open: {e}"));
        }
        Ok(json!({ "terminal": info.id, "title": info.title }))
    }
    #[cfg(bos_mobile)]
    {
        let _ = (host, command, args, title);
        Err("a phone has no terminal".into())
    }
}

/// BOS-TERM-1: a terminal window (`term-<id>`) is ready: its session's title, what it printed so far (`backlog`, base64) and its exit
/// (`exited`, `exitCode`) when it ended; from now on the window hears `os://term`. Its own session only (the id is the label's).
#[tauri::command]
pub async fn os_term_attach(window: WebviewWindow, app: AppHandle) -> R<Value> {
    let me = present(&window, "os_term_attach")?;
    let id = crate::access::authorize_terminal(&me.label, "os_term_attach").map_err(|e| e.to_string())?;
    #[cfg(not(bos_mobile))]
    {
        use base64::Engine;
        let t = crate::terminal_win::started().ok_or("no terminal is running")?;
        let info = t.of(&me.principal.uid, id).map_err(|e| e.to_string())?;
        let (backlog, exit) = t.attach(id, crate::terminal_win::sink(app, window.label().to_string())).map_err(|e| e.to_string())?;
        Ok(json!({ "terminal": id, "title": info.title, "command": info.command, "backlog": base64::engine::general_purpose::STANDARD.encode(backlog), "exited": exit.is_some(), "exitCode": exit.flatten() }))
    }
    #[cfg(bos_mobile)]
    {
        let _ = (id, app, me);
        Err("a phone has no terminal".into())
    }
}

/// BOS-TERM-1: keys the person typed or pasted in a terminal window, to its own session.
#[tauri::command]
pub async fn os_term_write(window: WebviewWindow, data: String) -> R<()> {
    let me = present(&window, "os_term_write")?;
    let id = crate::access::authorize_terminal(&me.label, "os_term_write").map_err(|e| e.to_string())?;
    #[cfg(not(bos_mobile))]
    {
        let t = crate::terminal_win::started().ok_or("no terminal is running")?;
        t.of(&me.principal.uid, id).map_err(|e| e.to_string())?;
        // LOCK-PERSON-1: nobody types into a terminal that is out of view; what its view answers by itself goes on.
        if crate::cover::hidden(window.label()) && !battalion_host::terminal::is_auto_reply(data.as_bytes()) {
            return Err(crate::access::Denied::Locked("os_term_write".into()).to_string());
        }
        blocking(move || t.write(id, data.as_bytes()).map_err(|e| e.to_string())).await?
    }
    #[cfg(bos_mobile)]
    {
        let _ = (id, data, me);
        Err("a phone has no terminal".into())
    }
}

/// BOS-TERM-1: a terminal window's size in character cells, for its own session.
#[tauri::command]
pub async fn os_term_resize(window: WebviewWindow, cols: u16, rows: u16) -> R<()> {
    let me = present(&window, "os_term_resize")?;
    let id = crate::access::authorize_terminal(&me.label, "os_term_resize").map_err(|e| e.to_string())?;
    #[cfg(not(bos_mobile))]
    {
        let t = crate::terminal_win::started().ok_or("no terminal is running")?;
        t.of(&me.principal.uid, id).map_err(|e| e.to_string())?;
        t.resize(id, cols, rows).map_err(|e| e.to_string())
    }
    #[cfg(bos_mobile)]
    {
        let _ = (id, cols, rows, me);
        Err("a phone has no terminal".into())
    }
}

/// OS-GAP-NET-1: the OS's timer woke app `id` for its schedule `name`: its page hears `os_schedule` (`os://app-wake` `{id, name}`,
/// the shell tells that app's frames only) and its process part the `schedule` event (that app only).
pub fn app_wake(uid: &str, id: &str, name: &str) {
    let Some(app) = APP_HANDLE.get() else { return };
    let host = app.state::<Host>();
    if let Some(d) = host.cap_dispatch() {
        d.events().publish_to_user(uid, id, "schedule", json!({ "name": name }));
    }
    host.shell.emit_user(uid, crate::events::APP_WAKE, json!({ "id": id, "name": name }));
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
mod login_window_plan_tests {
    use super::*;

    #[test]
    fn the_sign_in_window_fits_a_small_screen() {
        let on = |w, h| login_window_size(Some(battalion_app_api::geometry::Surface::sized(w, h)));
        assert_eq!(on(1920.0, 1040.0), (420.0, 560.0));
        assert_eq!(on(1024.0, 660.0), (420.0, 560.0));
        assert_eq!(on(911.0, 472.0), (420.0, 432.0), "1366x768 at 150%");
        assert_eq!(login_window_size(None), (420.0, 560.0));
    }

    #[test]
    fn the_desktop_sign_in_is_a_normal_window_locked_or_not() {
        for cover in [true, false] {
            let p = login_window_plan(cover);
            assert_eq!(p, LoginWindowPlan { fullscreen: false, always_on_top: false, decorations: true, resizable: true });
        }
    }
}
