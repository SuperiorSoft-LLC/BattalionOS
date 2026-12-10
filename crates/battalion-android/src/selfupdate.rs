// SPDX-License-Identifier: MPL-2.0
//! BOS-AND-SELFUPDATE-1: BattalionOS on Android updates itself. The same commands and Armory row as the desktop (BOS-30:
//! `os_update_state`, `os_update_check`, `os_update_install`), with the phone's own feed and installer:
//! - the feed is `bos-android.json` (its url is data in `os-feed.json`), read at start and every `checkEveryMinutes`;
//! - install = download the APK here, check it against the feed's sha256, stop the apps the normal way (they start again after
//!   the update, from the resume list), then answer the APK's path; the shell hands it to Android's PackageInstaller in this
//!   same process (OsUpdate.kt), which first checks that the APK's signing certificate is the installed app's;
//! - `os_update_abort`: Android did not install it (cancelled, refused, no permission): the apps start again, nothing changed.
//!
//! PHONE-LOCAL-UPD-2: a paired PC is a second source, read first: `pc://<id>/v1/os/android.json` ([`PC_FEED`]), served from the
//! PC's local repos over the pairing's pinned TLS and bearer. The highest version offered by any source wins; the release feed
//! stays. The same checks apply whatever the source: the feed's versionCode above the installed one, the APK's sha256, and
//! Android's own check that the APK's certificate is the installed app's (so the update is in place and keeps the data).
//!
//! Only a test build (cargo feature `test-update`) reads another feed, fixed at build time (`BOS_ANDROID_TEST_FEED`, a loopback
//! http url): a release build has no door for it.

use battalion_desktop::host::Host;
use battalion_host::armory::osupdate::ApkFeed;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State, WebviewWindow};

type R<T> = Result<T, String>;

const FEED: &str = include_str!("../os-feed.json");

/// The id of the OS row in the Armory (not an app id).
const OS_ROW: &str = battalion_desktop::osupdate::OS_ROW;

/// What the confirm adds on a phone: Android asks once more itself.
pub const CONFIRM_NOTE: &str = "Android then shows its own Update confirm once; your apps and their data are kept.";

pub struct FeedConfig {
    pub feed: ApkFeed,
    /// UPDATE-CHANNELS-2: the pre-release feed (`prerelease` in os-feed.json), read on `prerelease` and `nightly`.
    pub prerelease: Option<ApkFeed>,
    pub every_secs: u64,
}

pub fn feed_from(text: &str) -> Option<FeedConfig> {
    let v: Value = serde_json::from_str(text).ok()?;
    let url = v.get("url")?.as_str()?.to_string();
    let minutes = v.get("checkEveryMinutes").and_then(Value::as_u64).unwrap_or(240).max(1);
    let prerelease = v.get("prerelease").and_then(Value::as_str).map(|u| ApkFeed { url: u.to_string(), allow_loopback_http: false });
    Some(FeedConfig { feed: ApkFeed { url, allow_loopback_http: false }, prerelease, every_secs: minutes * 60 })
}

/// PHONE-LOCAL-UPD-2: the OS feed a paired PC serves for this phone (`/v1/os/<PC_FEED>`, from its local repos' `os/<PC_FEED>`).
pub const PC_FEED: &str = "android.json";

/// Every feed a check reads, in order: each paired PC's, then the release feed.
pub fn feeds(armory: &battalion_host::armory::Armory, release: &ApkFeed) -> Vec<ApkFeed> {
    let mut out = armory.pc_os_feeds(PC_FEED);
    out.push(release.clone());
    out
}

/// The feed the APK of `upd` is read from: the one its offer came from (a paired PC's), else the release feed.
pub fn feed_of(upd: &battalion_host::armory::osupdate::OsUpdate, release: ApkFeed) -> ApkFeed {
    if upd.source.starts_with(battalion_host::armory::pcsource::PC_SCHEME) {
        ApkFeed { url: upd.source.clone(), allow_loopback_http: false }
    } else {
        release
    }
}

