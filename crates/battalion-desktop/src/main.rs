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
    use battalion_desktop::{commands::*, host::Host, instance};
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
    match instance::guard(&identifier, &launch, &exe, &full_argv) {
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
    let app = tauri::Builder::default()
        // Single instance: a second launch focuses the first one's main window.
        // `--open <app-id>` of that second start is handed to this run (BOS-19); the rest of its line is ignored.
        // BOS-P0-1: a start that waits (`--bos-handoff <nonce>`) is told "ack" once the window is shown and its page answered.
        // BOS-P0-2: "busy" (which gives it `handoffRebuildMs` more) only when the desktop window must be built first (it was
        // destroyed by "Run OS in background"); a window that exists answers within `handoffTimeoutMs` or is taken over.
        .plugin(tauri_plugin_single_instance::init(move |app, args, _cwd| {
            let nonce = instance::handoff_nonce(&args);
            if let Some(n) = &nonce {
                if instance::busy_on_handoff(app.get_webview_window(battalion_desktop::access::MAIN).is_some()) {
                    instance::signal(&handoff_id, n, instance::Signal::Busy);
                }
            }
            let id = handoff_id.clone();
            battalion_desktop::front::bring_main_to_front_then(app, move |a| {
                #[cfg(windows)]
                if let Some(n) = nonce {
                    instance::ack_when_alive(a, id, n, probe_ms, true);
                }
                #[cfg(not(windows))]
                let _ = (a, id, nonce);
            });
            if let Some(id) = battalion_desktop::launch::open_request(&args[args.len().min(1)..]) {
                *app.state::<Host>().open_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(id);
                let _ = tauri::Emitter::emit(app, battalion_desktop::events::OPEN_REQUEST, ());
            }
        }))
        // BOS-P0-1: the start is healthy once the desktop page has loaded and the OS ran on for `launch.healthyAfterMs`.
        .on_page_load(move |webview, payload| {
            if webview.label() != battalion_desktop::access::MAIN || !matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                return;
            }
            if page_loaded.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            oslog::line("start: the desktop page loaded");
            let p = health_paths.clone();
            std::thread::spawn(move || {
                std::thread::sleep(healthy_after);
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
        .invoke_handler(tauri::generate_handler![
            os_window_info,
            os_main_inset,
            os_list_apps,
            os_app_status,
            os_app_health,
            os_start_app,
            os_stop_app,
            os_open_app_window,
            os_close_app_window,
            os_badge,
            os_show_desktop,
            os_catalog,
            os_local_repos,
            os_local_repo_add,
            os_local_repo_rename,
            os_local_repo_remove,
            os_install_from_folder,
            os_local_repo_link,
            os_pc_repo_status,
            os_pc_repo_set,
            os_pc_repo_pair,
            os_pc_repo_pair_cancel,
            os_pc_repo_devices,
            os_pc_repo_revoke,
            os_pc_repo_reset,
            os_pc_repo_notices,
            os_pc_repo_test_notice,
            os_pc_repo_device_approve,
            os_pc_repo_approvals,
            os_pc_collection_requests,
            os_pc_collection_answer,
            battalion_desktop::sync_cmds::os_sync_status,
            battalion_desktop::sync_cmds::os_sync_set_share,
            battalion_desktop::sync_cmds::os_sync_set,
            battalion_desktop::sync_cmds::os_sync_consent,
            battalion_desktop::sync_cmds::os_sync_sheet,
            battalion_desktop::sync_cmds::os_sync_now,
            battalion_desktop::sync_cmds::os_sync_conflicts,
            battalion_desktop::sync_cmds::os_sync_resolve,
            battalion_desktop::sync_cmds::os_sync_deleted,
            battalion_desktop::sync_cmds::os_sync_restore,
            os_pc_approvals,
            os_pc_approval_answer,
            os_pc_sources,
            os_pc_pair_check,
            os_pc_pair,
            os_pc_unpair,
            os_pc_auto_update,
            os_developer_installs,
            os_personal_requests,
            os_personal_answer,
            os_action_requests,
            os_action_answer,
            os_install_app,
            os_open_login,
            os_login_done,
            os_lock,
            os_login_status,
            os_login_set,
            os_login_password_set,
            os_login_users,
            os_login_submit,
            os_users_list,
            os_users_add,
            os_users_remove,
            os_users_set_role,
            os_users_password_set,
            os_login_guest,
            os_guest_set,
            os_users_backups_list,
            os_users_backup_delete,
            os_update_app,
            os_update_later,
            os_set_app_channel,
            os_switch_app_source,
            os_update_app_local,
            os_app_back_to_release,
            os_rollback_app,
            os_remove_app,
            os_exit,
            os_first_run_retry,
            os_take_first_run_notice,
            os_app_page,
            os_frame_badge,
            os_keystore_status,
            os_keystore_create,
            os_keystore_unlock,
            os_keystore_lock,
            os_keystore_settings,
            os_frame_pick_folder,
            os_frame_pick_file,
            os_frame_phone_call,
            os_frame_open_external,
            os_frame_login_open,
            os_frame_login_close,
            os_frame_notify,
            os_notice_click,
            os_frame_fs,
            os_frame_store,
            os_frame_cap,
            os_net_origin_answer,
            os_net_grants,
            os_net_grant_revoke,
            os_path_get,
            os_path_set_folders,
            os_path_outside_terminals,
            os_terminal_open,
            os_term_attach,
            os_term_write,
            os_term_resize,
            os_frame_open_with,
            os_open_with_pick,
            os_open_with_defaults,
            os_frame_open_file_take,
            os_frame_action_take,
            os_frame_action_done,
            os_fs_info,
            os_frame_fs_close,
            os_take_open_request,
            os_take_os_notices,
            os_update_state,
            os_update_check,
            os_update_set_channel,
            os_update_install,
            os_auto_update_get,
            os_auto_update_set,
            os_telemetry_get,
            os_telemetry_range,
            os_telemetry_set,
            os_telemetry_clear,
            os_win_open,
            os_win_close,
            os_win_minimize,
            os_win_restore,
            os_win_maximize,
            os_win_focus,
            os_win_snap,
            os_win_set,
            os_win_list,
            os_frame_win_open,
            os_frame_win_close,
            os_frame_win_minimize,
            os_frame_win_restore,
            os_frame_win_maximize,
            os_frame_win_focus,
            os_frame_win_snap,
            os_frame_win_set,
            os_frame_win_list,
            os_shell_win_bounds,
            os_shell_win_pop_out,
            os_shell_win_main,
            os_shell_win,
            os_frame_armory,
            os_armory_repair
        ])
        .setup(move |app| {
            // SVC-APP-2: the OS keystore: its lock state goes to the shell (the idle lock too) and to every app; the OS session
            // locking and unlocking is told to every app, and locks the keystore when `keystore.lockOnOsLock` is on.
            battalion_desktop::commands::set_app_handle(app.handle().clone());
            battalion_desktop::terminal_win::set_app(app.handle().clone());
            battalion_desktop::commands::watch_keystore(app.handle().clone());
            // SOURCES-LIVE-1: the OS notices by itself when where apps come from changes (file watch, timers, resume, network).
            battalion_desktop::sources::start(app.handle().clone());
            let h_session = app.handle().clone();
            if !battalion_desktop::session_lock::watch(move |locked| battalion_desktop::commands::session_changed(&h_session, locked)) {
                oslog::line("keystore: the OS session lock is not watched on this system");
            }
            // UR-7: login on: the start is locked until the login window signs a person in (it covers the desktop).
            if battalion_desktop::access::shell_locked() {
                if let Err(e) = battalion_desktop::commands::open_login_window(app.handle(), true) {
                    oslog::line(format!("login: the login window could not open: {e}"));
                }
            }
            #[cfg(feature = "dev")]
            battalion_desktop::devmode::start(app.handle(), &dev_ids);
            // Apps belong to the run that started them; a leftover of an older run is stopped by its recorded pid. This runs only
            // here, in the first instance: a second start is handed to the running one by the single-instance plugin before setup and
            // must never stop that one's apps (BOS-19).
            for (id, r) in app.state::<Host>().sup.recover_all() {
                if let Err(e) = r {
                    eprintln!("recover {id}: {e:?}");
                }
            }
            // Armory progress goes to every window as an event; the shell shows it.
            let handle = app.handle().clone();
            let sink: battalion_host::armory::ProgressSink = std::sync::Arc::new(move |p| {
                let _ = tauri::Emitter::emit(&handle, battalion_desktop::events::ARMORY_PROGRESS, p);
            });
            app.state::<Host>().armory.set_progress_sink(Some(sink));
            // BOS-30: an OS update stopped the apps and wrote the list of what ran; this start (the new version, or the old one
            // after an installer that was cancelled) starts them again. Then the OS checks its own feed, and once a day after that.
            // BOS-P0-1: safe mode starts no app on its own: the resume list is dropped (one of its apps may be what failed).
            let h3 = app.handle().clone();
            std::thread::spawn(move || {
                let host = h3.state::<Host>();
                if safe_mode {
                    let dropped = host.armory.os_drop_resume();
                    if !dropped.is_empty() {
                        oslog::line(format!("safe mode: not starting {dropped:?} (they ran before the update)"));
                    }
                } else {
                    for (id, e) in host.armory.os_resume_apps() {
                        eprintln!("start {id} after the update: {e}");
                    }
                }
                // AUTO-UPDATE-1: tell the phones how the update that restarted this OS ended.
                battalion_desktop::auto_update::report_on_start(&h3, &host);
                loop {
                    tauri::async_runtime::block_on(battalion_desktop::commands::check_os_update(&h3, &host));
                    // AUTO-UPDATE-1: install what the person's "Install updates automatically" setting allows, offer the rest to the phones.
                    tauri::async_runtime::block_on(battalion_desktop::auto_update::tick(&h3, &host, "timer"));
                    // MOD-CATALOG-2: the module feeds on the same cadence, under the same "install automatically" setting.
                    if host.armory.auto_update().os {
                        host.sync_modules("timer");
                    }
                    // BOS-LOCALREPO-1: a test build may poll and install at once (always None in a release build).
                    if let Some(every) = battalion_desktop::osupdate::test_poll_secs() {
                        let offered = host.os_update.lock().unwrap_or_else(|p| p.into_inner()).available.is_some();
                        if offered {
                            if let Err(e) = tauri::async_runtime::block_on(battalion_desktop::commands::install_os_update(&h3, &host)) {
                                eprintln!("test update poll: {e}");
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_secs(every));
                        continue;
                    }
                    // AUTO-UPDATE-LIVE-1: the local channel checks every `osLocalCheckMs` (15 min), the others once a day.
                    let every = battalion_host::armory::autoupdate::check_every_secs(
                        &host.armory.os_channel(),
                        host.armory.settings().os_local_check_ms,
                        battalion_desktop::osupdate::CHECK_EVERY_SECS,
                    );
                    std::thread::sleep(std::time::Duration::from_secs(every));
                }
            });
            // UPDATE-LIVE-1: an update "Later" was chosen for applies by itself the next moment its app is idle (not in safe mode).
            let h4 = app.handle().clone();
            std::thread::spawn(move || {
                if safe_mode {
                    return;
                }
                let host = h4.state::<Host>();
                let every = std::time::Duration::from_millis(host.armory.settings().pending_check_ms.max(1000));
                loop {
                    std::thread::sleep(every);
                    tauri::async_runtime::block_on(battalion_desktop::commands::apply_pending_updates(&h4, &host));
                }
            });
            // PERSONAL-APPS-1: the inbox an agent writes requests into (a personal app waits for the person's click). Not in safe mode:
            // a request may install, update or start an app.
            let h5 = app.handle().clone();
            std::thread::spawn(move || {
                if safe_mode {
                    return;
                }
                let host = h5.state::<Host>();
                let every = std::time::Duration::from_millis(host.armory.settings().inbox_poll_ms.max(200));
                loop {
                    tauri::async_runtime::block_on(battalion_desktop::commands::process_inbox(&h5, &host));
                    std::thread::sleep(every);
                }
            });
            // PCREPO-1: share "My apps" with paired phones when the person turned it on (off by default: nothing listens).
            let pc = app.state::<Host>().pc_repo.clone();
            std::thread::spawn(move || {
                if let Some(e) = pc.start_if_enabled().error {
                    eprintln!("pc repo: {e}");
                }
            });
            // First open: install what the installer asked for (its checkbox), in the background, with progress events.
            let h2 = app.handle().clone();
            std::thread::spawn(move || {
                let host = h2.state::<Host>();
                // BOS-ARMORY-APP-1: the apps the OS carries (the Armory) first, so they are there before anything else runs.
                // BOS-P0-1: safe mode installs nothing on its own.
                if !safe_mode {
                    tauri::async_runtime::block_on(battalion_desktop::commands::ensure_bundled(&h2, &host));
                    battalion_desktop::host::run_first_run(&h2, &host);
                }
                // Start menu: one shortcut per installed app (after first run, which may have installed some).
                tauri::async_runtime::block_on(battalion_desktop::commands::sync_shortcuts(&host));
            });
            // WINDOW-MODEL-1: the OS window is built by the one builder too (the OS icon); BOS-BG-1 builds it again from the tray.
            battalion_desktop::front::build_main(app.handle())?;
            // BOS-34: the notification area icon while the OS runs: Open (the window, in front) and Exit (as Start > Exit).
            battalion_desktop::front::tray(app.handle())?;
            oslog::line("start: setup done, the desktop window is built");
            Ok(())
        })
        .build(context)
        .unwrap_or_else(|e| {
            oslog::line(format!("start: the OS could not be built: {e}"));
            panic!("build battalion-desktop: {e}")
        });
    app.run(move |handle, ev| match ev {
        // No window left is not an exit: the OS runs on for its apps until Exit.
        tauri::RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
        // Exit: every app is stopped cleanly (its stop, the timeout, then its job); then the OS goes.
        tauri::RunEvent::Exit => {
            if let Some(h) = handle.try_state::<Host>() {
                // SVC-APP-2: the keystore's keys leave memory before the apps stop.
                h.vault.lock_all();
                for (id, e) in h.armory.exit_os() {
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

#[cfg(not(feature = "gui"))]
fn main() {
    if let Some(code) = battalion_host::worker::run_if_worker() {
        std::process::exit(code);
    }
    eprintln!("battalion-desktop was built without the gui feature");
}
