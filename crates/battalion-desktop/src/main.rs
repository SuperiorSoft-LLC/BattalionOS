// SPDX-License-Identifier: MPL-2.0
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "gui")]
fn main() {
    // An app worker (this same program, started by the OS with an internal argument) runs one app's
    // library and nothing else: before any window code.
    if let Some(code) = battalion_host::worker::run_if_worker() {
        std::process::exit(code);
    }
    // BOS-P0-1: the OS update helper (this program, run from its copy in <home>/staging): no window code either.
    if let Some(code) = battalion_desktop::update_helper::run_if_helper() {
        std::process::exit(code);
    }
    // OS-BIN-1: the installer's uninstall: the OS tools folder leaves the user PATH. No window code either.
    if let Some(code) = battalion_host::userpath::run_if_remove_arg() {
        std::process::exit(code);
    }
    use battalion_desktop::{host::Host, instance};
    use battalion_host::{boot, oslog, Paths};
    use tauri::Manager;

    let mut context = tauri::generate_context!();
    let built_id = context.config().identifier.clone();
    // QA-SANDBOX-HOME-1: a test identifier or a program in a sandbox folder never opens the person's own home (no BATTALION_HOME,
    // or one naming the default home). Before the home is created, logged into or handed to: nothing of the person's is touched.
    if let Err(msg) = battalion_desktop::home_guard::check(
        &built_id,
        &std::env::current_exe().unwrap_or_default(),
        battalion_desktop::home_guard::env_home().as_deref(),
        Paths::default_home().as_ref().map(|p| p.root()),
    ) {
        #[cfg(windows)]
        eprintln!("start refused: {msg}");
        instance::refuse_box(&msg);
        std::process::exit(3);
    }
    let paths = Paths::from_env().unwrap_or_else(|| Paths::new(std::env::temp_dir().join("battalion-os")));
    let _ = paths.ensure();
    // BOS-P0-1: the OS log first (<home>/logs/os.log; stderr too when this GUI program has none), so a start that fails leaves evidence.
    let _ = oslog::init(&paths);
    // SVC-APP-2 (gap 1): a home other than the default one is its own instance (a sandbox beside the person's BattalionOS of the
    // same build): the identifier the single-instance lock, the hand-off and the window data go by carries the home folder's hash.
    let instance_id = instance::instance_id(&built_id, paths.root(), Paths::default_home().as_ref().map(|p| p.root()));
    if instance_id != built_id {
        context.config_mut().identifier = instance_id;
    }
    let (identifier, version) = (context.config().identifier.clone(), context.package_info().version.to_string());
    let exe = std::env::current_exe().unwrap_or_default();
    let full_argv: Vec<String> = std::env::args().collect();
    oslog::line(format!("start: BattalionOS {version} ({identifier}) {} {:?} home {}", exe.display(), &full_argv[full_argv.len().min(1)..], paths.root().display()));
    // A stale WebView2 registration (Windows Sandbox's image has one) would leave the window blank white.
    if let Some(dir) = battalion_desktop::webview2::apply_fallback() {
        oslog::line(format!("webview2: registered runtime folder is missing; using {}", dir.display()));
    }
    // BOS-P0-1: a second start hands over to the running OS and checks it shows a working window; a stale one is ended (this
    // program file only) and this start goes on as the first. Before anything of the OS is opened.
    let launch = boot::LaunchSettings::load(&paths);
    match instance::guard(&identifier, &launch, &exe, &full_argv, &paths) {
        instance::Outcome::Primary => {}
        instance::Outcome::TookOver { killed } => oslog::line(format!("start: took over from a stale BattalionOS ({killed:?})")),
        instance::Outcome::HandedOff => std::process::exit(0),
        instance::Outcome::Refused(msg) => {
            oslog::line(format!("start: refused: {msg}"));
            instance::refuse_box(&msg);
            std::process::exit(1);
        }
    }
    // UR-2: the owner's data under users/owner/ (once, backup first, under os.lock which this process then holds; a refusal
    // leaves legacy mode and a notice). Before anything reads a user row.
    let user_notice = battalion_host::usermigrate::at_start(&paths);
    // BOS-P0-1: the startup crash guard. This start counts as failed until its window's page loaded and it ran on a while.
    let pid = std::process::id();
    let boot_plan = boot::begin(&paths, &launch, &version, pid, &battalion_host::process::start_token_of(pid).unwrap_or_default()).unwrap_or_else(|e| {
        oslog::line(format!("start: boot record not written: {e}"));
        boot::BootPlan { safe_mode: false, hold: None, failed_before: 0 }
    });
    if boot_plan.safe_mode {
        oslog::line(format!("start: SAFE MODE after {} failed starts in a row; no app starts on its own; held: {:?}", boot_plan.failed_before, boot_plan.hold));
    }
    // The helper copy of an earlier OS update is no longer running.
    let _ = std::fs::remove_file(paths.staging().join(battalion_desktop::update_helper::HELPER_EXE));
    let notices: Vec<String> = [boot_plan.safe_mode.then(|| boot::safe_mode_notice(&boot_plan, &paths.logs())), battalion_desktop::update_helper::take_rollback_notice(paths.root()), user_notice].into_iter().flatten().collect();
    // The installer's first-run.json may name the catalog; seed it before the Armory reads os.json.
    if let Some(plan) = battalion_host::firstrun::plan_path_beside_exe() {
        if let Err(e) = battalion_host::firstrun::seed_sources(&paths, &plan) {
            eprintln!("first run: {e}");
        }
    }
    // BOS-31, developer builds only: `--dev-app <folder> [--dev-url <loopback url>]` (repeatable) takes an app from its folder.
    #[cfg(feature = "dev")]
    let dev_ids = battalion_desktop::devmode::register_from_args(&paths, &std::env::args().skip(1).collect::<Vec<_>>());
    let boot_paths = paths.clone();
    let host = Host::new(paths, &version);
    // UNIFY-WEB-1: Settings > Browser access, when os.json turned it on (off by default; a failure is logged, the desktop starts).
    battalion_desktop::browser_access::start_saved(&host.shell);
    if let Some(id) = &boot_plan.hold {
        host.sup.hold(id);
    }
    let safe_mode = boot_plan.safe_mode;
    // BOS-P0-1: the "recovered" notices (safe mode, an OS update rolled back), in the log and (OS-NOTIFY-2) inside BattalionOS:
    // queued here, before any window exists, until the shell takes them.
    for n in &notices {
        oslog::line(format!("notice: {n}"));
    }
    *host.own_notices.lock().unwrap() = notices;
    // Started with `--open <app-id>` (a shortcut, the command line): the shell opens that app when it has loaded.
    let argv: Vec<String> = std::env::args().skip(1).collect();
    *host.open_request.lock().unwrap() = battalion_desktop::launch::open_request(&argv);
    // BOS-34: a second start is the process Windows lets take the foreground; it hands that right on before the
    // single-instance plugin signals the running OS, so the running one may bring its window to the front.
    battalion_desktop::front::allow_any_to_take_foreground();
    let handoff_id = identifier.clone();
    let probe_ms = launch.handoff_timeout_ms.saturating_sub(1_000).max(1_000);
    let healthy_after = std::time::Duration::from_millis(launch.healthy_after_ms);
    let (health_paths, exit_paths) = (boot_paths.clone(), boot_paths.clone());
    let page_loaded = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sign_in_loaded = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    const HEALTH_POLL: std::time::Duration = std::time::Duration::from_millis(250);
    // UNIFY-6: one answer to a second start, whether the single-instance plugin or the macOS/Linux hand-off socket brought it.
    let second_start = std::sync::Arc::new(move |app: &tauri::AppHandle, args: Vec<String>| {
        let nonce = instance::handoff_nonce(&args);
        if let Some(n) = &nonce {
            let wanted = if battalion_desktop::cover::covered() { battalion_desktop::access::LOGIN.to_string() } else { battalion_desktop::front::main_label() };
            if instance::busy_on_handoff(app.get_webview_window(&wanted).is_some()) {
                instance::signal(&handoff_id, n, instance::Signal::Busy);
            }
        }
        let id = handoff_id.clone();
        battalion_desktop::front::bring_main_to_front_then(app, move |a| {
            #[cfg(windows)]
            if let Some(n) = nonce {
                instance::ack_when_alive(a, id, n, probe_ms, true);
            }
            // UNIFY-6: macOS/Linux have no page probe yet: the window is shown, so the waiting start is told "ack".
            #[cfg(not(windows))]
            if let Some(n) = nonce {
                if !battalion_desktop::cover::covered() || battalion_desktop::cover::sign_in_in_view(a) {
                    instance::signal(&id, &n, instance::Signal::Ack);
                }
            }
        });
        if let Some(id) = battalion_desktop::launch::open_request(&args[args.len().min(1)..]) {
            let host = app.state::<Host>();
            *host.open_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(id);
            host.shell.emit_user(&host.shell.signed_in_uid(), battalion_desktop::events::OPEN_REQUEST, ());
        }
    });
    let from_tauri = second_start.clone();
    // UNIFY-4: the add-ons this platform's native steps need (none on the desktop; the call keeps one setup for both programs).
    let app = battalion_desktop::boot::native_steps(tauri::Builder::default())
        // Single instance: a second launch focuses the first one's main window.
        // `--open <app-id>` of that second start is handed to this run (BOS-19); the rest of its line is ignored.
        // BOS-P0-1: a start that waits (`--bos-handoff <nonce>`) is told "ack" once the window is shown and its page answered.
        // BOS-P0-2: "busy" (which gives it `handoffRebuildMs` more) only when the desktop window must be built first (it was
        // destroyed by "Run OS in background"); a window that exists answers within `handoffTimeoutMs` or is taken over.
        .plugin(tauri_plugin_single_instance::init(move |app, args, _cwd| from_tauri(app, args)))
        // BOS-P0-1: the start is healthy once the desktop page has loaded and the OS ran on for `launch.healthyAfterMs`. REVIEW-NEXT-1 A1:
        // and, while it is locked, once a person can sign in. Until then the update helper counts down to going back.
        .on_page_load(move |webview, payload| {
            if webview.label() == battalion_desktop::access::LOGIN {
                sign_in_loaded.store(matches!(payload.event(), tauri::webview::PageLoadEvent::Finished), std::sync::atomic::Ordering::SeqCst);
                return;
            }
            if battalion_desktop::access::person_of_label(webview.label()).is_none_or(|(base, _)| base != battalion_desktop::access::MAIN) || !matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                return;
            }
            if page_loaded.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            oslog::line("start: the desktop page loaded");
            let (p, app, sign_in) = (health_paths.clone(), webview.app_handle().clone(), sign_in_loaded.clone());
            std::thread::spawn(move || {
                std::thread::sleep(healthy_after);
                let healthy = || {
                    let loaded = sign_in.load(std::sync::atomic::Ordering::SeqCst);
                    instance::start_is_healthy(true, battalion_desktop::cover::covered(), loaded, battalion_desktop::cover::sign_in_in_view(&app))
                };
                if !healthy() {
                    oslog::line("start: not healthy yet: it is locked and no sign-in window is in view");
                    while !healthy() {
                        std::thread::sleep(HEALTH_POLL);
                    }
                }
                match boot::mark_healthy(&p, std::process::id()) {
                    Ok(true) => oslog::line("start: healthy"),
                    Ok(false) => {}
                    Err(e) => oslog::line(format!("start: could not record the healthy start: {e}")),
                }
            });
        })
        .manage(host)
        // Closing the window hides it: apps and agents keep working. A new start (single instance) or
        // the next launch shows it again. Exit (os_exit) is the only way the OS ends.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if battalion_desktop::access::close_hides_window(window.label()) {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        // UNIFY-2: the one command list (handlers.rs) and the one setup (boot.rs) the phone app uses too.
        .invoke_handler(battalion_desktop::bos_handlers!(desktop))
        .setup(move |app| {
            battalion_desktop::boot::setup(
                app,
                DesktopPlatform {
                    safe_mode,
                    #[cfg(feature = "dev")]
                    dev_ids,
                },
            )
        })
        .build(context)
        .unwrap_or_else(|e| {
            oslog::line(format!("start: the OS could not be built: {e}"));
            panic!("build battalion-desktop: {e}")
        });
    // UNIFY-6: macOS/Linux hand-offs (a no-op on Windows, where Tauri's single-instance window message brings them).
    {
        let handle = app.handle().clone();
        instance::listen(move |args| second_start(&handle, args));
    }
    // APPS-COME-BACK-1: Exit (Start, the tray) and the update hand-over ask for the end with a code. Windows ending the session
    // and Restart Manager do not: the event loop goes straight to `Exit`.
    let mut asked = false;
    app.run(move |handle, ev| match ev {
        // No window left is not an exit: the OS runs on for its apps until Exit.
        tauri::RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
        tauri::RunEvent::ExitRequested { code: Some(_), .. } => asked = true,
        // Exit: every app is stopped cleanly (its stop, the timeout, then its job); then the OS goes.
        tauri::RunEvent::Exit => {
            if let Some(h) = handle.try_state::<Host>() {
                // SVC-APP-2: the keystore's keys leave memory before the apps stop.
                h.vault.lock_all();
                for (id, e) in if asked { h.armory.exit_os() } else { h.armory.end_unasked() } {
                    eprintln!("stop {id} at exit: {e}");
                }
                // UR-4: the apps of users signed out by a switch (kept running) stop too.
                for (user, id, e) in h.sups.stop_all() {
                    eprintln!("stop {id} of {user} at exit: {e}");
                }
            }
            // BOS-P0-1: a clean end is not a failed start.
            let _ = boot::mark_clean_exit(&exit_paths, std::process::id());
            oslog::line("exit: BattalionOS ended cleanly");
        }
        _ => {}
    });
}