/// The dev build installs beside the release app under `<id>.dev` (PHONE-DEV-1).
pub fn is_dev_build(identifier: &str) -> bool {
    identifier.ends_with(".dev")
}

pub fn feed() -> Option<FeedConfig> {
    #[allow(unused_mut)]
    let mut f = feed_from(FEED)?;
    #[cfg(feature = "test-update")]
    if let Some(u) = option_env!("BOS_ANDROID_TEST_FEED") {
        f.feed = ApkFeed { url: u.to_string(), allow_loopback_http: true };
        // UPDATE-CHANNELS-2: the test pre-release feed sits beside it (`bos-android-prerelease.json`).
        f.prerelease = Some(ApkFeed { url: u.replace("bos-android.json", "bos-android-prerelease.json"), allow_loopback_http: true });
    }
    Some(f)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())
}

fn shell_only(window: &WebviewWindow, cmd: &str) -> R<()> {
    battalion_desktop::access::authorize_shell(window.label(), cmd).map_err(|e| e.to_string())
}

async fn state_json(app: &AppHandle, host: &Host) -> Value {
    let (available, installing, error, refused, checking, last_checked) = {
        let s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        (s.available.clone(), s.installing, s.error.clone(), s.refused_note.clone(), s.checking, s.last_checked_ms)
    };
    let a = host.armory.clone();
    let (busy, running, channel, channels) = blocking(move || (a.os_busy_apps(), a.os_running_apps(), a.os_channel(), a.os_channels())).await.unwrap_or_default();
    // UPDATE-CHANNELS-2: the desktop's OS state on the phone: channel and channels (the same set), the last check's problem,
    // the last refused build, "Checking..." and when the last check ended.
    json!({
        "current": app.package_info().version.to_string(),
        "available": available.map(|u| json!({"version": u.version, "notes": u.notes})),
        "installing": installing, "busy": busy, "running": running,
        "confirmNote": CONFIRM_NOTE,
        "channel": channel, "channels": channels, "error": error,
        "refused": refused.map(|(version, reason)| json!({"version": version, "reason": reason})),
        "checking": checking, "lastChecked": last_checked,
    })
}

/// UPDATE-CHANNELS-2: the phone's sources for its channel (the desktop's rules: `apk_sources`).
pub fn sources(armory: &battalion_host::armory::Armory, cfg: &FeedConfig, channel: &str) -> Vec<battalion_host::armory::osupdate::ApkSource> {
    use battalion_host::armory::osupdate::{apk_sources, PC_APK_FEED, PC_APK_NIGHTLY_FEED};
    apk_sources(channel, &cfg.feed, cfg.prerelease.as_ref(), &armory.pc_os_feeds(PC_APK_FEED), &armory.pc_os_feeds(PC_APK_NIGHTLY_FEED))
}

#[tauri::command]
pub async fn os_update_state(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    shell_only(&window, "os_update_state")?;
    Ok(state_json(&app, &host).await)
}

#[tauri::command]
pub async fn os_update_check(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    shell_only(&window, "os_update_check")?;
    check(&app, &host).await;
    Ok(state_json(&app, &host).await)
}

