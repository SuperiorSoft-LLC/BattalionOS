// SPDX-License-Identifier: MPL-2.0
//! UNIFY-7: ONE state machine for BattalionOS's own update, for every host (`docs/unify.md` 2.2 and 6). Before this the desktop
//! (`battalion-desktop` `osupdate.rs` + `commands.rs`, the MSI) and the phone (`battalion-android` `selfupdate.rs`, the APK) each
//! held their own state and answered the same four questions twice. Now:
//!
//! - the five commands (`os_update_state`, `_check`, `_set_channel`, `_install`, `_abort`) are rows of the shell table
//!   (`shell::cmds`), each checked with `authorize_os` (UR-5: the phone used `authorize_shell` only), and reach the host's updater
//!   through ONE seam, [`crate::shell::ShellHooks::os_update_call`]. A host without an updater of its own (a server: its image is
//!   its update) answers [`managed_state`] for state and check, a coded `not_available` for the rest: a defined answer, never
//!   "unknown command" (WEB-FIX-11 saw `os_update_state` fail on every load round);
//! - the state and its moves are [`OsUpdateState`]: idle -> staging (download, verify, stop the apps) -> handed over. A host
//!   only adds its install step ([`InstallStep`]): the desktop runs the MSI and ends ([`InstallStep::Exit`]), the phone hands
//!   the APK to Android's installer and waits ([`InstallStep::Pending`]); `os_update_abort` takes a pending hand-over back;
//! - the feed's platform keys are [`PLATFORM_KEYS`], read by [`platform_entry`] with the rule every released client has
//!   (`<key>-msi` first, then `<key>`). Keys are ADDITIVE (`docs/unify.md` 8.4): an old client reads the feed forever, so a
//!   writer never renames or drops the keys an old build reads.

use crate::armory::osupdate::OsUpdate;
use serde_json::{json, Value};

/// The commands of the OS update, in the shell table.
pub const STATE: &str = "os_update_state";
pub const CHECK: &str = "os_update_check";
pub const SET_CHANNEL: &str = "os_update_set_channel";
pub const INSTALL: &str = "os_update_install";
pub const ABORT: &str = "os_update_abort";
pub const COMMANDS: &[&str] = &[STATE, CHECK, SET_CHANNEL, INSTALL, ABORT];

/// The `platforms` keys of `latest.json`, one per OS build (`docs/unify.md` 2.2). Windows was the only one before UNIFY-7.
pub const PLATFORM_KEYS: &[&str] = &["windows-x86_64", "darwin-universal", "linux-x86_64", "android-aarch64"];

/// PEER-UPDATE-1: the `platforms` key of the server bundle (`packaging/server/make-bundle.sh`: bos-server, its web pages, its bundled
/// apps). Not `linux-x86_64`: that key is the Linux desktop's AppImage, which a server cannot run.
pub const SERVER_PLATFORM_KEY: &str = "linux-x86_64-server";

/// The `platforms` key this build reads; `None` where the OS never updates itself (iOS: App Store / TestFlight only).
pub fn this_platform() -> Option<&'static str> {
    if cfg!(target_os = "ios") {
        None
    } else if cfg!(bos_mobile) {
        // bos_mobile is android or ios (UNIFY-3); ios is answered above.
        Some("android-aarch64")
    } else if cfg!(target_os = "macos") {
        Some("darwin-universal")
    } else if cfg!(target_os = "linux") {
        Some("linux-x86_64")
    } else {
        Some("windows-x86_64")
    }
}

/// The entry of `platforms` for `key`: `<key>-msi` first (the Tauri updater's installer-named key), then `<key>`. This is the
/// rule every released Windows client has (0.2.21-dev.9 included); it must never change, or an old feed stops updating.
pub fn platform_entry<'a, T>(platforms: &'a std::collections::BTreeMap<String, T>, key: &str) -> Option<&'a T> {
    platforms.get(&format!("{key}-msi")).or_else(|| platforms.get(key))
}

