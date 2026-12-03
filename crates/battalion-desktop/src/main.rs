// SPDX-License-Identifier: MPL-2.0
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "gui")]
fn main() {
    // An app worker (this same program, started by the OS with an internal argument) runs one app's
    // library and nothing else: before any window code.
    if let Some(code) = battalion_host::worker::run_if_worker() {
        std::process::exit(code);
    }
    use battalion_desktop::{commands::*, host::Host};
    use battalion_host::Paths;
    use tauri::Manager;

    // A stale WebView2 registration (Windows Sandbox's image has one) would leave the window blank white.
    if let Some(dir) = battalion_desktop::webview2::apply_fallback() {
        eprintln!("webview2: registered runtime folder is missing; using {}", dir.display());
    }
    let paths = Paths::from_env().unwrap_or_else(|| Paths::new(std::env::temp_dir().join("battalion-os")));
    let _ = paths.ensure();
    // The installer's first-run.json may name the catalog; seed it before the Armory reads os.json.
    if let Some(plan) = battalion_host::firstrun::plan_path_beside_exe() {
        if let Err(e) = battalion_host::firstrun::seed_sources(&paths, &plan) {
            eprintln!("first run: {e}");
        }
    }
    // BOS-31, developer builds only: `--dev-app <folder> [--dev-url <loopback url>]` (repeatable) takes an app from its folder.
    #[cfg(feature = "dev")]
    let dev_ids = battalion_desktop::devmode::register_from_args(&paths, &std::env::args().skip(1).collect::<Vec<_>>());
    let host = Host::new(paths);
    // Started with `--open <app-id>` (a shortcut, the command line): the shell opens that app when it has loaded.
    let argv: Vec<String> = std::env::args().skip(1).collect();
    *host.open_request.lock().unwrap() = battalion_desktop::launch::open_request(&argv);
    // BOS-34: a second start is the process Windows lets take the foreground; it hands that right on before the
    // single-instance plugin signals the running OS, so the running one may bring its window to the front.
    battalion_desktop::front::allow_any_to_take_foreground();
    let app = tauri::Builder::default()
        // Single instance: a second launch focuses the first one's main window.
        // `--open <app-id>` of that second start is handed to this run (BOS-19); the rest of its line is ignored.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            battalion_desktop::front::bring_main_to_front(app);
            if let Some(id) = battalion_desktop::launch::open_request(&args[args.len().min(1)..]) {
                *app.state::<Host>().open_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(id);
                let _ = tauri::Emitter::emit(app, battalion_desktop::events::OPEN_REQUEST, ());
            }
        }))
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
            os_pc_approvals,
            os_pc_approval_answer,
            os_pc_services,
            os_pc_services_answer,
            os_pc_sources,
            os_pc_pair_check,
            os_pc_pair,
            os_pc_unpair,
            os_pc_auto_update,
            os_personal_requests,
            os_personal_answer,
            os_action_requests,
            os_action_answer,
            os_install_app,
            os_open_login,
            os_login_done,
            os_update_app,
            os_update_later,
            os_set_app_channel,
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
            os_frame_pick_folder,
            os_frame_pick_file,
            os_frame_phone_call,
            os_frame_open_external,
            os_frame_login_open,
            os_frame_login_close,
            os_frame_notify,
            os_frame_fs,
            os_frame_store,
            os_frame_open_with,
            os_open_with_pick,
            os_open_with_defaults,
            os_frame_open_file_take,
            os_frame_action_take,
            os_frame_action_done,
            os_fs_info,
            os_frame_fs_close,
            os_take_open_request,
            os_update_state,
            os_update_check,
            os_update_set_channel,
            os_update_install,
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
            os_frame_services,
            os_armory_repair
        ])
        .setup(move |app| {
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
            let h3 = app.handle().clone();
            std::thread::spawn(move || {
                let host = h3.state::<Host>();
                for (id, e) in host.armory.os_resume_apps() {
                    eprintln!("start {id} after the update: {e}");
                }
                loop {
                    tauri::async_runtime::block_on(battalion_desktop::commands::check_os_update(&h3, &host));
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
                    std::thread::sleep(std::time::Duration::from_secs(battalion_desktop::osupdate::CHECK_EVERY_SECS));
                }
            });
            // UPDATE-LIVE-1: an update "Later" was chosen for applies by itself the next moment its app is idle.
            let h4 = app.handle().clone();
            std::thread::spawn(move || {
                let host = h4.state::<Host>();
                let every = std::time::Duration::from_millis(host.armory.settings().pending_check_ms.max(1000));
                loop {
                    std::thread::sleep(every);
                    tauri::async_runtime::block_on(battalion_desktop::commands::apply_pending_updates(&h4, &host));
                }
            });
            // PERSONAL-APPS-1: the inbox an agent writes requests into (a personal app waits for the person's click).
            let h5 = app.handle().clone();
            std::thread::spawn(move || {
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
            // CM-A7: the embedded Cloud Manager for This PC: its events go to the shell, and its watcher reconciles each time Docker
            // Desktop answers (the first time at start) and follows Docker's events for its containers.
            #[cfg(not(target_os = "android"))]
            if let Some(s) = app.state::<Host>().services.clone() {
                s.set_events(std::sync::Arc::new(battalion_desktop::commands::ServicesEvents(app.handle().clone())));
                s.spawn_watcher();
            }
            // First open: install what the installer asked for (its checkbox), in the background, with progress events.
            let h2 = app.handle().clone();
            std::thread::spawn(move || {
                let host = h2.state::<Host>();
                // BOS-ARMORY-APP-1: the apps the OS carries (the Armory) first, so they are there before anything else runs.
                tauri::async_runtime::block_on(battalion_desktop::commands::ensure_bundled(&h2, &host));
                battalion_desktop::host::run_first_run(&h2, &host);
                // Start menu: one shortcut per installed app (after first run, which may have installed some).
                tauri::async_runtime::block_on(battalion_desktop::commands::sync_shortcuts(&host));
            });
            // WINDOW-MODEL-1: the OS window is built by the one builder too (the OS icon); BOS-BG-1 builds it again from the tray.
            battalion_desktop::front::build_main(app.handle())?;
            // BOS-34: the notification area icon while the OS runs: Open (the window, in front) and Exit (as Start > Exit).
            battalion_desktop::front::tray(app.handle())?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("build battalion-desktop");
    app.run(|handle, ev| match ev {
        // No window left is not an exit: the OS runs on for its apps until Exit.
        tauri::RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
        // Exit: every app is stopped cleanly (its stop, the timeout, then its job); then the OS goes.
        tauri::RunEvent::Exit => {
            if let Some(h) = handle.try_state::<Host>() {
                // CM-K1: the vault's keys leave memory before the apps stop.
                h.vault.lock();
                for (id, e) in h.armory.exit_os() {
                    eprintln!("stop {id} at exit: {e}");
                }
            }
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
