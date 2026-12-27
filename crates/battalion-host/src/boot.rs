// SPDX-License-Identifier: MPL-2.0
//! BOS-P0-1: the OS's own start, made recoverable without a reinstall.
//!
//! - `launch` in os.json: the knobs of the start (hand-off wait, safe mode threshold, update health wait), each with a
//!   default and, where it makes sense, an off value.
//! - `<home>/boot.json`: the startup crash guard. Every start of the OS (the first instance only, never a hand-off) counts
//!   one failed start before anything else runs; reaching "healthy" (the OS window's page loaded and the OS ran on for
//!   `healthyAfterMs`) or a clean Exit sets the count back to 0. A start that finds `safeModeAfter` failed starts in a row
//!   boots in safe mode: no app is started by the OS on its own and the app last installed or updated is held (turned off)
//!   for that run. The record also names the pid of the run, which the OS update helper reads to know the new version came
//!   up healthy.
//!
//! Knows no app by name: the held app comes from the journal.

use crate::{journal::Journal, paths::Paths, store};
use serde::{Deserialize, Serialize};

/// `launch` in os.json.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LaunchSettings {
    /// A second start hands its command line to the running OS and waits this long for it to show a working window; then it
    /// ends the stale OS (its own program only) and starts fresh. 0 = never take over (the second start just ends, as before).
    pub handoff_timeout_ms: u64,
    /// The running OS said it is alive and is building its window again: the second start waits this much longer.
    pub handoff_rebuild_ms: u64,
    /// After a takeover kill: how long to wait for the old tree to be gone.
    pub takeover_wait_ms: u64,
    /// Failed starts in a row before the next start boots in safe mode. 0 = never safe mode.
    pub safe_mode_after: u32,
    /// How long the OS must run after its window's page loaded to count as a healthy start.
    pub healthy_after_ms: u64,
    /// OS update helper: how long it waits for the old OS to end on its own before it ends its tree.
    pub update_wait_os_ms: u64,
    /// OS update helper: how long the new version has to start healthy before the update is rolled back.
    pub update_health_ms: u64,
    /// APPS-COME-BACK-1: the apps that were running when the last run ended without its Exit (killed, crashed, rolled back by
    /// the update helper) are started again at this start. false = only the apps an OS update stopped. Default: on, off on a
    /// phone (the system ends the OS there all the time, and its apps are pages).
    pub resume_after_kill: bool,
    /// How many times the start tries to bring back each app that has to run again.
    pub resume_tries: u32,
    /// The wait between two of those tries.
    pub resume_retry_ms: u64,
}

impl Default for LaunchSettings {
    fn default() -> LaunchSettings {
        LaunchSettings {
            handoff_timeout_ms: 5_000,
            handoff_rebuild_ms: 20_000,
            takeover_wait_ms: 10_000,
            safe_mode_after: 2,
            healthy_after_ms: 10_000,
            update_wait_os_ms: 60_000,
            update_health_ms: 120_000,
            resume_after_kill: cfg!(not(bos_mobile)),
            resume_tries: 4,
            resume_retry_ms: 5_000,
        }
    }
}

impl LaunchSettings {
    pub fn load(paths: &Paths) -> LaunchSettings {
        battalion_app_api::settings::section(&paths.os_json(), "launch")
    }
}

/// `<home>/boot.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BootRecord {
    /// Starts in a row that did not reach healthy or a clean Exit (this run included while it is not healthy yet).
    pub failures: u32,
    /// The run this record is about: pid and start time token (`process::start_token_of`).
    pub pid: u32,
    pub start: String,
    pub version: String,
    pub healthy: bool,
    pub safe_mode: bool,
    /// The app safe mode held for this run, if any.
    pub held: Option<String>,
}

/// What this start does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootPlan {
    pub safe_mode: bool,
    /// The app to hold (turn off) for this run.
    pub hold: Option<String>,
    /// Failed starts in a row before this one.
    pub failed_before: u32,
}

pub fn boot_json(paths: &Paths) -> std::path::PathBuf {
    paths.boot_json()
}

