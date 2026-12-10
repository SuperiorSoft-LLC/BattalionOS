// SPDX-License-Identifier: MPL-2.0
//! AUTO-UPDATE-1: the desktop half of "Install updates automatically". The policy and the decision are in
//! `battalion_host::armory::autoupdate`; this runs them: on every check tick it installs a newer signed OS build through the
//! BOS-P0-1 update helper (`commands::install_os_update`: download, verify, stop apps, hand over to the helper that closes
//! BOS, runs the in-place installer, starts BOS again and rolls back an unhealthy build), updates installed apps in place, and
//! offers the pending OS build to paired phones as an `os.update` request over the one approval seam. A phone's approval
//! ("Update PC now") runs the same path ([`start_from_phone`]); the phone gets a notice at the start and, after the restart,
//! the result ([`report_on_start`]).

use crate::host::Host;
use battalion_host::armory::autoupdate::{apps_decision, is_real_home, os_decision, AutoUpdate, Hold, OsContext, IDLE_AFTER_SECS};
use battalion_host::armory::pcrepo::notices::NewNotice;
use serde::{Deserialize, Serialize};
use tauri::AppHandle;

/// What an install started by the timer or a phone left for the next start to report (`<home>/auto-update-last.json`).
#[derive(Serialize, Deserialize)]
struct LastRun {
    from: String,
    to: String,
    /// `timer` or the phone's name.
    by: String,
}

const LAST_FILE: &str = "auto-update-last.json";

#[cfg(windows)]
mod sys {
    #[repr(C)]
    pub struct SystemTime {
        pub year: u16,
        pub month: u16,
        pub dow: u16,
        pub day: u16,
        pub hour: u16,
        pub minute: u16,
        pub second: u16,
        pub ms: u16,
    }
    #[repr(C)]
    pub struct LastInput {
        pub size: u32,
        pub time: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetLocalTime(t: *mut SystemTime);
        pub fn GetTickCount() -> u32;
    }
    #[link(name = "user32")]
    extern "system" {
        pub fn GetLastInputInfo(p: *mut LastInput) -> i32;
    }
}

/// The local hour, 0..=23.
pub fn local_hour() -> u8 {
    #[cfg(windows)]
    {
        let mut t = sys::SystemTime { year: 0, month: 0, dow: 0, day: 0, hour: 0, minute: 0, second: 0, ms: 0 };
        // SAFETY: GetLocalTime fills the struct it is given.
        unsafe { sys::GetLocalTime(&mut t) };
        (t.hour % 24) as u8
    }
    #[cfg(not(windows))]
    {
        ((std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) / 3600) % 24) as u8
    }
}

/// Seconds since the last keyboard or mouse input (0 when unknown, so "when idle" never fires on a guess).
pub fn idle_secs() -> u64 {
    #[cfg(windows)]
    {
        let mut li = sys::LastInput { size: std::mem::size_of::<sys::LastInput>() as u32, time: 0 };
        // SAFETY: GetLastInputInfo fills the struct it is given; GetTickCount takes nothing.
        let ok = unsafe { sys::GetLastInputInfo(&mut li) };
        if ok == 0 {
            return 0;
        }
        (unsafe { sys::GetTickCount() }.wrapping_sub(li.time) / 1000) as u64
    }
    #[cfg(not(windows))]
    {
        0
    }
}

