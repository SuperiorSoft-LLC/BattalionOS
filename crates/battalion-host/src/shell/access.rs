// SPDX-License-Identifier: MPL-2.0
//! Who may act on whom. A window's label is its identity: `main`, `login`, or `app-<id>`.
//! The label comes from the Tauri runtime (the calling webview), never from the command's arguments,
//! so an app cannot claim to be another one.

use battalion_app_api::manifest::valid_id;
use crate::Principal;

pub const MAIN: &str = "main";
pub const LOGIN: &str = "login";
pub const APP_PREFIX: &str = "app-";
/// OS-WINDOW-1: a native window of an app, `win-<app>-<n>` (WM-6 opens them). Its app is in the label.
pub const WIN_PREFIX: &str = "win-";
/// BOS-TERM-1: a BattalionOS terminal window, `term-<session id>` (bundled terminal.html); it speaks for its own session only.
pub const TERM_PREFIX: &str = "term-";

/// LOCK-PERSON-1: the runtime label of window `base` (`main`, `win-notes-1`) of person `uid`: the owner's as it is, another person's
/// with their id (`main:sam`). Two people's windows on one screen never share a label, and a window says whose it is.
pub fn person_label(base: &str, uid: &str) -> String {
    if uid == crate::paths::OWNER_ID || base == LOGIN { base.to_string() } else { format!("{base}:{uid}") }
}

/// The window and the person of a runtime label ([`person_label`]). `None`: the person part is not one, so it speaks for no one.
pub fn person_of_label(label: &str) -> Option<(&str, crate::UserId)> {
    match label.split_once(':') {
        None => Some((label, crate::UserId::owner())),
        Some((base, uid)) => crate::UserId::new(uid).ok().filter(|u| !u.is_owner()).map(|u| (base, u)),
    }
}

/// LOCK-PERSON-1: what a window of someone who is not at the screen may not ask for: each brings something into the view of the
/// person who is.
pub const SCREEN_COMMANDS: &[&str] = &["os_frame_pick_file", "os_frame_pick_folder", "os_frame_open_external"];

