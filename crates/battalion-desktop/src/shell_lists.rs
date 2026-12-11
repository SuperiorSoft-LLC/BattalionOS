// SPDX-License-Identifier: MPL-2.0
//! WEB-1: where each Tauri command's body lives. A command is in exactly one place: the transport-neutral shell table
//! (`battalion_host::shell::ShellApi::commands`, its Tauri command a one-line adapter) or [`DESKTOP_ONLY`] (it needs a native
//! window, dialog, tray, the OS updater or the desktop's page server, so a server has no use for it). WEB-1B moved the last
//! commands that needed no window (their `os://*` emits are shell events the desktop forwards through a listener, their window
//! effects `ShellHooks`), so there is no third list. The guard `tests/shell_table_guard.rs` fails when a command is in neither
//! place, or in both. Design: `docs/web-version.md` sections 1.2 and 8 (WEB-1).

/// Commands that stay in `battalion-desktop`, each with its reason.
pub const DESKTOP_ONLY: &[(&str, &str)] = &[
    // The native window itself.
    ("os_main_inset", "measures the native OS window against its monitor's work area"),
    ("os_window_info", "describes the calling native webview (its label); a browser client asks the gateway for its platform (WEB-4)"),
    ("os_exit", "ends the desktop process (the tray's Exit); a server is stopped by its container"),
    ("os_show_desktop", "minimizes the native app windows and brings the main window to the front"),
    ("os_open_app_window", "opens the app in the native main window and brings it to the front"),
    ("os_close_app_window", "closes an app's native window"),
    ("os_notice_click", "brings the native main window to the front for a clicked notice"),
    // The native login window (a browser signs in over HTTP, WEB-3).
    ("os_open_login", "opens the native login window"),
    ("os_lock", "locks by covering the desktop with the native login window"),
    ("os_login_users", "the native login window's user list"),
    ("os_login_submit", "the native login window's sign-in; it closes that window and shows the main one"),
    ("os_login_guest", "the native login window's guest sign-in; it closes that window and shows the main one"),
    ("os_login_done", "closes the native login window"),
    ("os_frame_login_open", "opens a native webview window for an app's own sign-in page"),
    ("os_frame_login_close", "closes that native sign-in window"),
    // Native dialogs and the host's default handlers (a browser uses the in-app picker and downloads, WEB-6).
    ("os_frame_pick_file", "native file dialog (rfd)"),
    ("os_frame_pick_folder", "native folder dialog (rfd)"),
    ("os_install_from_folder", "picks the package with a native dialog (rfd) and installs from a folder of this machine"),
    ("os_local_repo_link", "picks the folder to link with a native dialog (rfd)"),
    ("os_frame_open_external", "opens the url with the host OS's default handler (open::that_detached)"),
    // The app page server (a server serves pages by host name, WEB-5).
    ("os_app_page", "serves the app's page on its loopback port (serve.rs) or by interception (Android)"),
    // The window manager's native engine (in-page windows in a browser are WEB-5).
    ("os_win_open", "drives the window manager's native window engine (native_tauri)"),
    ("os_win_close", "drives the window manager's native window engine (native_tauri)"),
    ("os_win_minimize", "drives the window manager's native window engine (native_tauri)"),
    ("os_win_restore", "drives the window manager's native window engine (native_tauri)"),
    ("os_win_maximize", "drives the window manager's native window engine (native_tauri)"),
    ("os_win_focus", "drives the window manager's native window engine (native_tauri)"),
    ("os_win_snap", "drives the window manager's native window engine (native_tauri)"),
    ("os_win_set", "drives the window manager's native window engine (native_tauri)"),
    ("os_win_list", "reads the native window surface (monitors) with the window table"),
    ("os_frame_win_open", "drives the window manager's native window engine for a frame"),
    ("os_frame_win_close", "drives the window manager's native window engine for a frame"),
    ("os_frame_win_minimize", "drives the window manager's native window engine for a frame"),
    ("os_frame_win_restore", "drives the window manager's native window engine for a frame"),
    ("os_frame_win_maximize", "drives the window manager's native window engine for a frame"),
    ("os_frame_win_focus", "drives the window manager's native window engine for a frame"),
    ("os_frame_win_snap", "drives the window manager's native window engine for a frame"),
    ("os_frame_win_set", "drives the window manager's native window engine for a frame"),
    ("os_frame_win_list", "reads the native window surface (monitors) with the window table for a frame"),
    ("os_shell_win", "the shell's window calls over the native window engine"),
    ("os_shell_win_bounds", "the shell's window bounds against the native surface"),
    ("os_shell_win_pop_out", "pops a frame out into a native window"),
    ("os_shell_win_main", "brings a native window's app back into the main window"),
    // Terminal windows (design 10.7: no shell on the server for now).
    ("os_terminal_open", "opens a native terminal window"),
    ("os_term_attach", "a native terminal window's own call"),
    ("os_term_write", "a native terminal window's own call"),
    ("os_term_resize", "a native terminal window's own call"),
    // BattalionOS's own update (MSI; a server updates by image tag, design 5).
    ("os_update_state", "the desktop OS updater (MSI)"),
    ("os_update_check", "the desktop OS updater (MSI)"),
    ("os_update_install", "the desktop OS updater: downloads and runs the MSI, then exits"),
    ("os_update_set_channel", "the desktop OS updater's channel"),
];