fn installer_stand_in() -> bool {
    #[cfg(feature = "test-update")]
    {
        return std::env::var_os("BATTALION_OS_UPDATE_INSTALLER").is_some_and(|v| !v.is_empty());
    }
    #[cfg(not(feature = "test-update"))]
    false
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The signatures this device refused: this run's and the stored ones (so a refusal holds after a restart).
fn refused_signatures(host: &Host) -> Vec<String> {
    host.os_update.lock().unwrap_or_else(|p| p.into_inner()).refused.clone()
}

/// May `upd` install now? `remote` = the person asked from the phone: quiet hours and "when idle" do not hold it, the
/// never-downgrade, refused-build and sandbox guards still do.
fn decide(app: &AppHandle, host: &Host, auto: &AutoUpdate, remote: bool) -> Result<(), Hold> {
    let Some(offer) = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available.clone() else { return Err(Hold::NotNewer) };
    let refused = refused_signatures(host);
    let mut auto = auto.clone();
    let idle = idle_secs() >= IDLE_AFTER_SECS;
    if remote {
        auto.os = true;
        auto.quiet_start = None;
        auto.quiet_end = None;
        auto.idle_only = false;
    }
    let c = OsContext {
        current: &app.package_info().version.to_string(),
        offer: &offer,
        refused: &refused,
        real_home: is_real_home(host.armory.paths()),
        installer_stand_in: installer_stand_in(),
        hour: local_hour(),
        idle,
        android: cfg!(target_os = "android"),
    };
    os_decision(&auto, &c)
}

/// Offer the pending OS build to every paired phone that may approve app requests: the phone shows it with "Update PC now".
fn offer_to_phones(app: &AppHandle, host: &Host) {
    let Some(u) = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available.clone() else { return };
    // One offer per build: a decline is an answer, and the next hourly tick does not ask again.
    static OFFERED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    {
        let mut last = OFFERED.lock().unwrap_or_else(|p| p.into_inner());
        if *last == u.version {
            return;
        }
        *last = u.version.clone();
    }
    let r = battalion_host::armory::autoupdate::os_update_request(&u, &app.package_info().version.to_string(), now_ms());
    if let Err(e) = host.pc_repo.offer_approval(r) {
        eprintln!("auto update: could not offer {} to the phones: {e}", u.version);
    }
}

fn tell_phones(host: &Host, title: &str, text: &str, tag: &str) {
    let n = NewNotice { kind: "pc.update".into(), title: title.into(), text: text.into(), tag: Some(tag.into()), route: None };
    if let Err(e) = host.pc_repo.notify(&n) {
        eprintln!("auto update: could not notify the phones: {e}");
    }
}

fn write_last(host: &Host, run: &LastRun) {
    let _ = battalion_host::store::write_json(&host.armory.paths().root().join(LAST_FILE), run);
}

/// AUTO-UPDATE-LIVE-1: one line in `<home>/logs/os-update.log` (where the update helper writes its steps), and in os.log, so
/// every automatic decision leaves evidence on the PC.
fn log(host: &Host, msg: &str) {
    use std::io::Write;
    let logs = host.armory.paths().logs();
    let _ = std::fs::create_dir_all(&logs);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(logs.join("os-update.log")) {
        let _ = writeln!(f, "{} {msg}", battalion_host::oslog::utc_now());
    }
    battalion_host::oslog::line(msg);
}

/// One pass at a time: the timer, a change of the local repos and a phone may all ask at once.
static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Running;
impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// One pass: look at the offered OS build and the apps' updates and act on what the person's setting allows. Called after every
/// OS check: the timer's (`by` = `timer`) and, AUTO-UPDATE-LIVE-1, the one a change of the local repos runs (`sources`).
pub async fn tick(app: &AppHandle, host: &Host, by: &str) {
    if RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        log(host, &format!("auto ({by}): a pass is already running, skipped"));
        return;
    }
    let _running = Running;
    let auto = host.armory.auto_update();
    let (offer, channel, error) = {
        let s = host.os_update.lock().unwrap_or_else(|p| p.into_inner());
        (s.available.as_ref().map(|u| u.version.clone()), s.checked_channel.clone().unwrap_or_default(), s.error.clone())
    };
    let current = app.package_info().version.to_string();
    if let Some(e) = &error {
        log(host, &format!("auto ({by}): channel {channel}: the check said: {e}"));
    }
    if offer.is_some() {
        // The phone's "Update PC now" is offered whatever the setting says: the person decides there.
        offer_to_phones(app, host);
    }
    let d = if offer.is_some() { decide(app, host, &auto, false) } else { Err(Hold::NotNewer) };
    log(host, &battalion_host::armory::autoupdate::decision_line(&current, &channel, offer.as_deref(), &d, by));
    if let (Some(to), Ok(())) = (&offer, &d) {
        run_install(app, host, to, by).await;
    }
    update_apps(app, host, &auto, by).await;
}

