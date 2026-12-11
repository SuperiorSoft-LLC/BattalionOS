// SPDX-License-Identifier: MPL-2.0
//! WEB-1: where each Tauri command's body lives. A command is in exactly one place: the transport-neutral shell table
//! (`battalion_host::shell::ShellApi::commands`, its Tauri command a one-line adapter), [`DESKTOP_ONLY`] (it needs a native window,
//! dialog, tray, the OS updater or the desktop's page server, so a server has no use for it), or [`NOT_YET_MOVED`] (it needs no
//! window in what it does, but its body still reaches the desktop's `AppHandle` to emit `os://*` events or to close and repaint app
//! windows; it moves when the shell grows that seam). The guard `tests/shell_table_guard.rs` fails when a command is in none of
//! the three, or in two. Design: `docs/web-version.md` sections 1.2 and 8 (WEB-1).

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

/// Commands that need no window in what they do but are not in the shell table yet, each with what still ties them to the desktop.
pub const NOT_YET_MOVED: &[(&str, &str)] = &[
    ("os_list_apps", "drops a stopped app's badge and repaints its native taskbar icon (AppHandle)"),
    ("os_badge", "keeps the badge and paints the native taskbar icon (AppHandle)"),
    ("os_frame_badge", "keeps the badge and paints the native taskbar icon (AppHandle)"),
    ("os_start_app", "restores the app's native windows and announces the change (after_change, AppHandle)"),
    ("os_stop_app", "closes the app's native windows and announces the change (after_change, AppHandle)"),
    ("os_install_app", "announces the change (after_change, AppHandle), on failure too"),
    ("os_update_app", "closes the app's surfaces and announces the change (AppHandle)"),
    ("os_update_app_local", "closes the app's surfaces and announces the change (AppHandle)"),
    ("os_switch_app_source", "closes the app's surfaces and announces the change (AppHandle)"),
    ("os_app_back_to_release", "closes the app's surfaces and announces the change (AppHandle)"),
    ("os_set_app_channel", "announces the change (AppHandle)"),
    ("os_update_later", "announces the change (AppHandle)"),
    ("os_rollback_app", "closes the app's surfaces and announces the change (AppHandle)"),
    ("os_remove_app", "closes the app's native windows and page server, announces the change (AppHandle)"),
    ("os_armory_repair", "closes the repaired apps' surfaces and announces the change (AppHandle)"),
    ("os_pc_auto_update", "announces each update (AppHandle)"),
    ("os_frame_armory", "dispatches to the app install/update bodies above (AppHandle)"),
    ("os_first_run_retry", "the first run emits its progress event (AppHandle)"),
    ("os_keystore_create", "emits the shell keystore event and the capability event (keystore_changed, AppHandle)"),
    ("os_keystore_unlock", "emits the shell keystore event and the capability event (keystore_changed, AppHandle)"),
    ("os_keystore_lock", "emits the shell keystore event and the capability event (lock_keystore, AppHandle)"),
    ("os_keystore_settings", "emits the shell keystore event and the capability event (keystore_changed, AppHandle)"),
    ("os_frame_fs", "its watches poll in a thread that emits watch events (AppHandle); the watch and job tables are desktop statics"),
    ("os_frame_fs_close", "drops the desktop's fs watch and open-with tables (statics beside os_frame_fs)"),
    ("os_frame_open_with", "opens the app and hands it the file (APP_OPEN and OPEN_FILE events, AppHandle)"),
    ("os_open_with_pick", "opens the app and hands it the file (APP_OPEN and OPEN_FILE events, AppHandle)"),
    ("os_frame_open_file_take", "reads the desktop's open-with grant table (static beside os_frame_open_with)"),
    ("os_frame_notify", "emits the OS_NOTICE event to main (AppHandle) and uses the frame rules of frame_calls.rs"),
    ("os_frame_phone_call", "the frame rules of frame_calls.rs (still in this crate)"),
    ("os_net_origin_answer", "answers the desktop's origin prompt channel (a static) and audits it for the phones"),
    ("os_action_answer", "opens the app and hands it the approved action (APP_OPEN and APP_ACTION events, AppHandle)"),
    ("os_frame_action_done", "emits the ACTION_REQUEST event (AppHandle)"),
    ("os_personal_answer", "announces the installed personal app (after_change, AppHandle)"),
    ("os_pc_collection_answer", "emits the collection events (AppHandle)"),
];