/// UNIFY-2: what only the desktop program does in the shared setup (`battalion_desktop::boot`): its terminal windows and dev apps,
/// its MSI updater, its Start menu, "My apps" for paired phones, its main window and its tray.
#[cfg(feature = "gui")]
struct DesktopPlatform {
    safe_mode: bool,
    #[cfg(feature = "dev")]
    dev_ids: Vec<String>,
}

#[cfg(feature = "gui")]
impl battalion_desktop::boot::Platform for DesktopPlatform {
    fn safe_mode(&self) -> bool {
        self.safe_mode
    }

    fn wire(&self, app: &mut tauri::App) {
        battalion_desktop::terminal_win::set_app(app.handle().clone());
        #[cfg(feature = "dev")]
        battalion_desktop::devmode::start(app.handle(), &self.dev_ids);
        #[cfg(not(feature = "dev"))]
        let _ = app;
    }

    fn after_first_run(&self, _app: &tauri::AppHandle, host: &battalion_desktop::host::Host) {
        // Start menu: one shortcut per installed app (after first run, which may have installed some).
        tauri::async_runtime::block_on(battalion_desktop::commands::sync_shortcuts(host));
    }

    fn before_os_update_loop(&self, app: &tauri::AppHandle, host: &battalion_desktop::host::Host) {
        // AUTO-UPDATE-1: tell the phones how the update that restarted this OS ended.
        battalion_desktop::auto_update::report_on_start(app, host);
    }

