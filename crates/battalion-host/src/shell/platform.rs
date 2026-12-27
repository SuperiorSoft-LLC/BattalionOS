// SPDX-License-Identifier: MPL-2.0
//! UNIFY-2: what a host is and what it can do, answered by the host for every client (`os_platform`). Before this the shell
//! guessed: the Tauri client hard-coded the desktop's feature list (so a phone advertised a terminal, a tray and local repos it
//! does not have), and the browser client hard-coded the server's. Now the host names its kind ([`super::ShellHooks::host_kind`])
//! and the lists below are the one place a feature is given to a kind. A screen hides what is not in `features`; the layout
//! (phone or desktop) follows `platform`. Design: `docs/unify.md` sections 1.5, 1.6 and 6 (UNIFY-2).

use crate::Paths;
use serde_json::{json, Value};

/// The kind of host the shell runs in. What differs between kinds is only how windows open and the transport (the owner's UNIFY
/// rule); the features a kind lacks are those two things, or a role (a phone is the client side of "My apps").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKind {
    /// The desktop program (Windows, macOS, Linux): native windows, a tray, dialogs, terminals.
    Desktop,
    /// The phone app (Android, iOS): one window, no tray, no terminal, no local repos.
    Mobile,
    /// `bos-server`: a browser over `/v1/ws`. It says nothing about the browser's own device.
    Server,
}

/// Every feature the desktop host has (`docs/web-version.md` 1.2). WEB-FIX-10: `osLock` (the OS session locking locks the
/// keystore and the session: `keystore.lockOnOsLock`, `login.lockOnOsLock`) only where the desktop watches it (Windows,
/// `session_lock::watch`); a screen without it shows no "lock when Windows locks".
#[cfg(windows)]
pub const DESKTOP_FEATURES: &[&str] = &["osUpdate", "tray", "openWith", "localRepos", "pcLink", "nativeDialogs", "nativeWindows", "terminal", "osLock"];
#[cfg(not(windows))]
pub const DESKTOP_FEATURES: &[&str] = &["osUpdate", "tray", "openWith", "localRepos", "pcLink", "nativeDialogs", "nativeWindows", "terminal"];
/// A phone: its own OS update (the APK feed), open-with, pairing with a PC and local repos (LOCALREPO-PHONE-1: a folder in the
/// phone's own Files, picked with the OS's in-app Files picker). No tray, terminal, native dialogs (the pickers refuse there
/// today) or native windows (one window).
pub const MOBILE_FEATURES: &[&str] = &["osUpdate", "openWith", "localRepos", "pcLink"];
/// A server refuses every one of them (`docs/web-version.md` 1.2): the browser has its own picker and downloads.
pub const SERVER_FEATURES: &[&str] = &[];

impl HostKind {
    pub fn features(self) -> &'static [&'static str] {
        match self {
            HostKind::Desktop => DESKTOP_FEATURES,
            HostKind::Mobile => MOBILE_FEATURES,
            HostKind::Server => SERVER_FEATURES,
        }
    }

    /// The `platform` a client reads: the OS the host runs on (`windows`, `linux`, `macos`, `android`, `ios`), or `server` for a
    /// server (whose clients are browsers on any device: the client's own device decides its layout).
    pub fn platform(self) -> &'static str {
        match self {
            HostKind::Server => "server",
            _ => std::env::consts::OS,
        }
    }
}

/// The answer of `os_platform`: `{platform, features, dev, groupWindows}`. `dev` is true only in a developer build (BOS-31, the
/// shell's "dev" mark); `groupWindows` is the setting `bos.taskbar.groupWindows` (WM-3, default true).
pub fn platform_json(kind: HostKind, paths: &Paths) -> Value {
    json!({
        "platform": kind.platform(),
        "features": kind.features(),
        "dev": crate::dev::ENABLED,
        "groupWindows": super::windows::taskbar_group_windows(paths),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_answers_its_own_features() {
        assert!(DESKTOP_FEATURES.contains(&"terminal") && DESKTOP_FEATURES.contains(&"tray") && DESKTOP_FEATURES.contains(&"localRepos"));
        for absent in ["terminal", "tray", "nativeWindows", "nativeDialogs"] {
            assert!(!MOBILE_FEATURES.contains(&absent), "a phone must not advertise {absent}");
        }
        assert!(MOBILE_FEATURES.iter().all(|f| DESKTOP_FEATURES.contains(f)), "a phone feature the desktop lacks is a new feature name");
        // LOCALREPO-PHONE-1: local repos behave the same on every platform (a phone keeps them in its own Files).
        assert!(MOBILE_FEATURES.contains(&"localRepos"));
        assert!(SERVER_FEATURES.is_empty());
        // WEB-FIX-10: only a Windows desktop watches the OS session lock; a server or a phone never says it does.
        assert_eq!(DESKTOP_FEATURES.contains(&"osLock"), cfg!(windows));
        assert!(!MOBILE_FEATURES.contains(&"osLock"));
        assert_eq!(HostKind::Server.platform(), "server");
        assert_eq!(HostKind::Desktop.platform(), std::env::consts::OS);
        assert_eq!(HostKind::Mobile.features(), MOBILE_FEATURES);
    }
}