/// What in a `latest.json` would stop an OLD client from updating (`docs/unify.md` 8.4). Every client since BOS-30 parses each
/// `platforms` entry with a required string `url` and `signature`: ONE entry without them (an APK entry with only a sha256)
/// fails the whole feed for every old build. And the Windows key must stay. Empty = the feed is safe to publish.
pub fn feed_compat_problems(latest: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if !latest.get("version").is_some_and(Value::is_string) {
        out.push("no string `version`".to_string());
    }
    let Some(platforms) = latest.get("platforms").and_then(Value::as_object) else {
        out.push("no `platforms` object".to_string());
        return out;
    };
    if !platforms.contains_key(PLATFORM_KEYS[0]) {
        out.push(format!("no `{}` entry: every released Windows client reads it", PLATFORM_KEYS[0]));
    }
    for (k, e) in platforms {
        for field in ["url", "signature"] {
            if !e.get(field).is_some_and(Value::is_string) {
                out.push(format!("platforms.{k} has no string `{field}`: an old client fails to read the whole feed"));
            }
        }
    }
    out
}

/// A parsed OS update call: one of the five commands, or the Armory app's `os_armory_os_*` form of the first four.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    State,
    Check,
    SetChannel(String),
    Install,
    Abort,
}

impl Op {
    pub fn parse(cmd: &str, args: &Value) -> Result<Op, String> {
        let channel = || {
            args.get("channel").and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("'{cmd}' needs a channel [bad_args]"))
        };
        Ok(match cmd {
            STATE | "os_armory_os_state" => Op::State,
            CHECK | "os_armory_os_check" => Op::Check,
            SET_CHANNEL | "os_armory_os_set_channel" => Op::SetChannel(channel()?),
            INSTALL | "os_armory_os_install" => Op::Install,
            ABORT => Op::Abort,
            _ => return Err(format!("'{cmd}' is not an OS update call")),
        })
    }
}

/// What a host's install step did with a staged (downloaded, verified) update.
#[derive(Clone, Debug, PartialEq)]
pub enum InstallStep {
    /// An installer outside this process took over and the OS ends now (the desktop's MSI helper).
    Exit,
    /// The shell hands this answer to the OS's own installer and reports back; until then the update is pending and
    /// `os_update_abort` takes it back (the phone: `{apk, sha256, version, installWaitMs}` for Android's PackageInstaller).
    Pending(Value),
}

/// The error codes an install ends with, so the shell tells the update's own outcome from an unreachable OS.
pub const UPDATE_REFUSED: &str = "update_refused";
pub const UPDATE_FAILED: &str = "update_failed";
/// The answer of an abort while the update is still downloading (nothing to take back yet).
pub const UPDATE_BUSY: &str = "update_busy";

/// The one OS-update state of a host. Every host moves it with the methods below and nothing else writes `installing` or
/// `pending`.
#[derive(Default, Debug)]
pub struct OsUpdateState {
    pub available: Option<OsUpdate>,
    /// An install is running (staging, or handed over): a second one is refused, a channel change too.
    pub installing: bool,
    /// The install was handed to an installer that answers later ([`InstallStep::Pending`]); `os_update_abort` may take it back.
    pub pending: bool,
    /// OS-LOCAL-CHANNEL-2: the installer signatures of offers this OS refused to install (a wrong signing key, a broken
    /// signature) since it started. A refused offer is cleared at once and a check never offers it again. OS-REFUSED-1: each
    /// refusal is also stored on disk (`Armory::os_refuse`); this list covers a store that could not be written.
    pub refused: Vec<String>,
    /// OS-LOCAL-CHANNEL-2: the last refusal, for the person: the version and the real reason.
    pub refused_note: Option<(String, String)>,
    /// OS-LOCAL-CHANNEL-2: what the last check could not read, in short words; `None` after a clean check.
    pub error: Option<String>,
    /// OS-LOCAL-CHANNEL-2: the channel the last check read, so a change of the effective channel is checked again.
    pub checked_channel: Option<String>,
}

