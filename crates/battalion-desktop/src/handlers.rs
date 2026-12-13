// SPDX-License-Identifier: MPL-2.0
//! UNIFY-2: the ONE list of Tauri commands, for the desktop program and the phone app alike (before this, two hand-written
//! `generate_handler!` lists drifted: the desktop registered 154 commands, the phone 76). [`bos_handlers!`] expands to
//! `tauri::generate_handler![..]` over every command of this crate:
//!
//! - `bos_handlers!(desktop)`: every command.
//! - `bos_handlers!(mobile, <extra commands>..)`: every command except those on [`crate::shell_lists::NOT_ON_MOBILE`] (each with
//!   its reason: a feature a phone lacks, or the desktop's own window), plus any the caller adds. UNIFY-7: the OS updater is one
//!   state machine and both programs register its five commands.
//!
//! The arm is named by the caller rather than read from `cfg(mobile)`: a `cfg` inside a macro is evaluated in the calling crate,
//! so `cargo check -p battalion-android` on a desktop target would otherwise register the desktop's updater beside the phone's.
//! The guard `tests/handlers_guard.rs` reads this file as text: every `#[tauri::command]` of the crate is here exactly once, the
//! desktop-only arm holds exactly `NOT_ON_MOBILE`, and both programs call this macro (no list of their own).
//! Design: `docs/unify.md` 3.2 (option A).

/// Every Tauri command of BattalionOS (see the module doc). `$crate` paths, so another crate (the phone app) expands it too.
#[macro_export]
macro_rules! bos_handlers {
    (desktop) => {
        $crate::__bos_handlers!(
            // Desktop only: NOT_ON_MOBILE (shell_lists.rs), each with its reason.
            $crate::commands::os_main_inset,
            $crate::commands::os_pc_repo_status,
            $crate::commands::os_pc_repo_set,
            $crate::commands::os_pc_repo_pair,
            $crate::commands::os_pc_repo_pair_cancel,
            $crate::commands::os_pc_repo_devices,
            $crate::commands::os_pc_repo_revoke,
            $crate::commands::os_pc_repo_reset,
            $crate::commands::os_pc_repo_notices,
            $crate::commands::os_pc_repo_test_notice,
            $crate::commands::os_pc_repo_device_approve,
            $crate::commands::os_pc_repo_approvals,
            $crate::commands::os_path_get,
            $crate::commands::os_path_set_folders,
            $crate::commands::os_path_outside_terminals,
            $crate::commands::os_terminal_open,
            $crate::commands::os_term_attach,
            $crate::commands::os_term_write,
            $crate::commands::os_term_resize,
        )
    };
    (mobile $(, $($extra:tt)*)?) => {
        $crate::__bos_handlers!($($($extra)*)?)
    };
}

