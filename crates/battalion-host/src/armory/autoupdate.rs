// SPDX-License-Identifier: MPL-2.0
//! AUTO-UPDATE-1: "Install updates automatically" (Settings > Updates, per device) for the OS and for apps.
//!
//! The person's choice is one file, `<home>/auto-update.json` ([`AutoUpdate`]). This module holds only the policy and the pure
//! decision ([`os_decision`]); the desktop host runs the loop (check, download + verify, hand over to the BOS-P0-1 update
//! helper) and the phone's "Update PC now" arrives as a request of kind [`KIND_OS_UPDATE`] over the one approval seam
//! ([`super::pcrepo::approvals`]); an approved one runs the same install path as the timer does.
//!
//! Defaults: apps on. The OS on, except on Android (its own installer needs a tap: the build is queued and one notice is
//! shown) and except in a home that is not the real product home (a sandbox or a test home never installs a build by itself:
//! OS-TEST-ISOLATION-1). Guards, in the order [`os_decision`] checks them: the build must be newer than the running one
//! (never a downgrade), must not be one this device refused, a sandbox home needs the test installer stand-in (never a real
//! msiexec), and quiet hours / "when idle" hold an install until the window passes.

use super::osupdate::OsUpdate;
use super::pcrepo::approvals::{args_hash, ApprovalRequest};
use std::result::Result;
use super::*;

pub const FILE: &str = "auto-update.json";

/// The approval-seam request kind of "Update PC now" (gated like any non-install request: "Approve app requests from this phone").
pub const KIND_OS_UPDATE: &str = "os.update";
/// The app id the request carries (not an app id: it is never passed to an app command).
pub const OS_ROW: &str = "battalionos";
/// The longest hour value (0..=23); anything else is dropped on read.
const HOURS_PER_DAY: u8 = 24;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoUpdate {
    /// Install a newer signed OS build by itself (desktop: the update helper; phone: queued with one notice).
    pub os: bool,
    /// Update installed apps by itself, in place, data kept.
    pub apps: bool,
    /// Quiet hours, local time: from this hour (0..=23) ...
    pub quiet_start: Option<u8>,
    /// ... until this hour (0..=23, exclusive). Start > end wraps over midnight; start == end holds all day.
    pub quiet_end: Option<u8>,
    /// Only when the person has not touched the machine for [`IDLE_AFTER_SECS`].
    pub idle_only: bool,
}

/// "When idle" means no keyboard or mouse input for this long (seconds).
pub const IDLE_AFTER_SECS: u64 = 5 * 60;

impl AutoUpdate {
    /// The defaults of a home: apps on; the OS on only on a desktop in the real product home.
    pub fn defaults_for(real_home: bool) -> AutoUpdate {
        AutoUpdate { os: real_home && cfg!(not(target_os = "android")), apps: true, quiet_start: None, quiet_end: None, idle_only: false }
    }

    fn clean(mut self) -> AutoUpdate {
        if self.quiet_start.is_some_and(|h| h >= HOURS_PER_DAY) || self.quiet_end.is_some_and(|h| h >= HOURS_PER_DAY) || self.quiet_start.is_some() != self.quiet_end.is_some() {
            self.quiet_start = None;
            self.quiet_end = None;
        }
        self
    }

    /// Is `hour` (local, 0..=23) inside the quiet hours?
    pub fn is_quiet(&self, hour: u8) -> bool {
        match (self.quiet_start, self.quiet_end) {
            (Some(s), Some(e)) if s == e => true,
            (Some(s), Some(e)) if s < e => hour >= s && hour < e,
            (Some(s), Some(e)) => hour >= s || hour < e,
            _ => false,
        }
    }
}

impl Default for AutoUpdate {
    fn default() -> AutoUpdate {
        AutoUpdate::defaults_for(true)
    }
}

/// Why an automatic OS install did not run now. Everything but [`Hold::Off`] is a real answer the status shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Hold {
    /// The setting is off.
    Off,
    /// The offered build is not newer than the running one: never a downgrade.
    NotNewer,
    /// This device refused that exact build before (a wrong key, a broken signature): it is remembered.
    Refused,
    /// This home is not the real product home and no test installer stands in for msiexec.
    Sandbox,
    /// Quiet hours.
    QuietHours,
    /// "When idle" is on and the person is at the machine.
    NotIdle,
    /// Android: the system installer needs a tap; the build is queued and one notice shown.
    NeedsTap,
}