    fn os_update_check(&self, app: &tauri::AppHandle, host: &battalion_desktop::host::Host) {
        tauri::async_runtime::block_on(battalion_desktop::commands::check_os_update(app, host));
        // AUTO-UPDATE-1: install what the person's "Install updates automatically" setting allows, offer the rest to the phones.
        tauri::async_runtime::block_on(battalion_desktop::auto_update::tick(app, host, "timer"));
    }

    fn os_update_wait(&self, app: &tauri::AppHandle, host: &battalion_desktop::host::Host) -> std::time::Duration {
        // BOS-LOCALREPO-1: a test build may poll and install at once (always None in a release build).
        if let Some(every) = battalion_desktop::osupdate::test_poll_secs() {
            let offered = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available.is_some();
            if offered {
                if let Err(e) = tauri::async_runtime::block_on(battalion_desktop::commands::install_os_update(app, host)) {
                    eprintln!("test update poll: {e}");
                }
            }
            return std::time::Duration::from_secs(every);
        }
        // AUTO-UPDATE-LIVE-1: the local channel checks every `osLocalCheckMs` (15 min), the others once a day.
        std::time::Duration::from_secs(battalion_host::armory::autoupdate::check_every_secs(
            &host.armory.os_channel(),
            host.armory.settings().os_local_check_ms,
            battalion_desktop::osupdate::CHECK_EVERY_SECS,
        ))
    }

    fn finish(&self, app: &mut tauri::App) -> battalion_desktop::boot::SetupResult {
        use tauri::Manager;
        // PCREPO-1: share "My apps" with paired phones when the person turned it on (off by default: nothing listens).
        let pc = app.state::<battalion_desktop::host::Host>().pc_repo.clone();
        std::thread::spawn(move || {
            if let Some(e) = pc.start_if_enabled().error {
                eprintln!("pc repo: {e}");
            }
        });
        // WINDOW-MODEL-1: the OS window is built by the one builder too (the OS icon); BOS-BG-1 builds it again from the tray.
        battalion_desktop::front::build_main(app.handle())?;
        // BOS-34: the notification area icon while the OS runs: Open (the window, in front) and Exit (as Start > Exit).
        battalion_desktop::front::tray(app.handle())?;
        Ok(())
    }
}

#[cfg(not(feature = "gui"))]
fn main() {
    if let Some(code) = battalion_host::worker::run_if_worker() {
        std::process::exit(code);
    }
    eprintln!("battalion-desktop was built without the gui feature");
}