/// One read of the feed. "Nothing newer" clears what was known; an error (offline, 404, broken) keeps it and is not shown.
pub async fn check(app: &AppHandle, host: &Host) {
    // BOS-AND-UPD-OLDER-1: a dev build (app id `.dev`, debug key) can never install the release APK over itself, and its
    // conf version is not its versionName, so it would be offered "updates" it cannot take. It reads no feed.
    // UPDATE-CHANNELS-2: a proof build (`test-update`, its feed fixed at build time) reads its test feed even as the dev app.
    if is_dev_build(&app.config().identifier) && !cfg!(feature = "test-update") {
        return;
    }
    let Some(cfg) = feed() else { return };
    host.os_update.lock().unwrap_or_else(|p| p.into_inner()).checking = true;
    let s = state_json(app, host).await;
    let _ = app.emit(battalion_desktop::events::OS_UPDATE, s);
    let (a, cur) = (host.armory.clone(), app.package_info().version.to_string());
    let r = blocking(move || {
        let channel = a.os_channel();
        let mut r = a.os_check_apk_detail(&sources(&a, &cfg, &channel), &cur);
        // UPDATE-CHANNELS-2: nightly with no paired PC has no nightly source at all: say so.
        if channel == battalion_host::armory::osupdate::OS_NIGHTLY_CHANNEL && a.pc_sources().is_empty() {
            if let Ok(c) = &mut r {
                c.problems.push("No nightly builds yet: pair a PC whose local repos hold os/android-nightly.json".into());
            }
        }
        (channel, r)
    })
    .await;
    // UPDATE-CHANNELS-2: what a check could not read is shown in the OS row (never only the log).
    {
        let mut s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        match r {
            Ok((channel, Ok(c))) => {
                s.available = c.offer;
                s.error = if c.problems.is_empty() { None } else { Some(battalion_desktop::osupdate::short_error(&friendly(&c.problems.join("; ")))) };
                s.checked_channel = Some(channel);
            }
            Ok((channel, Err(e))) => {
                eprintln!("os update check: {e}");
                s.error = Some(battalion_desktop::osupdate::short_error(&format!("Could not check for updates: {}", friendly(&e.to_string()))));
                if s.checked_channel.as_deref() != Some(channel.as_str()) {
                    s.available = None;
                }
                s.checked_channel = Some(channel);
            }
            Err(e) => eprintln!("os update check: {e}"),
        }
        s.checking = false;
        s.last_checked_ms = Some(battalion_desktop::osupdate::now_ms());
    }
    let s = state_json(app, host).await;
    let _ = app.emit(battalion_desktop::events::OS_UPDATE, s);
}

/// UPDATE-CHANNELS-2: put the phone's OS on another channel (`stable`, `prerelease`, `nightly`, or `local` while a PC is paired),
/// drop what the old channel offered and check again, as the desktop does.
pub async fn set_channel(app: &AppHandle, host: &Host, channel: String) -> R<Value> {
    if host.os_update.lock().unwrap_or_else(|p| p.into_inner()).installing {
        return Err("an update is running".into());
    }
    let a = host.armory.clone();
    blocking(move || a.set_os_channel(&channel)).await?.map_err(|e| e.to_string())?;
    host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available = None;
    check(app, host).await;
    Ok(state_json(app, host).await)
}

/// Download and check the APK, then stop the apps. Answers `{apk, sha256, version}`: the shell hands it to Android's installer
/// (`bosSlots` op `osInstall`). Any error before that leaves the apps running.
#[tauri::command]
pub async fn os_update_install(window: WebviewWindow, app: AppHandle, host: State<'_, Host>) -> R<Value> {
    shell_only(&window, "os_update_install")?;
    install(&app, &host).await
}

/// The body of `os_update_install` (and of the Armory app's `os_armory_os_install`, AND-UPD-1).
pub async fn install(app: &AppHandle, host: &Host) -> R<Value> {
    let (upd, cfg) = {
        let mut s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        if s.installing {
            return Err("an update is already running".into());
        }
        let upd = s.available.clone().ok_or("there is no newer BattalionOS to install")?;
        let cfg = feed().ok_or("this build has no update feed")?;
        s.installing = true;
        (upd.clone(), FeedConfig { feed: feed_of(&upd, cfg.feed), prerelease: None, every_secs: cfg.every_secs })
    };
    let (a, app2, upd2) = (host.armory.clone(), app.clone(), upd.clone());
    let r = blocking(move || {
        let mut last = 0u8;
        let apk = a.os_stage_apk(&cfg.feed, &upd2, &mut |got, total| {
            let pct = if total > 0 { Some((got.min(total) * 100 / total) as u8) } else { None };
            if pct.is_some() && pct == Some(last) {
                return;
            }
            last = pct.unwrap_or(0);
            let _ = app2.emit(battalion_desktop::events::ARMORY_PROGRESS, json!({"id": OS_ROW, "op": "update", "stage": "download", "bytes": got, "total": if total > 0 { json!(total) } else { Value::Null }, "percent": pct}));
        })?;
        // The apps stop the normal way and are named in the resume list; they start again after the update (or the abort).
        if let Err(e) = a.os_stop_for_update() {
            let _ = std::fs::remove_file(&apk);
            return Err(e);
        }
        let _ = app2.emit(battalion_desktop::events::ARMORY_PROGRESS, json!({"id": OS_ROW, "op": "update", "stage": "install"}));
        Ok(apk)
    })
    .await?;
    match r {
        Ok(apk) => Ok(json!({"apk": apk.to_string_lossy(), "sha256": upd.sha256, "version": upd.version, "installWaitMs": install_wait_ms(&host.armory.paths().os_json())})),
        Err(e) => {
            host.os_update.lock().unwrap_or_else(|p| p.into_inner()).installing = false;
            Err(friendly(&e.to_string()))
        }
    }
}

