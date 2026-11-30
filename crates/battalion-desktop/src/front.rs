// SPDX-License-Identifier: MPL-2.0
//! BOS-34: opening BattalionOS ends with its window in front, and a notification area icon (Open, Exit) while it runs.
//! X still only hides the window (access::close_hides_window); Exit is the same `app.exit(0)` as Start > Exit (`os_exit`).
//! BOS-BG-1: "Run OS in background" destroys the desktop window and its WebView2 (its memory is released); the host, the apps and
//! their own windows run on. Open (menu or left click) builds the desktop window again with `build_main`, the one builder of it.

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};

pub const TRAY_OPEN: &str = "bos-open";
pub const TRAY_EXIT: &str = "bos-exit";
pub const TRAY_BACKGROUND: &str = "bos-background";

/// In a new start, before the single-instance hand-off: any process may take the foreground from this one.
/// Windows gives the foreground right to the process the user just started, not to the running OS it signals.
pub fn allow_any_to_take_foreground() {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY);
    }
}

/// The main window shown, restored (not minimized) and in front. The shell keeps the app that was in front.
/// The desktop (`main`) window, built by the one OS window builder (os_window::builder). Used at start and after "Run OS in
/// background" destroyed it; a rebuilt shell reads the running apps and windows from the host as at start.
pub fn build_main<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<tauri::WebviewWindow<R>> {
    let win = crate::os_window::builder(app, crate::access::MAIN, tauri::WebviewUrl::App("index.html".into()), None)
        .map_err(anyhow_msg)?
        .title(if battalion_host::dev::ENABLED { "BattalionOS (dev)" } else { "BattalionOS" })
        .inner_size(1200.0, 800.0)
        // BOS-27: no Windows title bar; the shell draws the bar (the OS's own, or the app's when it has one).
        .decorations(false);
    // BOS-31, developer builds: the OS window's own web data, inside the dev data folder (never beside the exe or in a shared place).
    #[cfg(feature = "dev")]
    let win = win.data_directory(app.state::<crate::host::Host>().paths.root().join("webview-os"));
    win.build()
}

fn anyhow_msg(e: String) -> tauri::Error {
    std::io::Error::other(e).into()
}

/// BOS-BG-1: destroy the desktop window (its webview and memory go). Apps, their windows, the host and the tray keep running.
pub fn run_in_background<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window(crate::access::MAIN) {
        let _ = w.destroy();
    }
}

/// The desktop window exists after this: true when it was already there, false when it is being built again (off this thread,
/// since a window built on the event loop's own call can block on Windows). `then` runs once it exists.
pub fn ensure_main<R: Runtime>(app: &AppHandle<R>, then: impl FnOnce(&AppHandle<R>) + Send + 'static) {
    if app.get_webview_window(crate::access::MAIN).is_some() {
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
    ensure_main(app, show_main);
}

fn show_main<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window(crate::access::MAIN) {
        let _ = w.show();
        // A window hidden while minimized comes back minimized: restore after show.
        if w.is_minimized().unwrap_or(false) {
            let _ = w.unminimize();
        }
        let _ = w.set_focus();
    }
}

pub fn tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, TRAY_OPEN, "Open BattalionOS", true, None::<&str>)?;
    let background = MenuItem::with_id(app, TRAY_BACKGROUND, "Run OS in background", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, TRAY_EXIT, "Exit BattalionOS", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &background, &exit])?;
    let mut b = TrayIconBuilder::with_id("bos-tray")
        .tooltip(if battalion_host::dev::ENABLED { "BattalionOS (dev)" } else { "BattalionOS" })
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id().as_ref() {
            TRAY_OPEN => bring_main_to_front(app),
            TRAY_BACKGROUND => run_in_background(app),
            TRAY_EXIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|t, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                bring_main_to_front(t.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.build(app)?;
    Ok(())
}
