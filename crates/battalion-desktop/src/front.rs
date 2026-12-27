// SPDX-License-Identifier: MPL-2.0
//! BOS-34: opening BattalionOS ends with its window in front, and a notification area icon (Open, Exit) while it runs.
//! X still only hides the window (access::close_hides_window); Exit is the same `app.exit(0)` as Start > Exit (`os_exit`).
//! BOS-BG-1: "Run OS in background" destroys the desktop window and its WebView2 (its memory is released); the host, the apps and
//! their own windows run on. Open (menu or left click) builds the desktop window again with `build_main`, the one builder of it.

use tauri::menu::{IconMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};

pub const TRAY_OPEN: &str = "bos-open";
pub const TRAY_EXIT: &str = "bos-exit";
pub const TRAY_BACKGROUND: &str = "bos-background";
pub const TRAY_ID: &str = "bos-tray";
pub const TRAY_APPS: &str = "bos-apps";
/// CM-UI3: "Lock keystore now".
pub const TRAY_LOCK: &str = "bos-keystore-lock";

/// In a new start, before the single-instance hand-off: any process may take the foreground from this one.
/// Windows gives the foreground right to the process the user just started, not to the running OS it signals.
pub fn allow_any_to_take_foreground() {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY);
    }
}

/// The main window shown, restored (not minimized) and in front. The shell keeps the app that was in front.
/// PAIR-FIX-1: a page in a frame of the desktop window (a paired computer's desktop) is not the desktop.
pub const FRAME_GUARD: &str = include_str!("frame_guard.js");

pub use crate::commands::main_label;

/// The desktop (`main`) window, built by the one OS window builder (os_window::builder). Used at start and after "Run OS in
/// background" destroyed it; a rebuilt shell reads the running apps and windows from the host as at start.
pub fn build_main<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<tauri::WebviewWindow<R>> {
    let win = crate::os_window::builder(app, &main_label(), tauri::WebviewUrl::App("index.html".into()), None)
        .map_err(anyhow_msg)?
        .title(if battalion_host::dev::ENABLED { "BattalionOS (dev)" } else { "BattalionOS" })
        .inner_size(1200.0, 800.0)
        // BOS-27: no Windows title bar; the shell draws the bar (the OS's own, or the app's when it has one).
        .decorations(false)
        // PAIR-FIX-1: added after Tauri's own scripts, so it runs after them in each frame.
        .initialization_script(FRAME_GUARD);
    // BOS-31, developer builds: the OS window's own web data, inside the dev data folder (never beside the exe or in a shared place).
    #[cfg(feature = "dev")]
    let win = win.data_directory(app.state::<crate::host::Host>().paths.webview_os_dir());
    win.build()
}

fn anyhow_msg(e: String) -> tauri::Error {
    std::io::Error::other(e).into()
}

/// BOS-BG-1: destroy the desktop window (its webview and memory go). Apps, their windows, the host and the tray keep running.
pub fn run_in_background<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window(&main_label()) {
        let _ = w.destroy();
    }
}

/// The desktop window exists after this: true when it was already there, false when it is being built again (off this thread,
/// since a window built on the event loop's own call can block on Windows). `then` runs once it exists.
pub fn ensure_main<R: Runtime>(app: &AppHandle<R>, then: impl FnOnce(&AppHandle<R>) + Send + 'static) {
    if app.get_webview_window(&main_label()).is_some() {
        then(app);
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = build_main(&app) {
            eprintln!("desktop window: {e}");
        }
        then(&app);
    });
}

pub fn bring_main_to_front<R: Runtime>(app: &AppHandle<R>) {
    if front_sign_in_if_locked().is_some() {
        return;
    }
    ensure_main(app, show_main);
}

/// BOS-P0-1: as `bring_main_to_front`, then `done` once the window exists and was shown (the hand-off answer).
pub fn bring_main_to_front_then<R: Runtime>(app: &AppHandle<R>, done: impl FnOnce(&AppHandle<R>) + Send + 'static) {
    if let Some(opening) = front_sign_in_if_locked() {
        let app = app.clone();
        std::thread::spawn(move || {
            let _ = opening.join();
            done(&app);
        });
        return;
    }
    ensure_main(app, move |a| {
        show_main(a);
        done(a);
    });
}

/// BOS-P0-1: show, restore and focus the desktop window now (it exists).
pub fn show_main_now<R: Runtime>(app: &AppHandle<R>) {
    show_main(app);
}

fn show_main<R: Runtime>(app: &AppHandle<R>) {
    // FAR-LOCK-1: locked: the desktop comes after the sign-in.
    if crate::cover::want(&main_label()) {
        front_sign_in();
        return;
    }
    if let Some(w) = app.get_webview_window(&main_label()) {
        let _ = w.show();
        // BOS-P0-2: a window hidden from outside (another program's ShowWindow) still counts as visible to the window layer,
        // which applies show/hide only when its own flag changes, so show() did nothing. Hide then show re-syncs the flag and
        // really shows the window.
        if !w.is_visible().unwrap_or(true) {
            let _ = w.hide();
            let _ = w.show();
        }
        // A window hidden while minimized comes back minimized: restore after show.
        if w.is_minimized().unwrap_or(false) {
            let _ = w.unminimize();
        }
        let _ = w.set_focus();
    }
}