/// What the loop knows when it asks whether to install the offered OS build now.
pub struct OsContext<'a> {
    pub current: &'a str,
    pub offer: &'a OsUpdate,
    /// The builds this device refused (installer signatures, in memory and on disk).
    pub refused: &'a [String],
    /// This home is the real product home.
    pub real_home: bool,
    /// A test installer stands in for msiexec (`BATTALION_OS_UPDATE_INSTALLER`, test builds only).
    pub installer_stand_in: bool,
    /// Local hour, 0..=23.
    pub hour: u8,
    /// No input for [`IDLE_AFTER_SECS`].
    pub idle: bool,
    pub android: bool,
}

/// May the offered OS build be installed by itself now? `Ok(())` = yes; `Err(hold)` = not now and why.
pub fn os_decision(auto: &AutoUpdate, c: &OsContext) -> Result<(), Hold> {
    if !auto.os {
        return Err(Hold::Off);
    }
    if !super::net::os_newer(&c.offer.version, c.current).unwrap_or(false) {
        return Err(Hold::NotNewer);
    }
    if c.refused.contains(&c.offer.signature) {
        return Err(Hold::Refused);
    }
    if !c.real_home && !c.installer_stand_in {
        return Err(Hold::Sandbox);
    }
    if auto.is_quiet(c.hour) {
        return Err(Hold::QuietHours);
    }
    if auto.idle_only && !c.idle {
        return Err(Hold::NotIdle);
    }
    if c.android {
        return Err(Hold::NeedsTap);
    }
    Ok(())
}

/// AUTO-UPDATE-LIVE-1: how long the desktop loop waits before its next check + automatic pass: `local_ms` (the
/// `osLocalCheckMs` setting) on the `local` channel, the daily `default_secs` on any other channel or when the setting is 0.
pub fn check_every_secs(channel: &str, local_ms: u64, default_secs: u64) -> u64 {
    if channel == super::osupdate::OS_LOCAL_CHANNEL && local_ms > 0 {
        (local_ms / 1000).max(1)
    } else {
        default_secs
    }
}

/// AUTO-UPDATE-LIVE-1: the line `os-update.log` gets for one automatic pass's OS decision (one per pass, so a build that does
/// not install says why). `offer` = the offered version, if any.
pub fn decision_line(current: &str, channel: &str, offer: Option<&str>, d: &Result<(), Hold>, by: &str) -> String {
    match (offer, d) {
        (None, _) => format!("auto ({by}): channel {channel}: nothing newer than {current}"),
        (Some(v), Ok(())) => format!("auto ({by}): channel {channel}: installing {current} -> {v}"),
        (Some(v), Err(h)) => format!("auto ({by}): channel {channel}: {v} waits ({h:?}), running {current}"),
    }
}

/// May apps be updated by themselves now? (Quiet hours and "when idle" apply to apps too.)
pub fn apps_decision(auto: &AutoUpdate, hour: u8, idle: bool) -> Result<(), Hold> {
    if !auto.apps {
        return Err(Hold::Off);
    }
    if auto.is_quiet(hour) {
        return Err(Hold::QuietHours);
    }
    if auto.idle_only && !idle {
        return Err(Hold::NotIdle);
    }
    Ok(())
}

/// The request id of "Update PC now" for one build: one per version, so a second offer of it replaces the first.
pub fn os_update_rid(version: &str) -> String {
    format!("osupdate-{}", super::net::safe_name(version))
}

/// The phone's "Update PC now" prompt for the offered build, as the one approval seam carries it: `version` the build, `args` what
/// the sheet shows (the build and the version it replaces), `sha256` the hash of exactly that ([`args_hash`]), so the phone
/// signs the build it saw and a changed offer needs a new request.
pub fn os_update_request(offer: &OsUpdate, current: &str, now: u64) -> ApprovalRequest {
    let args = serde_json::json!({"from": current, "to": offer.version, "build": super::osupdate::os_build_id(offer)});
    ApprovalRequest {
        rid: os_update_rid(&offer.version),
        app_id: OS_ROW.into(),
        name: "BattalionOS".into(),
        agent: "BattalionOS".into(),
        version: offer.version.clone(),
        kind: KIND_OS_UPDATE.into(),
        sha256: args_hash(KIND_OS_UPDATE, OS_ROW, &offer.version, Some(&args), None, None),
        at: now,
        title: format!("Update PC to {}", offer.version),
        args: Some(args),
        ..Default::default()
    }
}