impl OsUpdateState {
    /// idle -> staging: take the offer to install. Refused while an install runs or with nothing to install.
    pub fn begin_install(&mut self) -> Result<OsUpdate, String> {
        if self.installing {
            return Err("an update is already running".into());
        }
        let upd = self.available.clone().ok_or("there is no newer BattalionOS to install")?;
        self.installing = true;
        self.pending = false;
        Ok(upd)
    }

    /// staging -> idle: the download, the check or the stop of the apps failed; nothing was handed over. `refused`: the
    /// installer itself was refused (a wrong key, a broken signature): its offer goes and is never offered again.
    pub fn staging_failed(&mut self, upd: &OsUpdate, refused: Option<&str>) {
        self.installing = false;
        self.pending = false;
        if let Some(reason) = refused {
            if !self.refused.contains(&upd.signature) {
                self.refused.push(upd.signature.clone());
            }
            self.refused_note = Some((upd.version.clone(), reason.to_string()));
            if self.available.as_ref().is_some_and(|a| a.signature == upd.signature) {
                self.available = None;
            }
        }
    }

    /// staging -> handed over. `Exit`: the OS ends, the state with it. `Pending`: wait for the installer's answer.
    pub fn handed_over(&mut self, step: &InstallStep) {
        self.pending = matches!(step, InstallStep::Pending(_));
    }

    /// The hand-over could not start (the installer helper did not run): back to idle; the offer stays.
    pub fn hand_over_failed(&mut self) {
        self.installing = false;
        self.pending = false;
    }

    /// handed over -> idle: the OS's installer did not install it (cancelled, refused, no permission). `Ok(true)`: taken back,
    /// the caller starts the apps again and drops the staged file. `Ok(false)`: nothing to take back. An abort while the update
    /// still downloads is refused: the apps may not have stopped yet and the download still runs.
    pub fn abort(&mut self) -> Result<bool, String> {
        if !self.installing {
            return Ok(false);
        }
        if !self.pending {
            return Err(format!("the update is still being prepared; it cannot be taken back now [{UPDATE_BUSY}]"));
        }
        self.installing = false;
        self.pending = false;
        Ok(true)
    }

    /// A check of `channel` answered. `Ok((offer, problems))`: the offer (minus one refused before) replaces what was known,
    /// `problems` (what a local channel passed over) become the error. `Err`: what was known stays, unless it was another
    /// channel's offer.
    pub fn checked(&mut self, channel: &str, read: Result<(Option<OsUpdate>, Vec<String>), String>) {
        match read {
            Ok((found, problems)) => {
                self.available = found.filter(|u| !self.refused.contains(&u.signature));
                self.error = if problems.is_empty() { None } else { Some(short_error(&problems.join("; "))) };
            }
            Err(e) => {
                self.error = Some(short_error(&format!("Could not check for updates: {e}")));
                if self.checked_channel.as_deref() != Some(channel) {
                    self.available = None;
                }
            }
        }
        self.checked_channel = Some(channel.to_string());
    }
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

/// OS-LOCAL-CHANNEL-2: the stable code a failed OS update ends with. [`UPDATE_REFUSED`]: the installer was refused (its
/// signature, its key, its hash), so the offer is dropped; [`UPDATE_FAILED`]: anything else (a download, an app that would not
/// stop). Either is the update's outcome, never a sign that the caller cannot reach the OS.
pub fn update_error_code(e: &crate::armory::ArmoryError) -> &'static str {
    use crate::armory::ArmoryError as E;
    match e {
        E::BadSignature(_) | E::ShaMismatch | E::KeyChanged => UPDATE_REFUSED,
        _ => UPDATE_FAILED,
    }
}