/// Closing this window only hides it: apps and agents keep working, and a new start of the OS shows
/// it again. Exit (`os_exit`) is the only way the OS ends. Other windows really close.
pub fn close_hides_window(label: &str) -> bool {
    label == MAIN || label.strip_prefix(MAIN).is_some_and(|r| r.starts_with(':'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// The shell, for the signed-in person (UR-5).
    Main(Principal),
    Login,
    App(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denied {
    UnknownLabel(String),
    BadAppId(String),
    NotYours { caller: String, target: String },
    /// UR-5: the signed-in user's role lacks the right the command needs.
    NoRight { command: String, needs: String },
    ShellOnly(String),
    AppOnly(String),
    /// UR-7: the BattalionOS session is locked; the shell's commands wait for the login window to unlock it.
    Locked(String),
}

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Denied::UnknownLabel(l) => write!(f, "unknown window '{l}'"),
            Denied::BadAppId(i) => write!(f, "bad app id '{i}'"),
            Denied::NotYours { caller, target } => write!(f, "window '{caller}' may not act on app '{target}'"),
            Denied::NoRight { command, needs } => write!(f, "'{command}' needs the right {needs}, which your role does not hold"),
            Denied::ShellOnly(c) => write!(f, "'{c}' is for the OS shell only"),
            Denied::AppOnly(c) => write!(f, "'{c}' is for an app window only"),
            Denied::Locked(c) => write!(f, "'{c}' waits: the session is locked [locked]"),
        }
    }
}

pub fn app_label(id: &str) -> Result<String, Denied> {
    // BOS-30: "battalionos" is the Armory row of the OS itself. It is not an app: no app command (remove, start, open) takes it.
    if valid_id(id) && id != crate::armory::autoupdate::OS_ROW {
        Ok(format!("{APP_PREFIX}{id}"))
    } else {
        Err(Denied::BadAppId(id.to_string()))
    }
}

/// The label's identity only. The main window comes back with a principal that holds NO right: a rights decision goes through
/// [authorize_os] or [caller_with], never through this one.
pub fn caller_of(label: &str) -> Result<Caller, Denied> {
    caller_with(label, &Principal { uid: crate::UserId::owner(), role: String::new(), rights: Vec::new(), method: String::new() })
}

/// The caller of `label`; the main window speaks for `principal`.
pub fn caller_with(label: &str, principal: &Principal) -> Result<Caller, Denied> {
    match label {
        MAIN => Ok(Caller::Main(principal.clone())),
        LOGIN => Ok(Caller::Login),
        l => match l.strip_prefix(APP_PREFIX) {
            Some(id) if valid_id(id) => Ok(Caller::App(id.to_string())),
            _ => Err(Denied::UnknownLabel(l.to_string())),
        },
    }
}

/// May the window `label` act on app `target`? Main: any app. An app window: only itself. Login: none.
pub fn authorize_app(label: &str, target: &str) -> Result<(), Denied> {
    if !valid_id(target) || target == crate::armory::autoupdate::OS_ROW {
        return Err(Denied::BadAppId(target.to_string()));
    }
    match caller_of(label)? {
        Caller::Main(_) => Ok(()),
        Caller::App(own) if own == target => Ok(()),
        _ => Err(Denied::NotYours { caller: label.to_string(), target: target.to_string() }),
    }
}

/// UR-7: whether the BattalionOS session is locked (login on: at start until a sign-in, and after a lock). The host sets it; the
/// shell's commands are refused while it is set. Apps keep running and their own calls are not affected.
static SHELL_LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_shell_locked(locked: bool) {
    SHELL_LOCKED.store(locked, std::sync::atomic::Ordering::SeqCst);
}
pub fn shell_locked() -> bool {
    SHELL_LOCKED.load(std::sync::atomic::Ordering::SeqCst)
}

/// OS-wide commands (list, install, remove): the main window only, and not while the session is locked (UR-7).
pub fn authorize_shell(label: &str, command: &str) -> Result<(), Denied> {
    authorize_shell_when(label, command, shell_locked())
}

/// [authorize_shell] with the lock state given (the testable form).
pub fn authorize_shell_when(label: &str, command: &str, locked: bool) -> Result<(), Denied> {
    match caller_of(label)? {
        Caller::Main(_) if locked => Err(Denied::Locked(command.to_string())),
        Caller::Main(_) => Ok(()),
        _ => Err(Denied::ShellOnly(command.to_string())),
    }
}

/// UR-5: [authorize_shell] (the label is the shell's) plus the right the command needs from [RIGHTS]. The owner holds every
/// right. A command missing from the table is refused (the guard test keeps the table whole).
pub fn authorize_os(label: &str, principal: &Principal, command: &str) -> Result<(), Denied> {
    authorize_shell(label, command)?;
    let Some((_, needs)) = RIGHTS.iter().find(|(c, _)| *c == command) else {
        return Err(Denied::NoRight { command: command.to_string(), needs: "(command not in access::RIGHTS)".to_string() });
    };
    if needs.is_empty() || needs.iter().any(|r| principal.holds(r)) {
        Ok(())
    } else {
        Err(Denied::NoRight { command: command.to_string(), needs: needs.join(" or ") })
    }
}

/// Whether the person holds the right `command` needs (no window check: [`authorize_os`] does both). An unlisted command: no.
pub fn person_may(principal: &Principal, command: &str) -> bool {
    RIGHTS.iter().find(|(c, _)| *c == command).is_some_and(|(_, needs)| needs.is_empty() || needs.iter().any(|r| principal.holds(r)))
}

// UR-5: rights. A right is what a person may do in the OS (data: `etc/roles.json`); the table below only names which commands need which.
const INSTALL: &str = "os.apps.install";
const INSTALL_SELF: &str = "os.apps.install.self";
const USE: &str = "os.apps.use";
const UPDATE: &str = "os.update";
const TRUST: &str = "os.trust";
const SETTINGS: &str = "os.settings";
const LOGIN_RIGHT: &str = "os.login";
const USERS: &str = "os.users.manage";
const TELEMETRY: &str = "os.telemetry.read";
const PEERS: &str = crate::peers::RIGHT;
const KEYS: &str = "os.keys.manage";

/// Every shell command (`authorize_shell` in this crate) and the rights it takes: the caller must hold ANY of the listed rights.
/// An empty list = a signed-in user is enough. A guard test lists the source and fails when a command is missing here.
pub const RIGHTS: &[(&str, &[&str])] = &[
    ("os_action_answer", &[]),
    ("os_action_rules", &[]),
    ("os_action_rule_remove", &[]),
    ("os_action_requests", &[]),
    ("os_app_back_to_release", &[INSTALL]),
    ("os_app_page", &[USE]),
    ("os_armory_repair", &[INSTALL]),
    ("os_auto_update_get", &[]),
    ("os_auto_update_set", &[UPDATE]),
    ("os_modules", &[UPDATE]),
    ("os_browser_access_get", &[SETTINGS]),
    ("os_browser_access_set", &[SETTINGS]),
    ("os_catalog", &[]),
    ("os_developer_installs", &[]),
    ("os_exit", &[]),
    ("os_first_run_retry", &[]),
    ("os_frame_badge", &[]),
    ("os_frame_fs_close", &[]),
    ("os_frame_phone_call", &[]),
    ("os_frame_win_close", &[]),
    ("os_frame_win_focus", &[]),
    ("os_frame_win_list", &[]),
    ("os_frame_win_maximize", &[]),
    ("os_frame_win_minimize", &[]),
    ("os_frame_win_open", &[]),
    ("os_frame_win_restore", &[]),
    ("os_frame_win_set", &[]),
    ("os_frame_win_snap", &[]),
    ("os_fs_info", &[]),
    // FS-PRIVATE-1: the folders apps can't see are the whole computer's, and their names say what is in them: admins only.
    ("os_fs_private_add", &[SETTINGS]),
    ("os_fs_private_get", &[SETTINGS]),
    ("os_fs_private_remove", &[SETTINGS]),
    ("os_install_app", &[INSTALL, INSTALL_SELF]),
    ("os_install_from_folder", &[INSTALL]),
    ("os_keystore_create", &[]),
    ("os_keystore_lock", &[]),
    ("os_keystore_settings", &[]),
    ("os_keystore_status", &[]),
    ("os_keystore_unlock", &[]),
    ("os_list_apps", &[USE]),
    ("os_local_repo_add", &[TRUST]),
    ("os_local_repo_link", &[TRUST]),
    ("os_local_repo_remove", &[TRUST]),
    ("os_local_repo_rename", &[TRUST]),
    ("os_local_repos", &[]),
    // UR-7: locking and reading the login state need a signed-in person; setting your own password too; turning login on or off
    // is `os.login`.
    ("os_lock", &[]),
    ("os_login_password_set", &[]),
    ("os_login_set", &[LOGIN_RIGHT]),
    ("os_login_status", &[]),
    ("os_main_inset", &[]),
    ("os_ask_reply", &[]),
    ("os_ask_list", &[]),
    ("os_net_grant_revoke", &[]),
    ("os_net_grants", &[]),
    ("os_net_origin_answer", &[]),
    ("os_notice_click", &[]),
    ("os_open_app_window", &[USE]),
    ("os_open_login", &[]),
    ("os_open_with_defaults", &[]),
    ("os_open_with_pick", &[]),
    ("os_path_get", &[]),
    ("os_path_outside_terminals", &[SETTINGS]),
    ("os_path_set_folders", &[SETTINGS]),
    ("os_pc_approval_answer", &[TRUST]),
    ("os_pc_approvals", &[]),
    ("os_pc_auto_update", &[TRUST]),
    ("os_pc_collection_answer", &[TRUST]),
    ("os_pc_collection_requests", &[]),
    ("os_pc_pair", &[TRUST]),
    ("os_pc_pair_check", &[]),
    ("os_pc_repo_approvals", &[]),
    ("os_pc_repo_device_approve", &[TRUST]),
    ("os_pc_repo_devices", &[]),
    ("os_pc_repo_notices", &[]),
    ("os_pc_repo_pair", &[TRUST]),
    ("os_pc_repo_pair_cancel", &[TRUST]),
    ("os_pc_repo_reset", &[TRUST]),
    ("os_pc_repo_revoke", &[TRUST]),
    ("os_pc_repo_set", &[TRUST]),
    ("os_pc_repo_status", &[]),
    ("os_pc_repo_test_notice", &[]),
    ("os_pc_sources", &[]),
    ("os_pc_unpair", &[TRUST]),
    ("os_peer_add", &[PEERS]),
    ("os_peer_list", &[PEERS]),
    ("os_peer_open", &[PEERS]),
    ("os_peer_setup", &[PEERS]),
    ("os_peer_update", &[PEERS]),
    ("os_server_setup", &[PEERS]),
    ("os_peer_pair_cancel", &[PEERS]),
    ("os_peer_pair_start", &[PEERS]),
    ("os_peer_remove", &[PEERS]),
    ("os_peer_set", &[PEERS]),
    ("os_personal_answer", &[]),
    ("os_personal_requests", &[]),
    ("os_remove_app", &[INSTALL]),
    ("os_rollback_app", &[INSTALL]),
    ("os_set_app_channel", &[INSTALL]),
    ("os_shell_win", &[]),
    ("os_shell_win_bounds", &[]),
    ("os_shell_win_main", &[]),
    ("os_shell_win_pop_in", &[]),
    ("os_shell_win_pop_out", &[]),
    // KEYS-UI-1: signing keys; these also refuse every caller that is not on this computer (cmds.rs `signing_keys`).
    ("os_signing_answer", &[KEYS]),
    ("os_signing_key_add", &[KEYS]),
    ("os_signing_key_backup", &[KEYS]),
    ("os_signing_key_make", &[KEYS]),
    ("os_signing_key_remove", &[KEYS]),
    ("os_signing_keys", &[KEYS]),
    ("os_signing_requests", &[KEYS]),
    ("os_start_app", &[USE]),
    ("os_stop_app", &[USE]),
    ("os_switch_app_source", &[INSTALL]),
    ("os_sync_conflicts", &[]),
    ("os_sync_consent", &[]),
    ("os_sync_deleted", &[]),
    ("os_sync_now", &[]),
    ("os_sync_resolve", &[]),
    ("os_sync_restore", &[]),
    // Its `pc` side (a paired phone's consent) is the computer's, and asks for what `os_sync_set_share` needs.
    ("os_sync_set", &[]),
    // The switch is the whole computer's, like every other choice about its paired phones.
    ("os_sync_set_share", &[TRUST]),
    ("os_sync_sheet", &[]),
    ("os_sync_status", &[]),
    ("os_take_first_run_notice", &[]),
    // WEB-7: the System view reads with os.telemetry.read; switching it or clearing it is os.settings.
    ("os_telemetry_get", &[TELEMETRY]),
    ("os_telemetry_range", &[TELEMETRY]),
    ("os_telemetry_set", &[SETTINGS]),
    ("os_telemetry_clear", &[SETTINGS]),
    ("os_take_open_request", &[]),
    ("os_take_os_notices", &[]),
    ("os_terminal_open", &[]),
    // UR-8A: managing people is `os.users.manage`.
    ("os_guest_set", &[USERS]),
    // UNIFY-7: taking a pending OS update back starts the apps again: the same right as installing it.
    ("os_update_abort", &[UPDATE]),
    ("os_update_app", &[INSTALL]),
    ("os_update_app_local", &[INSTALL]),
    ("os_update_check", &[UPDATE]),
    ("os_update_install", &[UPDATE]),
    ("os_update_later", &[]),
    ("os_update_set_channel", &[UPDATE]),
    ("os_update_state", &[]),
    ("os_users_add", &[USERS]),
    ("os_users_backup_delete", &[USERS]),
    ("os_users_backups_list", &[USERS]),
    ("os_users_list", &[USERS]),
    ("os_users_password_set", &[USERS]),
    ("os_users_remove", &[USERS]),
    ("os_users_set_role", &[USERS]),
];


/// WM-2: the app an `os_win_*` call speaks for. An `app-<id>` window or a native `win-<app>-<n>` window of that app; any other
/// label is refused (the shell uses the `os_frame_win_*` commands, naming the app of the frame).
pub fn authorize_win_caller(label: &str, command: &str) -> Result<String, Denied> {
    if let Some(rest) = label.strip_prefix(WIN_PREFIX) {
        return match rest.rsplit_once('-') {
            Some((app, n)) if valid_id(app) && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => Ok(app.to_string()),
            _ => Err(Denied::UnknownLabel(label.to_string())),
        };
    }
    authorize_self(label, command)
}

/// POPOUT-1: `os_app_status` / `os_app_health` from a native window (`win-<app>-<n>`) for its own app only, so the frame in it
/// finds its daemon (the page needs the address, like the frames in `main`). Every other label: [authorize_app].
pub fn authorize_app_read(label: &str, target: &str) -> Result<(), Denied> {
    if label.starts_with(WIN_PREFIX) {
        return authorize_native_own(label, "os_app_status", target);
    }
    authorize_app(label, target)
}

/// A native window (`win-<app>-<n>`) acts for its own app only (never the OS row, never another app).
fn authorize_native_own(label: &str, command: &str, target: &str) -> Result<(), Denied> {
    let own = authorize_win_caller(label, command)?;
    if valid_id(target) && target != crate::armory::autoupdate::OS_ROW && own == target {
        Ok(())
    } else {
        Err(Denied::NotYours { caller: label.to_string(), target: target.to_string() })
    }
}

/// WINDOW-MODEL-2: the frame calls of an app's page (`os_frame_*`: files, store, pickers, links, notices, sign-in, open with).
/// The shell (`main`) asks for the app of any of its frames; a native window (`win-<app>-<n>`, a pop-out or an app opened in its
/// own window) asks for its own app only, so the page gets the same API, with the same manifest checks, in every window kind.
/// Every other label is refused as before.
pub fn authorize_frame(label: &str, command: &str, target: &str) -> Result<(), Denied> {
    if label.starts_with(WIN_PREFIX) {
        return authorize_native_own(label, command, target);
    }
    authorize_shell(label, command)
}

/// WM-1: the app a window id names (`w-<app>-<n>`), or `None` when it is not a wid. WEB-1: here beside the rule that uses it, so
/// the access checks need nothing of the desktop crate (the window model re-exports it).
pub fn wid_app(wid: &str) -> Option<&str> {
    let rest = wid.strip_prefix("w-")?;
    let (app, n) = rest.rsplit_once('-')?;
    (!app.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(app)
}

/// WM-2: an app may only name its own wids (`w-<app>-<n>`). A wid of another app, or not a wid at all, is refused.
pub fn authorize_wid(app: &str, wid: &str) -> Result<(), Denied> {
    match wid_app(wid) {
        Some(a) if a == app => Ok(()),
        _ => Err(Denied::NotYours { caller: format!("{APP_PREFIX}{app}"), target: wid.to_string() }),
    }
}

/// BOS-TERM-1: the terminal session a `term-<id>` window speaks for (`os_term_*`): the id is the label's, never an argument, so a
/// terminal window reaches its own session only. Every other label is refused.
pub fn authorize_terminal(label: &str, command: &str) -> Result<u64, Denied> {
    match label.strip_prefix(TERM_PREFIX) {
        Some(n) if !n.is_empty() && n.len() <= 19 && n.bytes().all(|b| b.is_ascii_digit()) => n.parse().map_err(|_| Denied::UnknownLabel(label.to_string())),
        Some(_) => Err(Denied::UnknownLabel(label.to_string())),
        None => Err(Denied::ShellOnly(format!("{command} (a terminal window's own call)"))),
    }
}

/// Commands an app makes about itself (`os_badge`, `os_show_desktop`): only an app window, and the app is the one the label
/// names. The id is never an argument, so no window can act as another app.
pub fn authorize_self(label: &str, command: &str) -> Result<String, Denied> {
    match caller_of(label)? {
        Caller::App(id) => Ok(id),
        _ => Err(Denied::AppOnly(command.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_window_speaks_for_its_own_session_only() {
        assert_eq!(authorize_terminal("term-7", "os_term_write"), Ok(7));
        for l in ["term-", "term-x", "term-7-1", "term-99999999999999999999", "main", "app-files", "win-files-1", "login"] {
            assert!(authorize_terminal(l, "os_term_write").is_err(), "{l}");
        }
        assert!(caller_of("term-7").is_err(), "a terminal window is no app and not the shell");
    }

    #[test]
    fn closing_the_main_window_hides_it_and_keeps_apps_running() {
        assert!(close_hides_window(MAIN));
        assert!(!close_hides_window(LOGIN));
        assert!(!close_hides_window("app-aa"));
    }

    #[test]
    fn app_a_cannot_act_on_b() {
        assert_eq!(authorize_app("app-aa", "aa"), Ok(()));
        assert!(matches!(authorize_app("app-aa", "bb"), Err(Denied::NotYours { .. })));
        assert!(matches!(authorize_app("app-bb", "aa"), Err(Denied::NotYours { .. })));
    }
    #[test]
    fn main_acts_on_any_login_on_none() {
        assert_eq!(authorize_app("main", "aa"), Ok(()));
        assert!(authorize_app("login", "aa").is_err());
    }
    #[test]
    fn shell_commands_are_main_only() {
        assert_eq!(authorize_shell("main", "os_list_apps"), Ok(()));
        assert!(authorize_shell("app-aa", "os_list_apps").is_err());
        assert!(authorize_shell("login", "os_list_apps").is_err());
    }
    #[test]
    fn self_commands_name_the_app_from_the_label_only() {
        assert_eq!(authorize_self("app-aa", "os_badge"), Ok("aa".to_string()));
        assert!(authorize_self("main", "os_badge").is_err());
        assert!(authorize_self("login", "os_badge").is_err());
        assert!(authorize_self("app-../x", "os_badge").is_err());
    }
    #[test]
    fn the_os_row_is_not_an_app() {
        // BOS-30: no app command can name the BattalionOS row, so it cannot be removed, started, stopped or opened as an app.
        assert!(matches!(app_label("battalionos"), Err(Denied::BadAppId(_))));
        assert!(matches!(authorize_app("main", "battalionos"), Err(Denied::BadAppId(_))));
    }
    #[test]
    fn the_update_commands_are_for_the_shell_only() {
        // BOS-30: an app window, the sign-in window or an unknown one may not read, check or run an OS update.
        for c in ["os_update_state", "os_update_check", "os_update_install", "os_update_set_channel", "os_auto_update_get", "os_auto_update_set"] {
            assert_eq!(authorize_shell("main", c), Ok(()));
            for who in ["app-aa", "login", "evil"] {
                assert!(authorize_shell(who, c).is_err(), "{who} must not call {c}");
            }
        }
    }
    #[test]
    fn a_window_call_speaks_for_the_app_of_its_label_and_only_names_its_own_wids() {
        assert_eq!(authorize_win_caller("app-aa", "os_win_open"), Ok("aa".to_string()));
        assert_eq!(authorize_win_caller("win-my-app-3", "os_win_open"), Ok("my-app".to_string()));
        for bad in ["main", "login", "win-", "win-aa", "win-aa-x", "win-../x-1", "evil"] {
            assert!(authorize_win_caller(bad, "os_win_open").is_err(), "{bad}");
        }
        assert_eq!(authorize_wid("aa", "w-aa-1"), Ok(()));
        assert!(authorize_wid("aa", "w-bb-1").is_err());
        assert!(authorize_wid("aa", "w-aa-bb-1").is_err(), "w-aa-bb-1 is app aa-bb's");
        assert!(authorize_wid("aa", "aa").is_err());
    }
    #[test]
    fn a_native_window_reads_only_its_own_apps_status() {
        assert_eq!(authorize_app_read("win-my-app-3", "my-app"), Ok(()));
        assert!(authorize_app_read("win-my-app-3", "other").is_err());
        assert!(authorize_app_read("win-my-app", "my-app").is_err());
        assert_eq!(authorize_app_read("app-aa", "aa"), Ok(()));
        assert!(authorize_app_read("login", "aa").is_err());
        assert!(authorize_app_read("main", "battalionos").is_err());
        assert!(authorize_app_read("win-battalionos-1", "battalionos").is_err());
        assert_eq!(authorize_app_read("main", "aa"), Ok(()));
    }
    #[test]
    fn a_frame_call_comes_from_the_shell_or_from_a_native_window_of_that_app() {
        // WINDOW-MODEL-2: the same os_frame_* API in every window kind; a native window speaks for its own app only.
        assert_eq!(authorize_frame("main", "os_frame_fs", "aa"), Ok(()));
        assert_eq!(authorize_frame("win-my-app-3", "os_frame_fs", "my-app"), Ok(()));
        assert!(matches!(authorize_frame("win-my-app-3", "os_frame_fs", "other"), Err(Denied::NotYours { .. })));
        assert!(authorize_frame("win-battalionos-1", "os_frame_fs", "battalionos").is_err());
        for bad in ["win-my-app", "win-my-app-x", "app-my-app", "login", "frame-login-my-app", "evil"] {
            assert!(authorize_frame(bad, "os_frame_fs", "my-app").is_err(), "{bad}");
        }
    }
    #[test]
    fn labels_must_be_well_formed() {
        assert!(caller_of("app-../x").is_err());
        assert!(caller_of("app-").is_err());
        assert!(caller_of("evil").is_err());
        assert!(authorize_app("main", "../x").is_err());
        assert_eq!(app_label("aa-b").unwrap(), "app-aa-b");
    }

    fn who(rights: &[&str]) -> Principal {
        Principal { uid: crate::UserId::new("sam").unwrap(), role: "r".into(), rights: rights.iter().map(|r| r.to_string()).collect(), method: "test".into() }
    }

    #[test]
    fn each_right_refuses_a_role_without_it_and_the_owner_holds_all() {
        let owner = Principal::owner();
        let mut seen = std::collections::BTreeSet::new();
        for (cmd, needs) in RIGHTS {
            assert_eq!(authorize_os("main", &owner, cmd), Ok(()), "owner holds every right: {cmd}");
            for r in *needs {
                seen.insert(*r);
            }
            if needs.is_empty() {
                assert_eq!(authorize_os("main", &who(&[]), cmd), Ok(()), "{cmd} needs only a signed-in user");
                continue;
            }
            assert!(matches!(authorize_os("main", &who(&[]), cmd), Err(Denied::NoRight { .. })), "{cmd} refuses a role with no rights");
            for r in *needs {
                assert_eq!(authorize_os("main", &who(&[r]), cmd), Ok(()), "{cmd} accepts {r}");
            }
        }
        for r in [INSTALL, UPDATE, TRUST, SETTINGS, USE] {
            assert!(seen.contains(r), "{r} gates at least one command");
        }
    }

    #[test]
    fn the_shipped_roles_hold_what_the_design_table_says() {
        use crate::userreg::Roles;
        let roles = Roles::default();
        let p = |role: &str| Principal {
            uid: crate::UserId::new("sam").unwrap(),
            role: role.into(),
            rights: crate::userreg::RIGHTS.iter().filter(|r| roles.has_right(role, r)).map(|r| r.to_string()).collect(),
            method: "t".into(),
        };
        assert!(authorize_os("main", &p("user"), "os_install_app").is_ok(), "a plain user may install (privately)");
        assert!(authorize_os("main", &p("user"), "os_remove_app").is_err(), "but not remove system-wide");
        assert!(authorize_os("main", &p("user"), "os_update_install").is_err());
        assert!(authorize_os("main", &p("admin"), "os_remove_app").is_ok());
        assert!(authorize_os("main", &p("admin"), "os_pc_pair").is_err(), "os.trust is the owner's");
        assert!(authorize_os("main", &p("guest"), "os_start_app").is_ok());
        assert!(authorize_os("main", &p("guest"), "os_install_app").is_err());
        // UR-8A: every users command needs os.users.manage: the admin and the owner pass, a user and a guest do not.
        for c in ["os_users_list", "os_users_add", "os_users_remove", "os_users_set_role", "os_guest_set", "os_users_password_set", "os_users_backups_list", "os_users_backup_delete"] {
            assert!(authorize_os("main", &p("admin"), c).is_ok(), "{c}: admin");
            assert!(authorize_os("main", &p("owner"), c).is_ok(), "{c}: owner");
            assert!(authorize_os("main", &p("user"), c).is_err(), "{c}: user refused");
            assert!(authorize_os("main", &p("guest"), c).is_err(), "{c}: guest refused");
            assert!(authorize_os("app-aa", &p("owner"), c).is_err(), "{c}: an app window is refused");
        }
        assert!(authorize_os("main", &p("nobody-role"), "os_start_app").is_err(), "an unknown role holds nothing");
    }

    #[test]
    fn only_the_shell_window_can_pass_authorize_os() {
        let owner = Principal::owner();
        for l in ["app-aa", "login", "win-aa-1", "evil"] {
            assert!(authorize_os(l, &owner, "os_list_apps").is_err(), "{l}");
        }
        assert!(authorize_os("main", &owner, "not_in_the_table").is_err(), "an unlisted command is refused");
    }

    #[test]
    fn a_locked_session_refuses_the_shell_and_nothing_else() {
        assert_eq!(authorize_shell_when(MAIN, "os_list_apps", true), Err(Denied::Locked("os_list_apps".into())));
        assert!(authorize_shell_when(MAIN, "os_list_apps", false).is_ok());
        // Other windows are refused as before (the login window has its own commands, which check its label).
        assert_eq!(authorize_shell_when(LOGIN, "os_list_apps", true), Err(Denied::ShellOnly("os_list_apps".into())));
        assert_eq!(authorize_shell_when("app-aa", "os_list_apps", false), Err(Denied::ShellOnly("os_list_apps".into())));
        // An app acting on itself is not a shell command and is not locked out.
        assert!(authorize_app("app-aa", "aa").is_ok());
    }

    /// UR-5 guard: every command a source file gates with `authorize_shell(<label>, "<name>")` is in RIGHTS, and every gated command
    /// with a right also calls authorize_os. WEB-1: the shell commands live in two places now, the Tauri crate (`window.label()`)
    /// and the transport-neutral table in this module's folder (`&ctx.label`); both are scanned.
    #[test]
    fn every_shell_command_is_in_the_rights_table() {
        let me = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let dirs = [(me.join("../battalion-desktop/src"), "window.label()", ".principal(), \""), (me.join("src/shell"), "&ctx.label", "&ctx.principal, \"")];
        let mut missing = Vec::new();
        let mut seen = 0;
        for (dir, label, os_call) in &dirs {
            for e in std::fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                if p.extension().is_none_or(|x| x != "rs") || p.file_name().is_some_and(|n| n == "access.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap();
                let pat = format!("authorize_shell({label}, \"");
                let mut rest = text.as_str();
                while let Some(i) = rest.find(&pat) {
                    seen += 1;
                    rest = &rest[i + pat.len()..];
                    let name = &rest[..rest.find('"').unwrap()];
                    match RIGHTS.iter().find(|(c, _)| *c == name) {
                        None => missing.push(format!("{name} ({})", p.display())),
                        Some((_, needs)) if !needs.is_empty() => {
                            if !text.contains(&format!("{os_call}{name}\")")) {
                                missing.push(format!("{name} has rights {needs:?} but no authorize_os call ({})", p.display()));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        assert!(seen > 50, "the scan found only {seen} gated commands: the source folders moved?");
        assert!(missing.is_empty(), "add these to access::RIGHTS (or call authorize_os): {missing:#?}");
    }
}