/// The record as it is now. An unreadable record reads as none (a torn file must never stop the OS from starting).
pub fn read(paths: &Paths) -> Option<BootRecord> {
    store::read_json(&boot_json(paths)).ok().flatten()
}

/// A start of the OS begins: count it as failed until it proves otherwise, and say whether it boots in safe mode.
pub fn begin(paths: &Paths, s: &LaunchSettings, version: &str, pid: u32, start: &str) -> std::io::Result<BootPlan> {
    let rec = read(paths).unwrap_or_default();
    let failed_before = if rec.healthy { 0 } else { rec.failures };
    let safe_mode = s.safe_mode_after > 0 && failed_before >= s.safe_mode_after;
    let hold = if safe_mode { Journal::open(paths.journal()).ok().and_then(|j| j.last_change().ok().flatten()) } else { None };
    let next = BootRecord { failures: failed_before.saturating_add(1), pid, start: start.into(), version: version.into(), healthy: false, safe_mode, held: hold.clone() };
    store::write_json(&boot_json(paths), &next)?;
    Ok(BootPlan { safe_mode, hold, failed_before })
}

/// BOS-AND-SAFE-1: a start whose record the platform's own shell already wrote (Android: its Kotlin crash guard counts every
/// start before the library loads, so it also sees crashes this code never runs for). Nothing is counted again here: the plan
/// is the record's, and safe mode holds the app changed last, as `begin` does.
pub fn adopt(paths: &Paths) -> BootPlan {
    let rec = read(paths).unwrap_or_default();
    let hold = if rec.safe_mode { Journal::open(paths.journal()).ok().and_then(|j| j.last_change().ok().flatten()) } else { None };
    BootPlan { safe_mode: rec.safe_mode, hold, failed_before: rec.failures.saturating_sub(1) }
}

/// The run `pid` reached healthy: the count goes back to 0. A record of another run is left alone.
pub fn mark_healthy(paths: &Paths, pid: u32) -> std::io::Result<bool> {
    settle(paths, pid, true)
}

/// The run `pid` ended cleanly (Exit, or the hand-over to the OS installer): not a failed start.
pub fn mark_clean_exit(paths: &Paths, pid: u32) -> std::io::Result<bool> {
    settle(paths, pid, false)
}

fn settle(paths: &Paths, pid: u32, healthy: bool) -> std::io::Result<bool> {
    let Some(mut rec) = read(paths) else { return Ok(false) };
    if rec.pid != pid {
        return Ok(false);
    }
    rec.failures = 0;
    rec.healthy = rec.healthy || healthy;
    store::write_json(&boot_json(paths), &rec)?;
    Ok(true)
}

/// The OS update helper's question: did the run `pid` start healthy?
pub fn is_healthy(paths: &Paths, pid: u32) -> bool {
    read(paths).is_some_and(|r| r.pid == pid && r.healthy)
}

