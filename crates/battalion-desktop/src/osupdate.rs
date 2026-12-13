// SPDX-License-Identifier: MPL-2.0
//! BOS-30: where the OS looks for a newer BattalionOS, and how it hands over to the installer. The pure parts (config, the
//! installer script, the check state) need no GUI; the commands that use them are in `commands.rs`.
//!
//! The feed address and the key are data in `tauri.conf.json` (`plugins.updater.endpoints`, `plugins.updater.pubkey`). Only a
//! test build (cargo feature `test-update`) lets `BATTALION_OS_UPDATE_FEED` and `BATTALION_OS_UPDATE_PUBKEY` replace them: a
//! release build has no such door, so no environment variable can point the OS at another feed or another key.

use battalion_host::armory::osupdate::OsFeed;
use serde_json::Value;

const CONFIG: &str = include_str!("../tauri.conf.json");

/// The platform entry of `latest.json` this build reads.
pub const PLATFORM: &str = "windows-x86_64";
/// The Armory checks once a day (and when it opens).
pub const CHECK_EVERY_SECS: u64 = 24 * 60 * 60;
/// The id the Armory row and its progress report use. Not an app id: it is never passed to an app command.
pub const OS_ROW: &str = "battalionos";

pub fn feed_from(config: &str, platform: &str) -> Option<OsFeed> {
    let v: Value = serde_json::from_str(config).ok()?;
    let u = v.get("plugins")?.get("updater")?;
    let url = u.get("endpoints")?.as_array()?.first()?.as_str()?.to_string();
    let pubkey = u.get("pubkey")?.as_str()?.to_string();
    Some(OsFeed { url, pubkey, platform: platform.into() })
}

/// PHONE-PARITY-1: the key a QA build trusts as the OS publisher's instead of `tauri.conf.json`'s, compiled in from
/// `BOS_QA_OS_PUBKEY` (scripts/android-dev-build.sh `--os-key`, the dev key the cached app packages are signed with), as the dev
/// bos-server image does by naming its dev key in a throwaway `tauri.conf.json` (packaging/server/build-dev-image.sh). Fixed at
/// build time: no environment variable or file changes it at run time. A normal build leaves it unset.
pub const QA_OS_PUBKEY: Option<&str> = option_env!("BOS_QA_OS_PUBKEY");

/// The feed this build uses.
pub fn feed() -> Option<OsFeed> {
    #[allow(unused_mut)]
    let mut f = feed_from(CONFIG, PLATFORM)?;
    if let Some(k) = QA_OS_PUBKEY.map(str::trim).filter(|k| !k.is_empty()) {
        f.pubkey = k.to_string();
    }
    #[cfg(feature = "test-update")]
    {
        if let Ok(u) = std::env::var("BATTALION_OS_UPDATE_FEED") {
            f.url = u;
        }
        if let Ok(k) = std::env::var("BATTALION_OS_UPDATE_PUBKEY") {
            f.pubkey = k;
        }
    }
    Some(f)
}

/// BOS-NIGHTLY-CHANNEL-1: the release list the `prerelease` channel reads (`plugins.updater.prereleaseList`: the GitHub releases
/// API, no token). A test build may replace it with `BATTALION_OS_UPDATE_PRERELEASE_LIST`, as with the feed.
pub fn prerelease_list_from(config: &str) -> Option<String> {
    let v: Value = serde_json::from_str(config).ok()?;
    Some(v.get("plugins")?.get("updater")?.get("prereleaseList")?.as_str()?.to_string())
}

pub fn prerelease_list() -> Option<String> {
    #[cfg(feature = "test-update")]
    {
        if let Ok(u) = std::env::var("BATTALION_OS_UPDATE_PRERELEASE_LIST") {
            return Some(u);
        }
    }
    prerelease_list_from(CONFIG)
}

/// BOS-LOCALREPO-1, test builds only: `BATTALION_OS_UPDATE_POLL_SECS=<n>` makes the OS check its feed every n seconds and install
/// a newer build at once, with no confirm, so `scripts/local-os-repo.ps1` can run the update scenario (N to N+1) with no clicks.
/// A release build has no such door: this is always `None` there.
pub fn test_poll_secs() -> Option<u64> {
    #[cfg(feature = "test-update")]
    {
        if let Some(n) = std::env::var("BATTALION_OS_UPDATE_POLL_SECS").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|n| *n > 0) {
            return Some(n);
        }
    }
    None
}

/// UNIFY-7: the state, the moves and the error codes are the host's one OS-update state machine.
pub use battalion_host::osupdate::{short_error, update_error_code, OsUpdateState, MAX_ERROR_CHARS};

#[cfg(test)]
mod local_channel_2_tests {
    use super::*;
    use battalion_host::armory::ArmoryError;