/// What a host knows besides the state, for [`state_json`].
pub struct StateView<'a> {
    pub current: &'a str,
    pub busy: Value,
    pub running: Value,
    /// The channel and the channels offered; `None` on a host with one feed (the phone).
    pub channels: Option<(String, Vec<&'static str>)>,
    /// Extra fields of this host (the phone's `confirmNote`).
    pub extra: Option<Value>,
}

/// The ONE answer shape of `os_update_state` (and of every command that answers the state): the version, a newer one if the
/// last check found it, whether an install runs, what the confirm names, the channel, the last check's error and refusal.
pub fn state_json(s: &OsUpdateState, v: StateView<'_>) -> Value {
    let mut out = json!({
        "current": v.current,
        "available": s.available.as_ref().map(|u| json!({"version": u.version, "notes": u.notes})),
        "installing": s.installing,
        "busy": v.busy,
        "running": v.running,
        "error": s.error,
        "refused": s.refused_note.as_ref().map(|(version, reason)| json!({"version": version, "reason": reason})),
    });
    if let Some((channel, channels)) = v.channels {
        out["channel"] = json!(channel);
        out["channels"] = json!(channels);
    }
    if let Some(Value::Object(extra)) = v.extra {
        for (k, x) in extra {
            out[k] = x;
        }
    }
    out
}

/// Why a host without an updater of its own does not update itself (a server: the image tag).
pub const MANAGED_NOTE: &str = "This BattalionOS updates with its server image; there is no update to install from here.";

/// The answer of `os_update_state` / `os_update_check` on a host without an updater of its own: nothing available, nothing
/// running, `managed: "image"`.
pub fn managed_state() -> Value {
    json!({"current": Value::Null, "available": Value::Null, "installing": false, "busy": [], "running": [], "error": Value::Null,
        "refused": Value::Null, "channels": [], "managed": "image", "note": MANAGED_NOTE})
}