/// REF-CH-1: `os.json` -> `"osUpdate": {"installWaitMs": N}`, how long the shell waits for Android's installer to answer (a shown
/// confirm starts the wait again). Missing or 0: the default.
pub const INSTALL_WAIT_MS: u64 = 120_000;

pub fn install_wait_ms(os_json: &std::path::Path) -> u64 {
    std::fs::read_to_string(os_json)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("osUpdate")?.get("installWaitMs")?.as_u64())
        .filter(|&n| n > 0)
        .unwrap_or(INSTALL_WAIT_MS)
}

/// Android did not install it (cancelled, wrong signature, no permission): start the apps again, drop the APK, keep the offer.
/// UPDATE-CHANNELS-2: `refused` (Android or the shell refused the build itself: another certificate, not newer, a wrong hash)
/// stores the build as refused (kept across restarts) and drops the offer, so it is never offered again; `reason` is shown.
#[tauri::command]
pub async fn os_update_abort(window: WebviewWindow, app: AppHandle, host: State<'_, Host>, refused: Option<bool>, reason: Option<String>) -> R<Value> {
    shell_only(&window, "os_update_abort")?;
    if refused == Some(true) {
        let upd = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available.clone();
        if let Some(u) = upd {
            let why = reason.clone().unwrap_or_else(|| "Android refused the update".into());
            let (a, u2, w2) = (host.armory.clone(), u.clone(), why.clone());
            if let Ok(Err(e)) = blocking(move || a.os_refuse_apk(&u2, &w2)).await {
                eprintln!("os update: could not store the refused build: {e}");
            }
            let mut s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
            s.refused_note = Some((u.version.clone(), why));
            s.available = None;
        }
    }
    let a = host.armory.clone();
    let failed = blocking(move || {
        if let Ok(rd) = std::fs::read_dir(a.paths().staging()) {
            for e in rd.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".apk")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        a.os_resume_apps()
    })
    .await?;
    for (id, e) in &failed {
        eprintln!("start {id} after a cancelled update: {e}");
    }
    host.os_update.lock().unwrap_or_else(|p| p.into_inner()).installing = false;
    Ok(state_json(&app, &host).await)
}

/// A download that could not reach the server, in plain words.
pub fn friendly(e: &str) -> String {
    let l = e.to_ascii_lowercase();
    if ["dns", "connect", "resolve", "network", "timed out", "connection lost"].iter().any(|k| l.contains(k)) {
        format!("No connection to the update server. Check the phone's internet and press Retry. ({e})")
    } else {
        e.to_string()
    }
}

#[cfg(test)]
mod tests {
    /// AND-UPD-1 repro: before this, the Armory app's OS calls had no way to reach this file (no updater seam), and
    /// `os_armory_os_install` ran the desktop's installer, which on a phone answers "only done on Windows for now".
    #[test]
    fn the_phone_registers_its_updater_for_the_armory_os_calls() {
        assert!(battalion_desktop::os_updater::get().is_none() || !super::register());
        super::register();
        assert!(battalion_desktop::os_updater::get().is_some(), "the Armory's OS calls must reach the phone's updater");
        assert!(!super::register(), "registered once");
    }

    use super::*;