/// Hand the offered build to the update helper. On success the OS exits and the helper starts the new one; the next start
/// reports the result ([`report_on_start`]).
async fn run_install(app: &AppHandle, host: &Host, to: &str, by: &str) {
    let from = app.package_info().version.to_string();
    write_last(host, &LastRun { from: from.clone(), to: to.into(), by: by.into() });
    tell_phones(host, "Updating your PC", &format!("BattalionOS {from} to {to}. It restarts by itself; you will get the result here."), "pc-update");
    if let Err(e) = crate::commands::install_os_update(app, host).await {
        let _ = std::fs::remove_file(host.armory.paths().root().join(LAST_FILE));
        tell_phones(host, "PC update did not start", &e, "pc-update");
        log(host, &format!("auto ({by}): the update to {to} did not start: {e}"));
    }
}

/// A phone approved "Update PC now" (`rid`, the version it saw). The same install path as the timer; only the guards that
/// protect the product apply (quiet hours do not: the person chose now).
pub async fn start_from_phone(app: &AppHandle, host: &Host, version: &str, device: &str) {
    let auto = host.armory.auto_update();
    if let Err(h) = decide(app, host, &auto, true) {
        tell_phones(host, "PC update not started", &format!("{h:?}"), "pc-update");
        return;
    }
    let to = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available.as_ref().map(|u| u.version.clone()).unwrap_or_default();
    if to != version {
        tell_phones(host, "PC update not started", &format!("the PC now offers {to}, not {version}; ask again"), "pc-update");
        return;
    }
    run_install(app, host, &to, device).await;
}

/// Is the phone's request for the build the PC offers now, and may it run? The check the approval handler makes before it
/// accepts the answer (the install itself runs after it, in [`start_from_phone`]).
pub fn phone_request_ok(app: &AppHandle, host: &Host, version: &str) -> Result<(), String> {
    let auto = host.armory.auto_update();
    let offered = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available.as_ref().map(|u| u.version.clone());
    if offered.as_deref() != Some(version) {
        return Err(format!("the PC no longer offers {version}"));
    }
    decide(app, host, &auto, true).map_err(|h| format!("not now: {h:?}"))
}

async fn update_apps(app: &AppHandle, host: &Host, auto: &AutoUpdate, by: &str) {
    if let Err(h) = apps_decision(auto, local_hour(), idle_secs() >= IDLE_AFTER_SECS) {
        log(host, &format!("auto ({by}): app updates wait ({h:?})"));
        return;
    }
    let a = host.armory.clone();
    let ids: Vec<String> = tauri::async_runtime::spawn_blocking(move || a.installed().map(|l| l.into_iter().filter(|x| x.available.is_some() && x.pending_update.is_none() && x.needs.is_none()).map(|x| x.id).collect()).unwrap_or_default())
        .await
        .unwrap_or_default();
    for id in ids {
        // Silent and in place, data kept: a busy app is put to "Later" and applies at its next idle moment.
        match crate::commands::update_app(app, host, id.clone(), Some(false)).await {
            Ok(v) if v.get("notReady").and_then(|b| b.as_bool()) == Some(true) => {
                log(host, &format!("auto ({by}): app {id} is busy, its update applies when it is idle"));
                let _ = crate::commands::update_later(app, host, id.clone()).await;
            }
            Ok(_) => log(host, &format!("auto ({by}): app {id} updated")),
            Err(e) => log(host, &format!("auto ({by}): app {id}: {e}")),
        }
    }
}

/// At start: if an update left a [`LastRun`], tell the phones how it ended (the version now running against the one asked
/// for: a rollback shows as "stayed on") and drop the file.
pub fn report_on_start(app: &AppHandle, host: &Host) {
    let path = host.armory.paths().root().join(LAST_FILE);
    let Ok(Some(run)) = battalion_host::store::read_json::<LastRun>(&path) else { return };
    let _ = std::fs::remove_file(&path);
    let now = app.package_info().version.to_string();
    let (title, text) = if now == run.to {
        ("PC updated".to_string(), format!("BattalionOS is now {now} and running (was {}).", run.from))
    } else {
        ("PC update did not stay".to_string(), format!("BattalionOS is {now}; the update to {} was rolled back or did not run. See logs/os-update.log on the PC.", run.to))
    };
    tell_phones(host, &title, &text, "pc-update");
}