    #[test]
    fn a_refused_installer_and_a_failed_download_carry_their_own_codes() {
        assert_eq!(update_error_code(&ArmoryError::BadSignature("signed by key X".into())), "update_refused");
        assert_eq!(update_error_code(&ArmoryError::ShaMismatch), "update_refused");
        assert_eq!(update_error_code(&ArmoryError::Feed("down".into())), "update_failed");
    }

    #[test]
    fn a_problem_is_one_short_line() {
        assert_eq!(short_error("a\n  b\tc"), "a b c");
        let long = "x".repeat(MAX_ERROR_CHARS + 50);
        let s = short_error(&long);
        assert_eq!(s.chars().count(), MAX_ERROR_CHARS);
        assert!(s.ends_with("..."));
    }
}

/// How long the OS waits for the installer helper to say it is running before it gives up, starts its apps again and shows the
/// error instead of exiting (BOS-UPDATE-1).
pub const HELPER_START_TIMEOUT_SECS: u64 = 20;

/// BOS-P0-1: the helper that runs the installer is the OS's own program (`update_helper`, run from a copy in `<home>/staging`
/// with `--bos-os-update`); it replaced BOS-UPDATE-1's PowerShell one-liner and keeps its contract (ready file first, the
/// installer's exit code in `os-update.log`, BattalionOS started again whatever the installer did), and adds: the old OS tree
/// is ended before the installer runs, and a new version that does not start healthy is rolled back.
///
/// BOS-UPDATE-1: how the helper is started. Never DETACHED_PROCESS (a detached PowerShell ended before it ran a line, and a
/// helper must never lose its stdio handles to that again). CREATE_NO_WINDOW gives it a hidden console;
/// CREATE_NEW_PROCESS_GROUP keeps the OS's console signals off it; CREATE_BREAKAWAY_FROM_JOB lets it outlive the OS when the OS
/// was started inside a kill-on-close job (tried first, then without it when the job does not allow breakaway).
pub use battalion_host::win32::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS};
pub fn helper_flags(breakaway: bool) -> u32 {
    CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | if breakaway { CREATE_BREAKAWAY_FROM_JOB } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_normal_build_trusts_the_config_key_only() {
        // PHONE-PARITY-1: only a QA build (BOS_QA_OS_PUBKEY at build time) names another OS key; this one does not.
        if QA_OS_PUBKEY.is_none() && std::env::var_os("BATTALION_OS_UPDATE_PUBKEY").is_none() {
            assert_eq!(feed().map(|f| f.pubkey), feed_from(CONFIG, PLATFORM).map(|f| f.pubkey));
        }
    }

    #[test]
    fn the_feed_and_the_key_are_data_in_the_config() {
        let f = feed_from(CONFIG, PLATFORM).expect("tauri.conf.json names the feed and the key");
        assert_eq!(f.url, "https://github.com/SuperiorSoft-LLC/BattalionOS/releases/latest/download/latest.json");
        // The pinned key is key id 6F8ADF0B3874237E.
        use base64_text::decode;
        assert!(decode(&f.pubkey).contains("6F8ADF0B3874237E"));
    }

    #[test]
    fn the_prerelease_list_is_data_in_the_config() {
        assert_eq!(prerelease_list_from(CONFIG).as_deref(), Some("https://api.github.com/repos/SuperiorSoft-LLC/BattalionOS/releases?per_page=10"));
    }

    #[test]
    fn a_release_build_ignores_the_environment() {
        // Without the test feature there is no code that reads these variables.
        #[cfg(not(feature = "test-update"))]
        {
            std::env::set_var("BATTALION_OS_UPDATE_FEED", "file:///evil");
            assert_eq!(feed().unwrap().url, feed_from(CONFIG, PLATFORM).unwrap().url);
            std::env::remove_var("BATTALION_OS_UPDATE_FEED");
        }
    }

    #[test]
    fn the_helper_is_never_detached() {
        for b in [true, false] {
            assert_eq!(helper_flags(b) & DETACHED_PROCESS, 0, "a detached powershell runs nothing (BOS-UPDATE-1)");
            assert_ne!(helper_flags(b) & CREATE_NO_WINDOW, 0);
        }
        assert_ne!(helper_flags(true) & CREATE_BREAKAWAY_FROM_JOB, 0);
    }

    /// A tiny base64 reader for the test (the key is base64 of a text file).
    mod base64_text {
        pub fn decode(s: &str) -> String {
            let t = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
            for c in s.bytes().filter(|c| *c != b'=') {
                acc = acc << 6 | t.iter().position(|x| *x == c).unwrap() as u32;
                bits += 6;
                if bits >= 8 {
                    bits -= 8;
                    out.push((acc >> bits) as u8);
                    acc &= (1 << bits) - 1;
                }
            }
            String::from_utf8_lossy(&out).into_owned()
        }
    }
}
