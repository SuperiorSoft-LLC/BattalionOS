// SPDX-License-Identifier: MPL-2.0
//! WEB-1: where each Tauri command's body lives. A command is in exactly one place: the transport-neutral shell table
//! (`battalion_host::shell::ShellApi::commands`, its Tauri command a one-line adapter) or [`DESKTOP_ONLY`] (it needs a native
//! window, dialog, tray, the OS updater or the desktop's page server, so a server has no use for it). WEB-1B moved the last
//! commands that needed no window (their `os://*` emits are shell events the desktop forwards through a listener, their window
//! effects `ShellHooks`), so there is no third list. UNIFY-1 moved the window manager (`os_win_*`, `os_frame_win_*`, `os_shell_win*`)
//! into the table: its state and rules are the shell's, its native step a `ShellHooks` seam. UNIFY-4 moved the lock, the sign-in
//! screen's calls, the pickers, install from a folder, a linked repo, "open in the browser" and `os_window_info` the same way
//! (`ShellHooks::show_login`, `login_done`, `pick`, `open_external`; `docs/unify.md` 2.1): what is left is the native window, the
//! app page server, terminal windows and the MSI updater (UNIFY-7 moves the updater). The guard `tests/shell_table_guard.rs` fails when a command is in neither
//! place, or in both. Design: `docs/web-version.md` sections 1.2 and 8 (WEB-1).

/// Commands that stay in `battalion-desktop`, each with its reason.
pub const DESKTOP_ONLY: &[(&str, &str)] = &[
    // The native window itself.
    ("os_main_inset", "measures the native OS window against its monitor's work area"),
    ("os_exit", "ends the desktop process (the tray's Exit); a server is stopped by its container"),
    ("os_show_desktop", "minimizes the native app windows and brings the main window to the front"),
    ("os_open_app_window", "opens the app in the native main window and brings it to the front"),
    ("os_close_app_window", "closes an app's native window"),
    ("os_notice_click", "brings the native main window to the front for a clicked notice"),
    // The native login window (a browser signs in over HTTP, WEB-3).
    ("os_open_login", "opens the native login window"),
    ("os_login_done", "closes the native login window"),
    ("os_frame_login_open", "opens a native webview window for an app's own sign-in page"),
    ("os_frame_login_close", "closes that native sign-in window"),
    // The app page server (a server serves pages by host name, WEB-5).
    ("os_app_page", "serves the app's page on its loopback port (serve.rs) or by interception (Android)"),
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

/// UNIFY-2: the commands the phone app does not register (`bos_handlers!(mobile, ..)`, `handlers.rs`), each with its reason. Only a
/// feature a phone lacks (the host's `features` leave it out: `battalion_host::shell::platform::MOBILE_FEATURES`), a role a phone
/// does not play, or the desktop's own window or updater. Every other command is registered on both. `docs/unify.md` 3.1.
pub const NOT_ON_MOBILE: &[(&str, &str)] = &[
    // The desktop's own window (W).
    ("os_main_inset", "measures the native OS window against its monitor's work area; a phone's one window has none"),
    ("os_notice_click", "brings the native main window forward; the phone keeps its own notice view"),
    // Feature `localRepos`: a folder of this machine as an app source (a phone has no such folders).
    ("os_local_repos", "feature localRepos, absent on a phone"),
    ("os_local_repo_add", "feature localRepos, absent on a phone"),
    ("os_local_repo_rename", "feature localRepos, absent on a phone"),
    ("os_local_repo_remove", "feature localRepos, absent on a phone"),
    ("os_local_repo_link", "feature localRepos, absent on a phone (and a phone has no general folder pick)"),
    // "My apps" served to paired phones: a role (the PC side). The phone is the client side (os_pc_sources, os_pc_pair ...).
    ("os_pc_repo_status", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_set", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_pair", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_pair_cancel", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_devices", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_revoke", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_reset", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_notices", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_test_notice", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_device_approve", "the PC side of pairing (pcRepo role); a phone is the client side"),
    ("os_pc_repo_approvals", "the PC side of pairing (pcRepo role); a phone is the client side"),
    // The user PATH and terminals (feature `terminal`).
    ("os_path_get", "the user PATH for terminals (feature terminal, absent on a phone)"),
    ("os_path_set_folders", "the user PATH for terminals (feature terminal, absent on a phone)"),
    ("os_path_outside_terminals", "the user PATH for terminals (feature terminal, absent on a phone)"),
    ("os_terminal_open", "feature terminal, absent on a phone"),
    ("os_term_attach", "a native terminal window's own call (feature terminal)"),
    ("os_term_write", "a native terminal window's own call (feature terminal)"),
    ("os_term_resize", "a native terminal window's own call (feature terminal)"),
    // The desktop's OS updater (MSI). The phone registers its own (battalion-android selfupdate.rs) until UNIFY-7 makes one.
    ("os_update_state", "the desktop OS updater; the phone registers its own os_update_state (selfupdate.rs) until UNIFY-7"),
    ("os_update_check", "the desktop OS updater; the phone registers its own os_update_check (selfupdate.rs) until UNIFY-7"),
    ("os_update_install", "the desktop OS updater (MSI); the phone registers its own os_update_install (selfupdate.rs) until UNIFY-7"),
    ("os_update_set_channel", "the desktop OS updater's channel; the phone's updater has no channel command until UNIFY-7"),
];