/// Is `paths` the real product home (the one a start without `BATTALION_HOME` uses)? A sandbox or test home is not.
pub fn is_real_home(paths: &Paths) -> bool {
    let norm = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    Paths::default_home().is_some_and(|d| norm(d.root()) == norm(paths.root()))
}

impl Armory {
    fn auto_update_path(&self) -> std::path::PathBuf {
        self.paths.root().join(FILE)
    }

    /// The person's choice for this device (the defaults of this home when none was stored, or the file does not read).
    pub fn auto_update(&self) -> AutoUpdate {
        match crate::store::read_json::<AutoUpdate>(&self.auto_update_path()) {
            Ok(Some(a)) => a.clean(),
            _ => AutoUpdate::defaults_for(is_real_home(&self.paths)),
        }
    }

    pub fn set_auto_update(&self, a: AutoUpdate) -> std::io::Result<AutoUpdate> {
        let a = a.clean();
        crate::store::write_json(&self.auto_update_path(), &a)?;
        Ok(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(version: &str, sig: &str) -> OsUpdate {
        OsUpdate { version: version.into(), signature: sig.into(), ..Default::default() }
    }
    fn ctx<'a>(offer: &'a OsUpdate, refused: &'a [String]) -> OsContext<'a> {
        OsContext { current: "0.2.20", offer, refused, real_home: true, installer_stand_in: false, hour: 12, idle: true, android: false }
    }
    fn on() -> AutoUpdate {
        AutoUpdate { os: true, apps: true, ..Default::default() }
    }

    #[test]
    fn a_newer_build_installs_when_nothing_holds_it() {
        let o = offer("0.2.21", "s");
        assert_eq!(os_decision(&on(), &ctx(&o, &[])), Ok(()));
    }

    #[test]
    fn the_setting_off_holds_everything() {
        let o = offer("0.2.21", "s");
        assert_eq!(os_decision(&AutoUpdate { os: false, ..on() }, &ctx(&o, &[])), Err(Hold::Off));
    }

    #[test]
    fn never_a_downgrade_or_the_same_build() {
        for v in ["0.2.20", "0.2.19", "0.1.99"] {
            let o = offer(v, "s");
            assert_eq!(os_decision(&on(), &ctx(&o, &[])), Err(Hold::NotNewer), "{v}");
        }
    }

    #[test]
    fn a_refused_build_is_remembered() {
        let o = offer("0.2.21", "bad-sig");
        assert_eq!(os_decision(&on(), &ctx(&o, &["bad-sig".to_string()])), Err(Hold::Refused));
    }

    #[test]
    fn a_sandbox_home_never_runs_the_real_installer() {
        let o = offer("0.2.21", "s");
        let mut c = ctx(&o, &[]);
        c.real_home = false;
        assert_eq!(os_decision(&on(), &c), Err(Hold::Sandbox));
        c.installer_stand_in = true;
        assert_eq!(os_decision(&on(), &c), Ok(()));
    }

    #[test]
    fn quiet_hours_wrap_over_midnight() {
        let a = AutoUpdate { quiet_start: Some(22), quiet_end: Some(7), ..on() };
        assert!(a.is_quiet(23) && a.is_quiet(0) && a.is_quiet(6));
        assert!(!a.is_quiet(7) && !a.is_quiet(12) && !a.is_quiet(21));
        let day = AutoUpdate { quiet_start: Some(9), quiet_end: Some(17), ..on() };
        assert!(day.is_quiet(9) && day.is_quiet(16) && !day.is_quiet(17) && !day.is_quiet(8));
        let o = offer("0.2.21", "s");
        let mut c = ctx(&o, &[]);
        c.hour = 23;
        assert_eq!(os_decision(&a, &c), Err(Hold::QuietHours));
        assert_eq!(apps_decision(&a, 23, true), Err(Hold::QuietHours));
        assert_eq!(apps_decision(&a, 12, true), Ok(()));
    }

    #[test]
    fn when_idle_waits_for_the_person_to_step_away() {
        let a = AutoUpdate { idle_only: true, ..on() };
        let o = offer("0.2.21", "s");
        let mut c = ctx(&o, &[]);
        c.idle = false;
        assert_eq!(os_decision(&a, &c), Err(Hold::NotIdle));
        assert_eq!(apps_decision(&a, 12, false), Err(Hold::NotIdle));
        c.idle = true;
        assert_eq!(os_decision(&a, &c), Ok(()));
    }

    #[test]
    fn android_queues_the_os_build_for_a_tap_but_apps_go_silently() {
        let o = offer("0.2.21", "s");
        let mut c = ctx(&o, &[]);
        c.android = true;
        assert_eq!(os_decision(&on(), &c), Err(Hold::NeedsTap));
        assert_eq!(apps_decision(&on(), 12, true), Ok(()));
    }

    #[test]
    fn a_half_set_or_out_of_range_quiet_window_is_dropped() {
        let a = AutoUpdate { quiet_start: Some(22), quiet_end: None, ..on() }.clean();
        assert_eq!((a.quiet_start, a.quiet_end), (None, None));
        let b = AutoUpdate { quiet_start: Some(25), quiet_end: Some(3), ..on() }.clean();
        assert_eq!((b.quiet_start, b.quiet_end), (None, None));
    }

    #[test]
    fn the_real_home_defaults_install_unattended_with_no_hold() {
        // AUTO-UPDATE-LIVE-1: no stored file on the owner's PC = install by itself, at any hour, at the keyboard or away.
        let d = AutoUpdate::defaults_for(true);
        assert!(d.os && d.apps && !d.idle_only && d.quiet_start.is_none() && d.quiet_end.is_none());
        let o = offer("0.2.21", "s");
        for (hour, idle) in [(3, false), (12, false), (23, true)] {
            let mut c = ctx(&o, &[]);
            c.hour = hour;
            c.idle = idle;
            assert_eq!(os_decision(&d, &c), Ok(()), "hour {hour} idle {idle}");
        }
    }

    #[test]
    fn the_local_channel_checks_every_quarter_hour_the_others_daily() {
        assert_eq!(check_every_secs("local", 15 * 60_000, 86_400), 900);
        assert_eq!(check_every_secs("local", 0, 86_400), 86_400, "0 = daily");
        assert_eq!(check_every_secs("stable", 15 * 60_000, 86_400), 86_400);
        assert_eq!(check_every_secs("prerelease", 15 * 60_000, 86_400), 86_400);
        assert_eq!(crate::armory::Settings::default().os_local_check_ms, 15 * 60_000);
    }

    #[test]
    fn every_decision_has_a_log_line() {
        assert_eq!(decision_line("0.2.20-dev.5", "local", None, &Err(Hold::NotNewer), "timer"), "auto (timer): channel local: nothing newer than 0.2.20-dev.5");
        assert_eq!(decision_line("0.2.20-dev.5", "local", Some("0.2.20-dev.7"), &Ok(()), "timer"), "auto (timer): channel local: installing 0.2.20-dev.5 -> 0.2.20-dev.7");
        assert_eq!(
            decision_line("0.2.20-dev.5", "local", Some("0.2.20-dev.7"), &Err(Hold::QuietHours), "sources"),
            "auto (sources): channel local: 0.2.20-dev.7 waits (QuietHours), running 0.2.20-dev.5"
        );
    }

    #[test]
    fn a_sandbox_home_defaults_the_os_off_and_apps_on() {
        let d = AutoUpdate::defaults_for(false);
        assert!(!d.os && d.apps);
    }

    #[test]
    fn the_phone_request_shows_what_it_hashes() {
        let r = os_update_request(&offer("0.2.21", "s"), "0.2.20", 5);
        assert!(r.shows_what_it_hashes(), "the phone refuses to sign a request whose hash is not of what it shows");
        assert_eq!((r.kind.as_str(), r.app_id.as_str(), r.rid.as_str()), (KIND_OS_UPDATE, OS_ROW, "osupdate-0.2.21"));
        let mut forged = r.clone();
        forged.version = "0.2.22".into();
        assert!(!forged.shows_what_it_hashes());
    }

    #[test]
    fn the_request_id_is_one_per_version() {
        assert_eq!(os_update_rid("0.2.21-dev.3"), "osupdate-0.2.21_dev.3");
    }
}
