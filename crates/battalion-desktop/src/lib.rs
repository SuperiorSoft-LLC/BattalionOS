// SPDX-License-Identifier: MPL-2.0
//! BattalionOS desktop host (MPL-2.0). The pure parts (window labels, who may act on whom, the
//! per-app file server) need no GUI and are tested without one; `gui` adds the Tauri 2 host.

pub mod access;
pub mod shell_lists;
pub mod shell_events;
pub mod armory_calls;
pub mod badge;
pub mod cover;
// UNIFY-WEB-1: the desktop serves the browser version of itself (the bos-server gateway in this process). Not on a phone.
#[cfg(not(bos_mobile))]
pub mod browser_access;
// SERVER-KIT-1: "Add a server" over SSH. Not on a phone.
#[cfg(not(bos_mobile))]
pub mod server_setup;
pub mod events;
pub mod frame_calls;
pub mod handlers;
pub mod home_guard;
pub mod inbox_guard;
pub mod instance;
pub mod launch;
pub mod update_helper;
#[cfg(feature = "gui")]
pub mod native_tauri;
pub mod native;
pub mod lowmem;
pub mod osupdate;
pub mod tray_apps;
pub mod serve;
pub mod session_lock;
#[cfg(all(feature = "gui", not(bos_mobile)))]
pub mod ssh_caps;
#[cfg(feature = "gui")]
pub mod shortcuts;
pub mod webview2;
pub mod win_calls;
pub mod windows;

#[cfg(feature = "gui")]
pub mod auto_update;
#[cfg(feature = "gui")]
pub mod boot;
#[cfg(feature = "gui")]
pub mod commands;
#[cfg(feature = "gui")]
pub mod sync_cmds;
#[cfg(feature = "dev")]
pub mod devmode;
#[cfg(all(feature = "gui", not(bos_mobile)))]
pub mod front;
#[cfg(feature = "gui")]
pub mod host;
#[cfg(feature = "gui")]
pub mod os_updater;
#[cfg(feature = "gui")]
pub mod os_window;
#[cfg(feature = "gui")]
pub mod sources;
#[cfg(all(feature = "gui", not(bos_mobile)))]
#[cfg(all(feature = "gui", not(bos_mobile)))]
pub mod terminal_win;