/// The "recovered" notice of a safe-mode start, in plain words.
pub fn safe_mode_notice(plan: &BootPlan, logs: &std::path::Path) -> String {
    let held = match &plan.hold {
        Some(id) => format!(" The app installed or updated last ('{id}') is turned off for this run."),
        None => String::new(),
    };
    format!(
        "BattalionOS did not start properly {} times in a row, so it started in safe mode: no app was started on its own.{held} Open BattalionOS again later for a normal start. What happened is in {}.",
        plan.failed_before,
        logs.join("os.log").display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path().to_path_buf());
        p.ensure().unwrap();
        (d, p)
    }

    #[test]
    fn two_failed_starts_in_a_row_boot_the_third_in_safe_mode() {
        let (_d, p) = home();
        let s = LaunchSettings::default();
        assert!(!begin(&p, &s, "1.0.0", 10, "a").unwrap().safe_mode, "first start");
        assert!(!begin(&p, &s, "1.0.0", 11, "b").unwrap().safe_mode, "one failure before");
        let plan = begin(&p, &s, "1.0.0", 12, "c").unwrap();
        assert!(plan.safe_mode && plan.failed_before == 2, "{plan:?}");
        // Safe mode reached healthy: the next start is normal again.
        assert!(mark_healthy(&p, 12).unwrap());
        assert!(!begin(&p, &s, "1.0.0", 13, "d").unwrap().safe_mode);
    }

    #[test]
    fn a_healthy_or_cleanly_ended_start_is_not_a_failure() {
        let (_d, p) = home();
        let s = LaunchSettings::default();
        begin(&p, &s, "1", 1, "").unwrap();
        mark_healthy(&p, 1).unwrap();
        begin(&p, &s, "1", 2, "").unwrap();
        mark_clean_exit(&p, 2).unwrap();
        let plan = begin(&p, &s, "1", 3, "").unwrap();
        assert_eq!((plan.safe_mode, plan.failed_before), (false, 0));
    }

    #[test]
    fn another_runs_mark_is_ignored_and_health_is_per_pid() {
        let (_d, p) = home();
        begin(&p, &LaunchSettings::default(), "1", 7, "").unwrap();
        assert!(!mark_healthy(&p, 8).unwrap());
        assert!(!is_healthy(&p, 7));
        mark_healthy(&p, 7).unwrap();
        assert!(is_healthy(&p, 7) && !is_healthy(&p, 8));
    }

    #[test]
    fn safe_mode_holds_the_app_changed_last_and_can_be_turned_off() {
        let (_d, p) = home();
        let mut j = Journal::open(p.journal()).unwrap();
        let t = j.begin("first-app", "install", "").unwrap();
        j.commit(t).unwrap();
        let t = j.begin("blog-app", "update", "0.1.0|0.2.0").unwrap();
        j.commit(t).unwrap();
        let t = j.begin("first-app", "remove", "").unwrap();
        j.commit(t).unwrap();
        let s = LaunchSettings::default();
        for pid in 1..=2 {
            begin(&p, &s, "1", pid, "").unwrap();
        }
        let plan = begin(&p, &s, "1", 3, "").unwrap();
        assert_eq!(plan.hold.as_deref(), Some("blog-app"));
        assert_eq!(read(&p).unwrap().held.as_deref(), Some("blog-app"));
        assert!(safe_mode_notice(&plan, &p.logs()).contains("'blog-app'"));
        // safeModeAfter 0: never.
        let off = LaunchSettings { safe_mode_after: 0, ..Default::default() };
        assert!(!begin(&p, &off, "1", 4, "").unwrap().safe_mode);
    }

    #[test]
    fn adopt_reads_the_shells_record_without_counting_again() {
        let (_d, p) = home();
        // No record (or a torn one): a normal start.
        assert_eq!(adopt(&p), BootPlan { safe_mode: false, hold: None, failed_before: 0 });
        let mut j = Journal::open(p.journal()).unwrap();
        let t = j.begin("blog-app", "update", "0.1.0|0.2.0").unwrap();
        j.commit(t).unwrap();
        // The Android shell wrote this start: the third in a row, the person chose safe mode.
        let rec = BootRecord { failures: 3, pid: 9, safe_mode: true, ..Default::default() };
        store::write_json(&boot_json(&p), &rec).unwrap();
        assert_eq!(adopt(&p), BootPlan { safe_mode: true, hold: Some("blog-app".into()), failed_before: 2 });
        assert_eq!(read(&p).unwrap(), rec, "adopt never writes the record");
        store::write_json(&boot_json(&p), &BootRecord { failures: 1, ..Default::default() }).unwrap();
        assert_eq!(adopt(&p), BootPlan { safe_mode: false, hold: None, failed_before: 0 });
    }

    #[test]
    fn a_torn_record_never_stops_a_start_and_settings_come_from_os_json() {
        let (_d, p) = home();
        std::fs::write(boot_json(&p), b"{not json").unwrap();
        assert!(!begin(&p, &LaunchSettings::default(), "1", 1, "").unwrap().safe_mode);
        assert_eq!(LaunchSettings::load(&p), LaunchSettings::default());
        std::fs::write(p.os_json(), r#"{"launch":{"handoffTimeoutMs":1234,"safeModeAfter":5}}"#).unwrap();
        let s = LaunchSettings::load(&p);
        assert_eq!((s.handoff_timeout_ms, s.safe_mode_after, s.healthy_after_ms), (1234, 5, 10_000));
    }
}
