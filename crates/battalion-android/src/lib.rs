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

use battalion_desktop::host::Host;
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
    // UNIFY-4: the system picker and opener behind the shell's pickers and "open in the browser".
    battalion_desktop::boot::native_plugins(tauri::Builder::default())
        // UNIFY-2: the desktop's one command list (battalion-desktop handlers.rs): every command but `NOT_ON_MOBILE`, plus the phone's
        // own OS updater (the APK feed and Android's installer) until UNIFY-7 makes one update state machine.
        .invoke_handler(battalion_desktop::bos_handlers!(
            mobile,
            selfupdate::os_update_state,
            selfupdate::os_update_check,
            selfupdate::os_update_install,
            selfupdate::os_update_abort
        ))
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
            // UNIFY-2: the rest is the desktop's own setup (battalion-desktop boot.rs); the phone gives only what is its own.
            battalion_desktop::boot::setup(app, PhonePlatform { safe_mode, carried_dir })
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

/// UNIFY-2: what only the phone does in the shared setup: the apps its APK carries, its own OS update (the APK feed), its
/// background collection sync and its one shell window.
struct PhonePlatform {
    safe_mode: bool,
    carried_dir: std::path::PathBuf,
}

impl battalion_desktop::boot::Platform for PhonePlatform {
    fn safe_mode(&self) -> bool {
        self.safe_mode
    }

    fn before_first_run(&self) {
        // PHONE-ARMORY-1: the carried apps are written to <home>/bundled first (also in safe mode, so Repair Armory has them); then,
        // as on the desktop, each one missing, broken or older is installed from them before the first-run plan.
        match battalion_host::armory::stage_carried(&self.carried_dir, carried::CARRIED) {
            Ok(n) if n > 0 => oslog::line(format!("carried apps: {n} file(s) written to {}", self.carried_dir.display())),
            Ok(_) => {}
            Err(e) => oslog::line(format!("carried apps: {e}")),
        }
    }

    fn os_update_check(&self, app: &tauri::AppHandle, host: &Host) {
        // BOS-AND-SELFUPDATE-1: the APK feed.
        tauri::async_runtime::block_on(selfupdate::check(app, host));
    }

    fn os_update_wait(&self, _app: &tauri::AppHandle, _host: &Host) -> std::time::Duration {
        std::time::Duration::from_secs(selfupdate::feed().map(|f| f.every_secs).unwrap_or(4 * 60 * 60))
    }

    fn finish(&self, app: &mut tauri::App) -> battalion_desktop::boot::SetupResult {
        // COLL-SYNC-12: the phone's own sync rounds: a change an app made in a collection (marked by os_frame_fs) goes to each linked
        // PC once it has been quiet for sync.scanDebounceMs, and a round that could not reach a PC is tried again on its back-off
        // (pcsync::run_due). PC changes come by the pc.collection notice job (PcNotices.kt) and when an app opens.
        collsync_jni::start_scheduler(app.state::<Host>().paths.clone());
        // WINDOW-MODEL-2: the shell window is built by the one OS window builder (os_window.rs), like every desktop window. On a
        // phone the builder sets no icon (a desktop-only call), so the window is the same as before.
        battalion_desktop::os_window::builder(app, battalion_desktop::access::MAIN, WebviewUrl::App("index.html".into()), None)?.build()?;
        Ok(())
    }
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