    #[test]
    fn the_install_wait_is_a_setting_with_a_default() {
        // TEST-HYGIENE-1: removed on drop (also on a panic), under TMP/TEMP.
        let d = tempfile::Builder::new().prefix("bos-iwm-").tempdir().unwrap();
        let f = d.path().join("os.json");
        assert_eq!(install_wait_ms(&f), INSTALL_WAIT_MS);
        std::fs::write(&f, r#"{"osUpdate":{"installWaitMs":5000}}"#).unwrap();
        assert_eq!(install_wait_ms(&f), 5000);
        std::fs::write(&f, r#"{"osUpdate":{"installWaitMs":0}}"#).unwrap();
        assert_eq!(install_wait_ms(&f), INSTALL_WAIT_MS);
    }

    #[test]
    fn the_feed_is_data_and_points_at_this_repos_android_feed() {
        let f = feed_from(FEED).expect("os-feed.json");
        assert_eq!(f.feed.url, "https://github.com/SuperiorSoft-LLC/BattalionOS/releases/download/bos-android-stable/bos-android.json");
        assert!(!f.feed.allow_loopback_http);
        assert_eq!(f.every_secs, 4 * 60 * 60);
    }

    #[cfg(not(feature = "test-update"))]
    #[test]
    fn a_release_build_reads_only_the_configured_feed() {
        assert_eq!(feed().unwrap().feed, feed_from(FEED).unwrap().feed);
    }

    /// PHONE-LOCAL-UPD-2: an offer from a paired PC is installed from that PC's feed; any other from the release feed.
    #[test]
    fn the_apk_is_read_from_the_feed_its_offer_came_from() {
        let release = feed_from(FEED).unwrap().feed;
        let mut upd = battalion_host::armory::osupdate::OsUpdate { version: "0.1.24".into(), notes: String::new(), url: String::new(), signature: String::new(), sha256: String::new(), sig_alg: None, signature_pq: None, intro: None, rotations: Vec::new(), ed_rotations: Vec::new(), from_local_repo: false, source: "pc://abc/v1/os/android.json".into() };
        assert_eq!(feed_of(&upd, release.clone()), ApkFeed { url: "pc://abc/v1/os/android.json".into(), allow_loopback_http: false });
        upd.source = release.url.clone();
        assert_eq!(feed_of(&upd, release.clone()), release);
        assert_eq!(PC_FEED, "android.json");
    }

    #[test]
    fn a_dev_build_reads_no_feed() {
        assert!(is_dev_build("org.battalionos.os.dev"));
        assert!(!is_dev_build("org.battalionos.os"));
    }

    #[test]
    fn offline_reads_in_plain_words() {
        assert!(friendly("fetch https://x: Connection Failed: Connect error: dns").starts_with("No connection"));
        assert_eq!(friendly("an update is already running"), "an update is already running");
    }
}

/// AND-UPD-1: the phone's updater behind the Armory app's OS calls (`os_armory_os_*`), so they reach this file and not the
/// desktop's Windows-only installer. The answers are this file's own commands' answers.
pub struct PhoneUpdater;


impl battalion_desktop::os_updater::OsUpdater for PhoneUpdater {
    fn state<'a>(&'a self, app: &'a AppHandle, host: &'a Host) -> battalion_desktop::os_updater::Fut<'a> {
        Box::pin(async move { Ok(state_json(app, host).await) })
    }
    fn check<'a>(&'a self, app: &'a AppHandle, host: &'a Host) -> battalion_desktop::os_updater::Fut<'a> {
        Box::pin(async move {
            check(app, host).await;
            Ok(state_json(app, host).await)
        })
    }
    fn set_channel<'a>(&'a self, app: &'a AppHandle, host: &'a Host, channel: String) -> battalion_desktop::os_updater::Fut<'a> {
        Box::pin(set_channel(app, host, channel))
    }
    fn install<'a>(&'a self, app: &'a AppHandle, host: &'a Host) -> battalion_desktop::os_updater::Fut<'a> {
        Box::pin(install(app, host))
    }
}

/// Register the phone's updater (once, at start).
pub fn register() -> bool {
    battalion_desktop::os_updater::register(Box::new(PhoneUpdater))
}