/// The answer of the other commands on such a host: a coded refusal.
pub fn managed_refusal(cmd: &str) -> String {
    format!("'{cmd}': {MANAGED_NOTE} [not_available]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn upd(v: &str, sig: &str) -> OsUpdate {
        OsUpdate { version: v.into(), signature: sig.into(), ..Default::default() }
    }

    #[test]
    fn platform_keys_and_the_old_lookup_rule() {
        assert_eq!(PLATFORM_KEYS[0], "windows-x86_64", "the key every released Windows client reads stays first and unchanged");
        let mut p = BTreeMap::new();
        p.insert("windows-x86_64".to_string(), 1);
        assert_eq!(platform_entry(&p, "windows-x86_64"), Some(&1));
        p.insert("windows-x86_64-msi".to_string(), 2);
        assert_eq!(platform_entry(&p, "windows-x86_64"), Some(&2), "<key>-msi first, as 0.2.21-dev.9 reads it");
        p.insert("linux-x86_64".to_string(), 3);
        assert_eq!(platform_entry(&p, "linux-x86_64"), Some(&3));
        assert_eq!(platform_entry(&p, "darwin-universal"), None);
        assert!(cfg!(target_os = "ios") || this_platform().is_some_and(|k| PLATFORM_KEYS.contains(&k)));
    }

    #[test]
    fn op_parses_every_command_and_the_armory_form() {
        for c in COMMANDS {
            assert!(Op::parse(c, &json!({"channel": "stable"})).is_ok(), "{c}");
        }
        assert_eq!(Op::parse("os_armory_os_install", &json!({})), Ok(Op::Install));
        assert_eq!(Op::parse(SET_CHANNEL, &json!({"channel": "prerelease"})), Ok(Op::SetChannel("prerelease".into())));
        assert!(Op::parse(SET_CHANNEL, &json!({})).unwrap_err().ends_with("[bad_args]"));
        assert!(Op::parse("os_exit", &json!({})).is_err());
    }

    #[test]
    fn install_moves_idle_staging_handed_over_and_back() {
        let mut s = OsUpdateState::default();
        assert_eq!(s.begin_install().unwrap_err(), "there is no newer BattalionOS to install");
        s.available = Some(upd("1.1.0", "sig"));
        let u = s.begin_install().unwrap();
        assert!(s.installing);
        assert_eq!(s.begin_install().unwrap_err(), "an update is already running");
        // An abort while staging is refused: the download still runs, the apps may still run.
        assert!(s.abort().unwrap_err().ends_with("[update_busy]"));
        assert!(s.installing);
        // Pending hand-over (the phone): the abort takes it back, the offer stays.
        s.handed_over(&InstallStep::Pending(json!({"apk": "x"})));
        assert!(s.pending && s.installing);
        assert_eq!(s.abort(), Ok(true));
        assert!(!s.installing && !s.pending);
        assert_eq!(s.available.as_ref(), Some(&u));
        assert_eq!(s.abort(), Ok(false), "nothing to take back");
        // Exit hand-over (the desktop): no pending, the OS ends.
        s.begin_install().unwrap();
        s.handed_over(&InstallStep::Exit);
        assert!(s.installing && !s.pending);
        s.hand_over_failed();
        assert!(!s.installing);
    }

    #[test]
    fn a_refused_installer_is_dropped_and_never_offered_again() {
        let mut s = OsUpdateState { available: Some(upd("1.1.0", "bad")), ..Default::default() };
        let u = s.begin_install().unwrap();
        s.staging_failed(&u, Some("wrong key"));
        assert!(!s.installing && s.available.is_none());
        assert_eq!(s.refused_note, Some(("1.1.0".into(), "wrong key".into())));
        s.checked("stable", Ok((Some(upd("1.1.0", "bad")), vec![])));
        assert!(s.available.is_none(), "the refused build is not offered again");
        s.checked("stable", Ok((Some(upd("1.2.0", "good")), vec![])));
        assert_eq!(s.available.as_ref().map(|u| u.version.as_str()), Some("1.2.0"));
        // A plain failure (offline download) keeps the offer.
        let u = s.begin_install().unwrap();
        s.staging_failed(&u, None);
        assert!(!s.installing && s.available.is_some());
    }

    #[test]
    fn a_failed_check_keeps_this_channels_offer_only() {
        let mut s = OsUpdateState::default();
        s.checked("stable", Ok((Some(upd("1.1.0", "a")), vec![])));
        s.checked("stable", Err("offline".into()));
        assert!(s.available.is_some() && s.error.as_deref().unwrap().contains("offline"));
        s.checked("prerelease", Err("offline".into()));
        assert!(s.available.is_none(), "another channel's offer is not this channel's");
        s.checked("prerelease", Ok((None, vec!["a bad feed".into()])));
        assert_eq!(s.error.as_deref(), Some("a bad feed"));
    }

    #[test]
    fn one_state_shape_and_the_managed_answer() {
        let s = OsUpdateState { available: Some(upd("1.1.0", "a")), ..Default::default() };
        let v = state_json(&s, StateView { current: "1.0.0", busy: json!([]), running: json!(["x"]), channels: Some(("stable".into(), vec!["stable", "prerelease"])), extra: None });
        assert_eq!(v["current"], "1.0.0");
        assert_eq!(v["available"]["version"], "1.1.0");
        assert_eq!(v["channel"], "stable");
        let p = state_json(&s, StateView { current: "1.0.0", busy: json!([]), running: json!([]), channels: None, extra: Some(json!({"confirmNote": "n"})) });
        assert!(p.get("channel").is_none());
        assert_eq!(p["confirmNote"], "n");
        let m = managed_state();
        assert_eq!(m["managed"], "image");
        assert_eq!(m["installing"], false);
        assert!(managed_refusal(INSTALL).ends_with("[not_available]"));
    }
}
