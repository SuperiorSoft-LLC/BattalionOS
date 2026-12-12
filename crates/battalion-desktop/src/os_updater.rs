// SPDX-License-Identifier: MPL-2.0
//! AND-UPD-1: the seam for a host that updates BattalionOS its own way. The desktop has none registered and its Armory OS calls
//! (`os_armory_os_*`) run the shell command bodies in `commands.rs`, as before. A host with its own updater (Android:
//! `battalion-android/src/selfupdate.rs`, the APK feed and Android's installer) registers it once at start, and the Armory
//! app's OS calls go to it instead of the desktop's Windows-only installer.

use crate::host::Host;
use serde_json::Value;
use std::{future::Future, pin::Pin, sync::OnceLock};
use tauri::AppHandle;

pub type Fut<'a> = Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>>;

/// The OS update as one host does it. Each answer is what the shell's own `os_update_*` command of that host answers.
pub trait OsUpdater: Send + Sync + 'static {
    /// What is known now (no network).
    fn state<'a>(&'a self, app: &'a AppHandle, host: &'a Host) -> Fut<'a>;
    /// Read the feed, then answer the state.
    fn check<'a>(&'a self, app: &'a AppHandle, host: &'a Host) -> Fut<'a>;
    /// Put the OS on another update channel.
    fn set_channel<'a>(&'a self, app: &'a AppHandle, host: &'a Host, channel: String) -> Fut<'a>;
    /// Download, check and hand over the update.
    fn install<'a>(&'a self, app: &'a AppHandle, host: &'a Host) -> Fut<'a>;
    /// UNIFY-7: take a pending hand-over back (the OS's installer did not install it), then answer the state.
    fn abort<'a>(&'a self, app: &'a AppHandle, host: &'a Host) -> Fut<'a>;
}

static UPDATER: OnceLock<Box<dyn OsUpdater>> = OnceLock::new();

/// Register this host's updater (once; a second call is refused and answers false).
pub fn register(u: Box<dyn OsUpdater>) -> bool {
    UPDATER.set(u).is_ok()
}

/// The registered updater, if this host has its own.
pub fn get() -> Option<&'static dyn OsUpdater> {
    UPDATER.get().map(|b| b.as_ref())
}
