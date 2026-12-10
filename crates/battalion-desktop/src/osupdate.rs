// SPDX-License-Identifier: MPL-2.0
//! BOS-30: where the OS looks for a newer BattalionOS, and how it hands over to the installer. The pure parts (config, the
//! installer script, the check state) need no GUI; the commands that use them are in `commands.rs`.
//!
//! The feed address and the key are data in `tauri.conf.json` (`plugins.updater.endpoints`, `plugins.updater.pubkey`). Only a
//! test build (cargo feature `test-update`) lets `BATTALION_OS_UPDATE_FEED` and `BATTALION_OS_UPDATE_PUBKEY` replace them: a
//! release build has no such door, so no environment variable can point the OS at another feed or another key.

use battalion_host::armory::osupdate::{OsFeed, OsUpdate};
use serde_json::Value;

const CONFIG: &str = include_str!("../tauri.conf.json");

/// The platform entry of `latest.json` this build reads.
pub const PLATFORM: &str = "windows-x86_64";
/// UPDATE-CHANNELS-2: how often the OS checks its feed (and when the Armory opens): `os.json` -> `"osUpdate":
/// {"checkEveryMinutes": N}`, default this many minutes (the phone's `checkEveryMinutes` too).
pub const CHECK_EVERY_MINUTES: u64 = 240;

/// The check interval in seconds from `os.json` (missing, 0 or unreadable: [`CHECK_EVERY_MINUTES`]).
pub fn check_every_secs(os_json: &std::path::Path) -> u64 {
    std::fs::read_to_string(os_json)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("osUpdate")?.get("checkEveryMinutes")?.as_u64())
        .filter(|&n| n > 0)
        .unwrap_or(CHECK_EVERY_MINUTES)
        * 60
}
/// The id the Armory row and its progress report use. Not an app id: it is never passed to an app command.
pub const OS_ROW: &str = "battalionos";

pub fn feed_from(config: &str, platform: &str) -> Option<OsFeed> {
    let v: Value = serde_json::from_str(config).ok()?;
    let u = v.get("plugins")?.get("updater")?;
    let url = u.get("endpoints")?.as_array()?.first()?.as_str()?.to_string();
    let pubkey = u.get("pubkey")?.as_str()?.to_string();
    Some(OsFeed { url, pubkey, platform: platform.into() })
}

/// The feed this build uses.
pub fn feed() -> Option<OsFeed> {
    #[allow(unused_mut)]
    let mut f = feed_from(CONFIG, PLATFORM)?;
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

/// What the Armory shows about the OS.
#[derive(Default)]
pub struct OsUpdateState {
    pub available: Option<OsUpdate>,
    /// An install is running: a second one is refused.
    pub installing: bool,
    /// OS-LOCAL-CHANNEL-2: the installer signatures of offers this OS refused to install (a wrong signing key, a broken
    /// signature) since it started. A refused offer is cleared at once and a check never offers it again; the local channel
    /// offers the next newest valid build instead. OS-REFUSED-1: each refusal is also stored in `<home>/os-update-refused.json`
    /// (`Armory::os_refuse`), so it holds after a restart too; this list covers a store that could not be written.
    pub refused: Vec<String>,
    /// OS-LOCAL-CHANNEL-2: the last refusal, for the person: the version and the real reason.
    pub refused_note: Option<(String, String)>,
    /// OS-LOCAL-CHANNEL-2: what the last check could not read, in short words (a refused feed url, a broken or unreachable
    /// feed); `None` after a clean check.
    pub error: Option<String>,
    /// OS-LOCAL-CHANNEL-2: the channel the last check read, so a change of the effective channel (the last local repo removed)
    /// is checked again.
    pub checked_channel: Option<String>,
    /// UPDATE-CHANNELS-2: a check is reading the feeds now (the OS row says "Checking...").
    pub checking: bool,
    /// UPDATE-CHANNELS-2: when the last check ended (ms since the epoch), answered or not ("Last checked ...").
    pub last_checked_ms: Option<u64>,
}

/// UPDATE-CHANNELS-2: now, in ms since the epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// OS-LOCAL-CHANNEL-2: the longest problem text the OS row shows (the full text goes to the log).
pub const MAX_ERROR_CHARS: usize = 400;

/// OS-LOCAL-CHANNEL-2: a check's problem text as the OS row shows it: one line, at most [`MAX_ERROR_CHARS`] characters.
pub fn short_error(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= MAX_ERROR_CHARS {
        return one;
    }
    let mut cut: String = one.chars().take(MAX_ERROR_CHARS - 3).collect();
    cut.push_str("...");
    cut
}

/// OS-LOCAL-CHANNEL-2: the stable code a failed OS update ends with. `update_refused`: the installer was refused (its signature,
/// its key, its hash), so the offer is dropped; `update_failed`: anything else the update met (a download, an app that would not
/// stop). Either is the update's outcome, never a sign that the caller (the Armory app) cannot reach the OS.
pub fn update_error_code(e: &battalion_host::armory::ArmoryError) -> &'static str {
    use battalion_host::armory::ArmoryError as E;
    match e {
        E::BadSignature(_) | E::ShaMismatch | E::KeyChanged => "update_refused",
        _ => "update_failed",
    }
}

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
    fn the_feed_and_the_key_are_data_in_the_config() {
        let f = feed_from(CONFIG, PLATFORM).expect("tauri.conf.json names the feed and the key");
        assert_eq!(f.url, "https://github.com/SuperiorSoft-LLC/BattalionOS/releases/latest/download/latest.json");
        // The pinned key is key id 6F8ADF0B3874237E.
        use base64_text::decode;
        assert!(decode(&f.pubkey).contains("6F8ADF0B3874237E"));
    }

    #[test]
    fn the_check_interval_is_a_setting_of_four_hours_by_default() {
        let d = tempfile::Builder::new().prefix("bos-uc2-every-").tempdir().unwrap();
        let f = d.path().join("os.json");
        assert_eq!(check_every_secs(&f), 4 * 60 * 60);
        std::fs::write(&f, r#"{"osUpdate":{"checkEveryMinutes":30}}"#).unwrap();
        assert_eq!(check_every_secs(&f), 30 * 60);
        std::fs::write(&f, r#"{"osUpdate":{"checkEveryMinutes":0}}"#).unwrap();
        assert_eq!(check_every_secs(&f), 4 * 60 * 60);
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
