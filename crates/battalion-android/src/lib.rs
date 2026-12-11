// SPDX-License-Identifier: MPL-2.0
//! BattalionOS on Android (AND-1). One signed Android app that is the OS: the same shell page, Armory and app state
//! machine as the desktop (battalion-desktop's commands). What differs is only what a phone has:
//! - an app runs as its page (the page runner in battalion-host); the Armory refuses native content and `init`;
//! - one window (the shell); app pages open in its app area, as on the desktop;
//! - no tray, no single-instance plugin, no Start menu shortcuts;
//! - its own update: the APK feed and Android's installer (BOS-AND-SELFUPDATE-1, `selfupdate.rs`).

pub mod collsync_jni;
pub mod selfupdate;
/// PHONE-ARMORY-1: the apps this build carries (build.rs, from BOS_BUNDLED_DIR); empty in a dev build.
/// OS-MODULES-1: the signed OS modules this APK carries (build.rs, BOS_MODULES_DIR); empty in a dev build without them.
pub mod carried_modules {
    include!(concat!(env!("OUT_DIR"), "/carried_modules.rs"));

    /// Write them under `<dir>/modules/<id>/<version>/` (a file already there with the same bytes is left alone). The host's
    /// `lay_down_bundled` then installs each one that verifies under the OS key. Runs before the host starts, so the first start serves them.
    pub fn stage(dir: &std::path::Path) -> std::io::Result<usize> {
        stage_files(dir, CARRIED_MODULES)
    }

    /// [`stage`] over any list (a test passes its own): `(path under modules/, bytes)`.
    pub fn stage_files(dir: &std::path::Path, files: &[(&str, &[u8])]) -> std::io::Result<usize> {
        let mut n = 0;
        for (rel, bytes) in files {
            let path = dir.join("modules").join(rel);
            if std::fs::read(&path).is_ok_and(|b| b == *bytes) {
                continue;
            }
            std::fs::create_dir_all(path.parent().expect("a module file has a folder"))?;
            std::fs::write(&path, bytes)?;
            n += 1;
        }
        Ok(n)
    }
}

pub mod carried {
    include!(concat!(env!("OUT_DIR"), "/carried.rs"));
}
#[cfg(target_os = "android")]
mod notices_jni;
#[cfg(target_os = "android")]
mod shell_jni;

use battalion_desktop::{commands::*, host::Host};
use battalion_host::{boot, oslog, Paths};
use tauri::{Manager, WebviewUrl};

