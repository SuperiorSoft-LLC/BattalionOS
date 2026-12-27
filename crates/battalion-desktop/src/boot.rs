// SPDX-License-Identifier: MPL-2.0
//! UNIFY-2: the ONE start of the OS inside Tauri's `setup`, for the desktop program and the phone app. Before this each had its own
//! `setup` and the phone's copied about 80 % of the desktop's, so a step added on one side went missing on the other (the phone
//! never applied an update chosen "Later", never read the personal-apps inbox and never locked at start with login on). Now the
//! shared steps run here in one order and a host gives only what is its own through [`Platform`]: how its OS update is checked,
//! what it does around the first-run install, and its own surfaces (the desktop's main window and tray, the phone's shell window
//! and background sync). Design: `docs/unify.md` 3.2 and 6 (UNIFY-2).

use crate::host::Host;
use std::sync::Arc;
use std::time::Duration;
use tauri::{App, AppHandle, Manager};

pub type SetupResult = Result<(), Box<dyn std::error::Error>>;

/// What a host does its own way. Called from setup and from the start threads (so `Send + Sync`).
pub trait Platform: Send + Sync + 'static {
    /// BOS-P0-1 / BOS-AND-SAFE-1: safe mode starts and installs no app on its own.
    fn safe_mode(&self) -> bool;
    /// In setup, after the shared wiring and before any start thread (the desktop: its terminal windows and dev apps).
    fn wire(&self, _app: &mut App) {}
    /// On the first-run thread, before the carried apps and the first-run plan install (also in safe mode): the phone writes the
    /// apps its APK carries to `<home>/bundled`.
    fn before_first_run(&self) {}
    /// On the first-run thread, after it (also in safe mode): the desktop's Start menu follows the installed apps.
    fn after_first_run(&self, _app: &AppHandle, _host: &Host) {}
    /// Once on the update thread, after the apps an update stopped were started again and before the first check.
    fn before_os_update_loop(&self, _app: &AppHandle, _host: &Host) {}
    /// One round of this host's own OS update: read its feed (and install what the person's settings allow).
    fn os_update_check(&self, app: &AppHandle, host: &Host);
    /// After a round and the module feeds: how long until the next round (a test build may install here first).
    fn os_update_wait(&self, app: &AppHandle, host: &Host) -> Duration;
    /// Last in setup: this host's own surfaces (windows, tray, background jobs).
    fn finish(&self, app: &mut App) -> SetupResult;
}