/// FAR-LOCK-1: while the session is locked, what would bring a window forward brings the sign-in (opened again if it is gone). Off the
/// event loop's thread (a window built there can block).
fn front_sign_in() -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let Some(app) = crate::commands::app_handle() else { return };
        if crate::cover::covered() {
            if let Err(e) = crate::commands::open_login_window(app, true) {
                battalion_host::oslog::line(format!("login: the login window could not open: {e}"));
            }
        }
    })
}

/// SIGNIN-COVER-1: while locked, the tray icon, its "Unlock" and a second start bring the sign-in, whether or not there is a desktop
/// window. None: not locked.
fn front_sign_in_if_locked() -> Option<std::thread::JoinHandle<()>> {
    crate::cover::covered().then(front_sign_in)
}

/// TRAY-APPS-1: the installed apps, for the tray's Apps submenu (an unreadable list shows as empty).
fn installed_entries(app: &AppHandle) -> Vec<crate::tray_apps::InstalledEntry> {
    let Some(host) = app.try_state::<crate::host::Host>() else { return Vec::new() };
    let list = host.armory.installed().unwrap_or_default();
    list.into_iter()
        .map(|a| {
            let icon = crate::host::app_icon_path(&host.paths, &a.id);
            crate::tray_apps::InstalledEntry { id: a.id, name: a.name, state: a.state, icon }
        })
        .collect()
}

/// The tray menu: Apps (TRAY-APPS-1), then the BOS-34 / BOS-BG-1 items unchanged. FAR-LOCK-1: locked, it names no app.
fn tray_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    if crate::cover::covered() {
        let open = MenuItem::with_id(app, TRAY_OPEN, "Unlock BattalionOS", true, None::<&str>)?;
        let exit = MenuItem::with_id(app, TRAY_EXIT, "Exit BattalionOS", true, None::<&str>)?;
        return Menu::with_items(app, &[&open, &exit]);
    }
    let mut kids: Vec<Box<dyn IsMenuItem<tauri::Wry>>> = Vec::new();
    for it in crate::tray_apps::items(&installed_entries(app)) {
        let icon = it.icon.as_deref().and_then(|p| tauri::image::Image::from_path(p).ok());
        kids.push(Box::new(IconMenuItem::with_id(app, &it.menu_id, &it.text, it.enabled, icon, None::<&str>)?));
    }
    let refs: Vec<&dyn IsMenuItem<tauri::Wry>> = kids.iter().map(|k| k.as_ref()).collect();
    let apps = Submenu::with_id_and_items(app, TRAY_APPS, "Apps", true, &refs)?;
    let sep = PredefinedMenuItem::separator(app)?;
    // CM-UI3: Lock now, only while a vault exists (enabled while it is unlocked; the menu is rebuilt on each lock change).
    let vault = app.try_state::<crate::host::Host>().map(|h| h.my_vault().status());
    let lock = MenuItem::with_id(app, TRAY_LOCK, if vault.as_ref().is_some_and(|s| s.unlocked) { "Lock keystore now" } else { "Keystore locked" }, vault.as_ref().is_some_and(|s| s.unlocked), None::<&str>)?;
    let open = MenuItem::with_id(app, TRAY_OPEN, "Open BattalionOS", true, None::<&str>)?;
    let background = MenuItem::with_id(app, TRAY_BACKGROUND, "Run OS in background", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, TRAY_EXIT, "Exit BattalionOS", true, None::<&str>)?;
    if vault.as_ref().is_some_and(|s| s.exists) {
        let sep2 = PredefinedMenuItem::separator(app)?;
        return Menu::with_items(app, &[&apps, &sep, &lock, &sep2, &open, &background, &exit]);
    }
    Menu::with_items(app, &[&apps, &sep, &open, &background, &exit])
}

/// TRAY-APPS-1: rebuild the tray menu after an install, update or remove (no tray yet, or on failure: logged, nothing else).
pub fn refresh_tray_apps(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    match tray_menu(app) {
        Ok(m) => {
            #[cfg(feature = "dev")]
            dev_hook::dump(app, &m);
            let _ = tray.set_menu(Some(m));
        }
        Err(e) => eprintln!("tray apps menu: {e}"),
    }
}

/// TRAY-APPS-1: the windows a tray click may touch: the app's own `app-<id>` window only, never the desktop. LOCK-PERSON-1: of the
/// person at the screen.
struct TrayWindows<'a>(&'a AppHandle);

fn my_app_label(id: &str) -> Result<String, String> {
    let base = crate::access::app_label(id).map_err(|e| e.to_string())?;
    Ok(crate::access::person_label(&base, crate::commands::signed_in_uid().as_str()))
}