/// The commands both programs register, then the caller's own. Not for direct use: call [`bos_handlers!`].
#[doc(hidden)]
#[macro_export]
macro_rules! __bos_handlers {
    ($($extra:tt)*) => {
        ::tauri::generate_handler![
                $crate::commands::os_window_info,
                $crate::commands::os_platform,
                $crate::commands::os_list_apps,
                $crate::commands::os_app_status,
                $crate::commands::os_app_health,
                $crate::commands::os_start_app,
                $crate::commands::os_stop_app,
                $crate::commands::os_open_app_window,
                $crate::commands::os_close_app_window,
                $crate::commands::os_badge,
                // PHONE-PARITY-1: the in-OS notice tray is on the phone too; bring_to_front is a no-op there.
                $crate::commands::os_notice_click,
                $crate::commands::os_show_desktop,
                $crate::commands::os_catalog,
                // LOCALREPO-PHONE-1: local repos on the phone too (a folder in the phone's Files; Add folder... picks there).
                $crate::commands::os_local_repos,
                $crate::commands::os_local_repo_add,
                $crate::commands::os_local_repo_rename,
                $crate::commands::os_local_repo_remove,
                $crate::commands::os_local_repo_link,
                $crate::commands::os_install_from_folder,
                $crate::commands::os_pc_collection_requests,
                $crate::commands::os_pc_collection_answer,
                $crate::sync_cmds::os_sync_status,
                $crate::sync_cmds::os_sync_set_share,
                $crate::sync_cmds::os_sync_set,
                $crate::sync_cmds::os_sync_consent,
                $crate::sync_cmds::os_sync_sheet,
                $crate::sync_cmds::os_sync_now,
                $crate::sync_cmds::os_sync_conflicts,
                $crate::sync_cmds::os_sync_resolve,
                $crate::sync_cmds::os_sync_deleted,
                $crate::sync_cmds::os_sync_restore,
                $crate::commands::os_pc_approvals,
                $crate::commands::os_pc_approval_answer,
                $crate::commands::os_pc_sources,
                $crate::commands::os_pc_pair_check,
                $crate::commands::os_pc_pair,
                $crate::commands::os_pc_unpair,
                $crate::commands::os_peer_pair_start,
                $crate::commands::os_peer_pair_cancel,
                $crate::commands::os_peer_add,
                $crate::commands::os_peer_list,
                $crate::commands::os_peer_set,
                $crate::commands::os_peer_remove,
                $crate::commands::os_pc_auto_update,
                $crate::commands::os_developer_installs,
                $crate::commands::os_personal_requests,
                $crate::commands::os_personal_answer,
                $crate::commands::os_action_requests,
                $crate::commands::os_action_answer,
                $crate::commands::os_install_app,
                $crate::commands::os_open_login,
                $crate::commands::os_login_done,
                $crate::commands::os_lock,
                $crate::commands::os_login_status,
                $crate::commands::os_login_set,
                $crate::commands::os_login_password_set,
                $crate::commands::os_login_users,
                $crate::commands::os_login_submit,
                $crate::commands::os_users_list,
                $crate::commands::os_users_add,
                $crate::commands::os_users_remove,
                $crate::commands::os_users_set_role,
                $crate::commands::os_users_password_set,
                $crate::commands::os_login_guest,
                $crate::commands::os_guest_set,
                $crate::commands::os_users_backups_list,
                $crate::commands::os_users_backup_delete,
                $crate::commands::os_update_app,
                $crate::commands::os_update_later,
                // UNIFY-7: the OS's own update, one state machine for both programs (the host's updater answers).
                $crate::commands::os_update_state,
                $crate::commands::os_update_check,
                $crate::commands::os_update_set_channel,
                $crate::commands::os_update_install,
                $crate::commands::os_update_abort,
                // UNIFY-WEB-1: Settings > Browser access (a phone's host answers not_available).
                $crate::commands::os_browser_access_get,
                $crate::commands::os_browser_access_set,
                $crate::commands::os_set_app_channel,
                $crate::commands::os_switch_app_source,
                $crate::commands::os_update_app_local,
                $crate::commands::os_app_back_to_release,
                $crate::commands::os_rollback_app,
                $crate::commands::os_remove_app,
                $crate::commands::os_exit,
                $crate::commands::os_first_run_retry,
                $crate::commands::os_take_first_run_notice,
                $crate::commands::os_app_page,
                $crate::commands::os_frame_badge,
                $crate::commands::os_keystore_status,
                $crate::commands::os_keystore_create,
                $crate::commands::os_keystore_unlock,
                $crate::commands::os_keystore_lock,
                $crate::commands::os_keystore_settings,
                $crate::commands::os_frame_pick_folder,
                $crate::commands::os_frame_pick_file,
                $crate::commands::os_frame_phone_call,
                $crate::commands::os_frame_open_external,
                $crate::commands::os_frame_login_open,
                $crate::commands::os_frame_login_close,
                $crate::commands::os_frame_notify,
                $crate::commands::os_frame_fs,
                $crate::commands::os_frame_store,
                $crate::commands::os_frame_cap,
                $crate::commands::os_net_origin_answer,
                $crate::commands::os_net_grants,
                $crate::commands::os_net_grant_revoke,
                $crate::commands::os_frame_open_with,
                $crate::commands::os_open_with_pick,
                $crate::commands::os_open_with_defaults,
                $crate::commands::os_frame_open_file_take,
                $crate::commands::os_frame_action_take,
                $crate::commands::os_frame_action_done,
                $crate::commands::os_fs_info,
                $crate::commands::os_frame_fs_close,
                $crate::commands::os_take_open_request,
                $crate::commands::os_take_os_notices,
                $crate::commands::os_auto_update_get,
                $crate::commands::os_auto_update_set,
                $crate::commands::os_telemetry_get,
                $crate::commands::os_telemetry_range,
                $crate::commands::os_telemetry_set,
                $crate::commands::os_telemetry_clear,
                $crate::commands::os_win_open,
                $crate::commands::os_win_close,
                $crate::commands::os_win_minimize,
                $crate::commands::os_win_restore,
                $crate::commands::os_win_maximize,
                $crate::commands::os_win_focus,
                $crate::commands::os_win_snap,
                $crate::commands::os_win_set,
                $crate::commands::os_win_list,
                $crate::commands::os_frame_win_open,
                $crate::commands::os_frame_win_close,
                $crate::commands::os_frame_win_minimize,
                $crate::commands::os_frame_win_restore,
                $crate::commands::os_frame_win_maximize,
                $crate::commands::os_frame_win_focus,
                $crate::commands::os_frame_win_snap,
                $crate::commands::os_frame_win_set,
                $crate::commands::os_frame_win_list,
                $crate::commands::os_shell_win_bounds,
                $crate::commands::os_shell_win_pop_in,
                $crate::commands::os_shell_win_pop_out,
                $crate::commands::os_shell_win_main,
                $crate::commands::os_shell_win,
                $crate::commands::os_frame_armory,
                $crate::commands::os_armory_repair,
                $($extra)*
        ]
    };
}
