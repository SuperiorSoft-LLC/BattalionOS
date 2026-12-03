// SPDX-License-Identifier: MPL-2.0
//! WINDOW-MODEL-1: the ONE place an OS window (a Tauri webview window) is built: the OS window `main`, an app's `app-<id>` window,
//! its native `win-<app>-<n>` windows and its sign-in window. Every window gets a defined icon here, so no window falls back to
//! Tauri's own default or differs from the others: the app's own icon (app.json `icon`, png or ico) when the window is an app's and
//! the app names one Tauri can read, else the OS icon (the one the tray uses). The guard
//! `every_os_window_is_built_by_the_one_builder` (tests/commands_frozen.rs) refuses a `WebviewWindowBuilder::new` anywhere else.

use std::path::Path;
use tauri::image::Image;
use tauri::{Manager, Runtime, WebviewUrl, WebviewWindowBuilder};

/// The icon of a window: the app's own icon file when it has one Tauri can read, else the OS icon.
pub fn icon<R: Runtime, M: Manager<R>>(manager: &M, app_icon: Option<&Path>) -> Option<Image<'static>> {
    if let Some(i) = app_icon.and_then(|p| Image::from_path(p).ok()) {
        return Some(i);
    }
    manager.app_handle().default_window_icon().map(|i| i.clone().to_owned())
}

/// A window builder with its icon set (`app_icon`: the app's icon file for an app's window, None for the OS's own windows). The
/// caller adds the rest (title, size, data directory) and builds it.
pub fn builder<'a, R: Runtime, M: Manager<R>>(manager: &'a M, label: &str, url: WebviewUrl, app_icon: Option<&Path>) -> Result<WebviewWindowBuilder<'a, R, M>, String> {
    let b = WebviewWindowBuilder::new(manager, label, url);
    #[cfg(desktop)]
    let b = match icon(manager, app_icon) {
        Some(i) => b.icon(i).map_err(|e| e.to_string())?,
        None => b,
    };
    #[cfg(not(desktop))]
    let _ = app_icon;
    // BOS-LOCALREPO-1: a TEST build's OS window has DevTools, so scripts/local-os-repo.ps1 can drive the test instance over
    // WebView2's loopback debugging port. A release build has no `test-update` feature, so no window ever gets them.
    #[cfg(feature = "test-update")]
    let b = if label == "main" { b.devtools(true) } else { b };
    Ok(b)
}