/// BOS-AND-SAFE-1 proof builds only (cargo feature `crash-test`): `BOS_CRASH_TEST=<layer>` at build time makes that layer fail
/// on every start. A release build has no such door: without the feature this is empty.
#[allow(unused_variables)]
fn crash_test(layer: &str) {
    #[cfg(feature = "crash-test")]
    if option_env!("BOS_CRASH_TEST") == Some(layer) {
        panic!("BOS-AND-SAFE-1 crash test: a Rust panic in the {layer} setup");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // AND-UPD-1: the Armory app's OS update calls go to the phone's updater (selfupdate.rs), not the desktop's installer.
    selfupdate::register();
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            os_window_info,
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
            os_install_app,
            os_open_login,
            os_login_done,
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
            os_frame_pick_folder,
            os_frame_pick_file,
            os_frame_phone_call,
            os_frame_open_external,
            os_frame_login_open,
            os_frame_login_close,
            os_take_open_request,
            // FS-API-AND-1: the OS file API, the app store and open-with on the phone (the same commands as the desktop).
            os_frame_fs,
            os_frame_fs_close,
            os_fs_info,
            os_frame_store,
            os_frame_open_with,
            os_open_with_pick,
            os_open_with_defaults,
            os_frame_open_file_take,
            // PHONE-PICKER-BUG-1 add-on: the OS capabilities of an app's page on the phone (keystore.*, net.*, schedule.*: OS-GAP-NET-1's
            // os_cap_call), the origin sheet and Settings > Connections, and the keystore sheet the page's keystore.* unlocks through.
            os_frame_cap,
            os_net_origin_answer,
            os_net_grants,
            os_net_grant_revoke,
            os_keystore_status,
            os_keystore_create,
            os_keystore_unlock,
            os_keystore_lock,
            os_keystore_settings,
            // PCREPO-4: "Your PC", the paired PC as an Armory source.
            os_pc_sources,
            os_pc_pair_check,
            os_pc_pair,
            os_pc_unpair,
            os_pc_auto_update,
            // DEV-INSTALL-1: Developer installs (the test apps of the paired PC's local repos).
            os_developer_installs,
            // DEV-INSTALL-1: install an app from a package file handed over by open with, share or the picker (MainActivity bosPackage).
            os_install_from_folder,
            // REMOTE-APPROVE-1: approve or decline the PC's install requests from this phone.
            os_pc_approvals,
            os_pc_approval_answer,
            // PHONE-ARMORY-1: the Armory app's page calls (as on the desktop) and "Repair Armory" from the OS's own copy.
            os_frame_armory,
            os_armory_repair,
            // COLL-SYNC-12: collection sync on the phone, the desktop's own commands (one source, battalion-desktop/src/sync_cmds.rs):
            // the consent sheet an opened app asks (`os_sync_sheet` runs pcsync::on_app_open), Settings > Sync, the pick sheet,
            // deleted/Restore, the off switch and Sync now. The ACL already grants them (the shared COMMANDS list).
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
            selfupdate::os_update_state,
            selfupdate::os_update_check,
            selfupdate::os_update_install,
            selfupdate::os_update_abort
        ])
        .setup(|app| {
            // The OS home is the app's own private storage (`<data>/os`); nothing outside it.
            let paths = Paths::new(app.path().app_data_dir()?.join("os"));
            paths.ensure()?;
            // BOS-AND-SAFE-1: the OS log (<data>/os/logs/os.log) with its panic hook first, so a start that fails leaves evidence the
            // recovery screen can send. The Kotlin crash guard (CrashGuard.kt) already counted this start in boot.json before the
            // library loaded; this side only reads its plan (safe mode when the person chose it on the recovery screen).
            let _ = oslog::init(&paths);
            oslog::line(format!("start: BattalionOS {} on Android, home {}", app.package_info().version, paths.root().display()));
            crash_test("rust");
            let plan = boot::adopt(&paths);
            if plan.safe_mode {
                oslog::line(format!("start: SAFE MODE after {} failed starts in a row; no app starts on its own; held: {:?}", plan.failed_before, plan.hold));
            }
            let safe_mode = plan.safe_mode;
            // UR-2: the owner's data under users/owner/ (once, backup first; a refusal leaves legacy mode), before anything reads it.
            if let Some(n) = battalion_host::usermigrate::at_start(&paths) {
                oslog::line(format!("notice: {n}"));
            }
            // AND-2: the same public catalog as the Windows installer's first-run.json (data, carried in the build; a
            // phone has no folder beside an exe). Seeded only while os.json names no source; a source set by hand stays.
            const PLAN: &str = include_str!("../../../packaging/first-run.json");
            let sources = battalion_host::firstrun::plan_sources(PLAN);
            if let Err(e) = battalion_host::firstrun::seed_source_list(&paths, &sources) {
                eprintln!("catalog sources: {e}");
            }
            // PHONE-ARMORY-1: the apps this build carries live in <home>/bundled (a phone has no folder beside an exe); the
            // desktop's ensure / Repair Armory read them there.
            let carried_dir = paths.system_file(battalion_host::armory::BUNDLED_DIR);
            battalion_desktop::host::set_bundled_dir(carried_dir.clone());
            match carried_modules::stage(&carried_dir) {
                Ok(n) if n > 0 => oslog::line(format!("carried modules: {n} file(s) written to {}", carried_dir.join("modules").display())),
                Ok(_) => {}
                Err(e) => oslog::line(format!("carried modules: {e}")),
            }
            // BOS-DEFAULT-INF: the plan's apps are installed on the first open, as on the desktop (once; a removed app stays removed).
            let host = Host::new(paths, &app.package_info().version.to_string()).with_first_run_plan(PLAN);
            if let Some(id) = &plan.hold {
                host.sup.hold(id);
            }
            app.manage(host);
            // PHONE-PICKER-BUG-1 add-on: a page's keystore.* / net.* prompts and schedule wakes reach the shell through the app handle
            // (as on the desktop), and the keystore's lock state (the idle lock too) goes to the shell and every page.
            battalion_desktop::commands::set_app_handle(app.handle().clone());
            battalion_desktop::commands::watch_keystore(app.handle().clone());
            for (id, r) in app.state::<Host>().sup.recover_all() {
                if let Err(e) = r {
                    eprintln!("recover {id}: {e:?}");
                }
            }
            let handle = app.handle().clone();
            let sink: battalion_host::armory::ProgressSink = std::sync::Arc::new(move |p| {
                let _ = tauri::Emitter::emit(&handle, battalion_desktop::events::ARMORY_PROGRESS, p);
            });
            app.state::<Host>().armory.set_progress_sink(Some(sink));
            // SOURCES-LIVE-1: the OS notices source changes by itself: a timer reads the local and the remote sources (no file watch
            // on a phone) and coming back to the front reads them at once (below).
            battalion_desktop::sources::start(app.handle().clone());
            // BOS-AND-SAFE-1: safe mode installs nothing on its own (as on the desktop).
            // PHONE-ARMORY-1: the carried apps are written to <home>/bundled first (also in safe mode, so Repair Armory has them),
            // then, as on the desktop, each one missing, broken or older is installed from them before the first-run plan.
            let h2 = app.handle().clone();
            std::thread::spawn(move || {
                match battalion_host::armory::stage_carried(&carried_dir, carried::CARRIED) {
                    Ok(n) if n > 0 => oslog::line(format!("carried apps: {n} file(s) written to {}", carried_dir.display())),
                    Ok(_) => {}
                    Err(e) => oslog::line(format!("carried apps: {e}")),
                }
                if !safe_mode {
                    let host = h2.state::<Host>();
                    tauri::async_runtime::block_on(battalion_desktop::commands::ensure_bundled(&h2, &host));
                    battalion_desktop::host::run_first_run(&h2, &host);
                }
            });
            // BOS-AND-SELFUPDATE-1: an OS update stopped the apps and wrote what ran; this start (the new version, or the old one
            // when Android's install did not happen) starts them again. Then the OS reads its own feed, and every few hours after.
            let h3 = app.handle().clone();
            std::thread::spawn(move || {
                let host = h3.state::<Host>();
                // BOS-AND-SAFE-1: safe mode starts no app on its own; the update check below still runs (the way out of a bad build).
                if safe_mode {
                    let dropped = host.armory.os_drop_resume();
                    if !dropped.is_empty() {
                        oslog::line(format!("safe mode: not starting {dropped:?} (they ran before the update)"));
                    }
                } else {
                    for (id, e) in host.armory.os_resume_apps() {
                        oslog::line(format!("start {id} after the update: {e}"));
                    }
                }
                let every = selfupdate::feed().map(|f| f.every_secs).unwrap_or(4 * 60 * 60);
                loop {
                    tauri::async_runtime::block_on(selfupdate::check(&h3, &host));
                    // MOD-CATALOG-2: the module feeds on the same cadence, under the same "install automatically" setting.
                    if host.armory.auto_update().os {
                        host.sync_modules("timer");
                    }
                    std::thread::sleep(std::time::Duration::from_secs(every));
                }
            });
            // COLL-SYNC-12: the phone's own sync rounds: a change an app made in a collection (marked by os_frame_fs) goes to each
            // linked PC once it has been quiet for sync.scanDebounceMs, and a round that could not reach a PC is tried again on its
            // back-off (pcsync::run_due). PC changes come by the pc.collection notice job (PcNotices.kt) and when an app opens.
            collsync_jni::start_scheduler(app.state::<Host>().paths.clone());
            // WINDOW-MODEL-2: the shell window is built by the one OS window builder (os_window.rs), like every desktop window.
            // On a phone the builder sets no icon (a desktop-only call), so the window is the same as before.
            battalion_desktop::os_window::builder(app, battalion_desktop::access::MAIN, WebviewUrl::App("index.html".into()), None)?.build()?;
            oslog::line("start: setup done, the shell window is built");
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("build BattalionOS")
        .run(|_, ev| {
            // SOURCES-LIVE-1: the phone came back to the front: read the sources now (a catalog may have changed meanwhile).
            if let tauri::RunEvent::Resumed = ev {
                battalion_desktop::sources::nudge(battalion_desktop::sources::Nudge::Resume);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::carried_modules::stage_files;
    use battalion_host::armory::devicekey::DeviceKey;
    use battalion_host::{modhost, Paths};

    /// MOD-BASE-1: the phone's first start. `stage_files` writes the carried modules under `<home>/bundled/modules`, then the same
    /// `lay_down_bundled` the desktop calls (via `module_caps`, pointed there by `set_bundled_dir`) installs each that verifies.
    #[test]
    fn the_phone_stages_its_carried_modules_and_lays_them_down_like_the_desktop() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path().join("home"));
        paths.ensure().unwrap();
        let key = DeviceKey::generate().unwrap();
        let manifest = r#"{"id":"notices","version":"1.1.0","category":"notifications","prefix":"notices.","provides":[{"api":"bos.notices","version":"1.0.0"}],"runtime":"wasm","entry":"module.wasm"}"#;
        let wasm = b"\0asm\x01\0\0\0".to_vec();
        let sig = key.sign(&wasm, "t");
        let files: Vec<(&str, &[u8])> = vec![("notices/1.1.0/module.json", manifest.as_bytes()), ("notices/1.1.0/module.wasm", &wasm), ("notices/1.1.0/module.wasm.minisig", sig.as_bytes())];
        let carried = paths.root().join(battalion_host::armory::BUNDLED_DIR);
        assert_eq!(stage_files(&carried, &files).unwrap(), 3);
        assert_eq!(stage_files(&carried, &files).unwrap(), 0, "a file already there with the same bytes is left alone");
        let laid = modhost::lay_down_bundled(&paths, &key.public_line(), &carried.join("modules"));
        assert_eq!(laid.len(), 1, "{laid:?}");
        assert!(laid[0].1.is_ok(), "{laid:?}");
        assert!(paths.root().join("modules/notices/1.1.0/module.json").exists(), "installed under <home>/modules");
        let wrong = Paths::new(home.path().join("other"));
        wrong.ensure().unwrap();
        assert!(modhost::lay_down_bundled(&wrong, &DeviceKey::generate().unwrap().public_line(), &carried.join("modules"))[0].1.is_err(), "a module the OS key does not verify is not installed");
    }
}