/// The shared setup. The [`Host`] is managed already (`app.manage(host)`): the desktop builds it before the Tauri builder, the
/// phone at the top of its setup (its home is the app's private storage, known only there).
pub fn setup(app: &mut App, platform: impl Platform) -> SetupResult {
    let platform: Arc<dyn Platform> = Arc::new(platform);
    let safe_mode = platform.safe_mode();
    #[cfg(not(bos_mobile))]
    crate::cover::this_is_the_event_loop();
    // SVC-APP-2 / PHONE-PICKER-BUG-1: a page's keystore.* / net.* prompts and schedule wakes reach the shell through the app handle,
    // and the keystore's lock state (the idle lock too) goes to the shell and every app.
    crate::commands::set_app_handle(app.handle().clone());
    crate::commands::watch_keystore(app.handle().clone());
    // SOURCES-LIVE-1: the OS notices by itself when where apps come from changes (file watch where there is one, timers, resume,
    // network).
    crate::sources::start(app.handle().clone());
    // SVC-APP-2: the OS session locking and unlocking is told to every app (a system without such a signal has no watch).
    let h_session = app.handle().clone();
    if !crate::session_lock::watch(move |locked| crate::commands::session_changed(&h_session, locked)) {
        battalion_host::oslog::line("keystore: the OS session lock is not watched on this system");
    }
    // UR-7: login on: the start is locked until the login window signs a person in. FAR-LOCK-1: the windows built from here on wait
    // for that, also when the login window could not open.
    if crate::access::shell_locked() {
        crate::cover::cover(app.handle(), app.state::<Host>().principal().uid.as_str(), true);
        if let Err(e) = crate::commands::open_login_window(app.handle(), true) {
            battalion_host::oslog::line(format!("login: the login window could not open: {e}"));
        }
    }
    platform.wire(app);
    // Apps belong to the run that started them; a leftover of an older run is stopped by its recorded pid. This runs only in the
    // first instance: a second desktop start is handed to the running one before setup and must never stop its apps (BOS-19).
    // APPS-COME-BACK-1: the ones that were up go on the resume list first, so the update thread below starts them again.
    for (id, r) in app.state::<Host>().armory.os_recover_at_start() {
        if let Err(e) = r {
            eprintln!("recover {id}: {e:?}");
        }
    }
    // Armory progress goes to every window as an event; the shell shows it.
    let handle = app.handle().clone();
    let sink: battalion_host::armory::ProgressSink = Arc::new(move |p| {
        let _ = tauri::Emitter::emit(&handle, crate::events::ARMORY_PROGRESS, p);
    });
    app.state::<Host>().armory.set_progress_sink(Some(sink));
    // BOS-30 / BOS-AND-SELFUPDATE-1: an OS update stopped the apps and wrote what ran; this start (the new version, or the old one
    // when the install did not happen) starts them again, with those a killed run left up. Safe mode drops the list (one of its
    // apps may be what failed); the update
    // check still runs (the way out of a bad build). Then the host's own OS update, and the module feeds (MOD-CATALOG-2) on the
    // same cadence under the same "install automatically" setting.
    let (h3, p3) = (app.handle().clone(), platform.clone());
    std::thread::spawn(move || {
        let host = h3.state::<Host>();
        if safe_mode {
            let dropped = host.armory.os_drop_resume();
            if !dropped.is_empty() {
                battalion_host::oslog::line(format!("safe mode: not starting {dropped:?} (they ran before the update)"));
            }
        } else {
            for (id, e) in host.armory.os_resume_apps() {
                battalion_host::oslog::line(format!("start {id} again: gave up: {e}"));
            }
        }
        p3.before_os_update_loop(&h3, &host);
        loop {
            p3.os_update_check(&h3, &host);
            if host.armory.auto_update().os {
                host.sync_modules("timer");
            }
            std::thread::sleep(p3.os_update_wait(&h3, &host));
        }
    });
    // UPDATE-LIVE-1: an update "Later" was chosen for applies by itself the next moment its app is idle (not in safe mode).
    let h4 = app.handle().clone();
    std::thread::spawn(move || {
        if safe_mode {
            return;
        }
        let host = h4.state::<Host>();
        let every = Duration::from_millis(host.armory.settings().pending_check_ms.max(1000));
        loop {
            std::thread::sleep(every);
            tauri::async_runtime::block_on(crate::commands::apply_pending_updates(&h4, &host));
        }
    });
    // PERSONAL-APPS-1: the inbox an agent writes requests into (a personal app waits for the person's click). Not in safe mode: a
    // request may install, update or start an app.
    let h5 = app.handle().clone();
    std::thread::spawn(move || {
        if safe_mode {
            return;
        }
        let host = h5.state::<Host>();
        let every = Duration::from_millis(host.armory.settings().inbox_poll_ms.max(200));
        loop {
            tauri::async_runtime::block_on(crate::commands::process_inbox(&h5, &host));
            std::thread::sleep(every);
        }
    });
    // First open: the apps the OS carries (BOS-ARMORY-APP-1, PHONE-ARMORY-1), then what the first-run plan asked for, in the
    // background with progress events. Safe mode installs nothing on its own.
    let (h2, p2) = (app.handle().clone(), platform.clone());
    std::thread::spawn(move || {
        p2.before_first_run();
        let host = h2.state::<Host>();
        if !safe_mode {
            tauri::async_runtime::block_on(crate::commands::ensure_bundled(&h2, &host));
            crate::host::run_first_run(&h2, &host);
        }
        p2.after_first_run(&h2, &host);
    });
    platform.finish(app)?;
    battalion_host::oslog::line("start: setup done, the shell window is built");
    Ok(())
}

/// UNIFY-4: the Tauri add-ons the native steps of the shell need on this platform, added to the app's builder. A phone: the system
/// picker (tauri-plugin-dialog) and opener (tauri-plugin-opener) behind `ShellHooks::pick` and `open_external`; the desktop needs
/// none (rfd and the OS's default handler). Both programs call it, so neither names a platform's add-on itself.
pub fn native_steps<R: tauri::Runtime>(b: tauri::Builder<R>) -> tauri::Builder<R> {
    #[cfg(bos_mobile)]
    let b = b.plugin(tauri_plugin_dialog::init()).plugin(tauri_plugin_opener::init());
    b
}