impl crate::tray_apps::AppWindows for TrayWindows<'_> {
    fn is_open(&self, id: &str) -> bool {
        my_app_label(id).ok().and_then(|l| self.0.get_webview_window(&l)).is_some()
    }
    fn focus(&self, id: &str) -> Result<(), String> {
        let label = my_app_label(id)?;
        if crate::cover::want(&label) {
            return Ok(());
        }
        let w = self.0.get_webview_window(&label).ok_or("window gone")?;
        let _ = w.show();
        if w.is_minimized().unwrap_or(false) {
            let _ = w.unminimize();
        }
        w.set_focus().map_err(|e| e.to_string())
    }
    fn start(&self, id: &str) {
        if let Some(host) = self.0.try_state::<crate::host::Host>() {
            let sup = host.sups.for_user(&crate::commands::signed_in_uid());
            if sup.status(id).map(|s| s.state != "running").unwrap_or(false) {
                let _ = sup.start(id);
            }
        }
    }
    fn open(&self, id: &str) -> Result<(), String> {
        let host = self.0.try_state::<crate::host::Host>().ok_or("no host")?;
        crate::host::open_app_window(self.0, &host, &crate::commands::signed_in_uid(), id)
    }
}

/// TRAY-APPS-1: open app `id` in its own window, or focus it; off the event loop's thread (a window built there can block).
pub fn open_app_from_tray(app: &AppHandle, id: &str) {
    // A menu that was open when the session locked still names the apps.
    if crate::cover::covered() {
        front_sign_in();
        return;
    }
    let (app, id) = (app.clone(), id.to_string());
    std::thread::spawn(move || {
        if let Err(e) = crate::tray_apps::open_or_focus(&TrayWindows(&app), &id) {
            eprintln!("tray open {id}: {e}");
        }
    });
}

pub fn tray(app: &AppHandle) -> tauri::Result<()> {
    let menu = tray_menu(app)?;
    let mut b = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(if battalion_host::dev::ENABLED { "BattalionOS (dev)" } else { "BattalionOS" })
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| on_tray_menu(app, e.id().as_ref()))
        .on_tray_icon_event(|t, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                bring_main_to_front(t.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.build(app)?;
    #[cfg(feature = "dev")]
    dev_hook::start(app, &menu);
    Ok(())
}

/// A tray menu item chosen (by the user, or the dev hook with the same ids).
fn on_tray_menu(app: &AppHandle, id: &str) {
    match id {
        TRAY_OPEN => bring_main_to_front(app),
        TRAY_BACKGROUND => run_in_background(app),
        TRAY_EXIT => app.exit(0),
        TRAY_LOCK => {
            if let Some(h) = app.try_state::<crate::host::Host>() {
                crate::commands::lock_keystore(app, &h);
            }
        }
        other => {
            if let Some(id) = crate::tray_apps::app_of_menu_id(other) {
                open_app_from_tray(app, id);
            }
        }
    }
}

/// TRAY-APPS-1, developer builds only (proof without desktop input): `<root>/tray-test/menu.json` is the live tray menu, written
/// at start and at every rebuild; a file `<root>/tray-test/click` holding a menu id is taken (deleted) and handled as that item's click.
#[cfg(feature = "dev")]
pub(crate) mod dev_hook {
    use super::*;
    use tauri::menu::MenuItemKind;

    fn dir(app: &AppHandle) -> Option<std::path::PathBuf> {
        Some(app.try_state::<crate::host::Host>()?.paths.tray_test_dir())
    }

    fn kind_json(k: &MenuItemKind<tauri::Wry>) -> serde_json::Value {
        match k {
            MenuItemKind::MenuItem(i) => serde_json::json!({"id": i.id().0, "text": i.text().unwrap_or_default(), "enabled": i.is_enabled().unwrap_or(false)}),
            MenuItemKind::Icon(i) => serde_json::json!({"id": i.id().0, "text": i.text().unwrap_or_default(), "enabled": i.is_enabled().unwrap_or(false), "icon": true}),
            MenuItemKind::Submenu(s) => serde_json::json!({"id": s.id().0, "text": s.text().unwrap_or_default(), "items": s.items().unwrap_or_default().iter().map(kind_json).collect::<Vec<_>>()}),
            MenuItemKind::Predefined(_) => serde_json::json!({"separator": true}),
            MenuItemKind::Check(i) => serde_json::json!({"id": i.id().0}),
        }
    }

    pub fn dump(app: &AppHandle, menu: &Menu<tauri::Wry>) {
        let Some(d) = dir(app) else { return };
        let _ = std::fs::create_dir_all(&d);
        let v: Vec<_> = menu.items().unwrap_or_default().iter().map(kind_json).collect();
        let _ = std::fs::write(d.join("menu.json"), serde_json::to_string_pretty(&v).unwrap_or_default());
    }

    pub fn start(app: &AppHandle, menu: &Menu<tauri::Wry>) {
        dump(app, menu);
        let app = app.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let Some(f) = dir(&app).map(|d| d.join("click")) else { continue };
            if let Ok(id) = std::fs::read_to_string(&f) {
                let _ = std::fs::remove_file(&f);
                on_tray_menu(&app, id.trim());
            }
        });
    }
}
