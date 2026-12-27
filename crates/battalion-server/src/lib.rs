// SPDX-License-Identifier: MPL-2.0
//! WEB-2: `bos-server`, the OS core with no window. It starts the core through the same sequence the desktop uses
//! (`battalion_host::shell::boot`) and serves the shell's command table and events over HTTP and one WebSocket ([`gateway`]).
//! Design: `docs/web-version.md` sections 2 and 8 (WEB-2), the `/v1` wire contract in 9.1, web sign-in in 3 (WEB-3).

mod apphost;
pub mod apps;
mod files;
pub mod firstrun;
pub mod gateway;
pub mod homeversion;
pub mod http;
#[cfg(feature = "load")]
pub mod load;
pub mod limiter;
pub mod osapply;
mod pass;
mod peer;
mod procproxy;
pub mod sessions;
pub mod settings;
pub mod signin;
mod tunnel;
mod ws;

pub use gateway::{Gateway, Options};
pub use pass::pass;
pub use signin::RedirectSignIn;
pub use settings::{check_listen, login_on, WebSettings, TRUSTED_PROXIES_FILE};

/// This build's version: `BOS_VERSION` when the build stamps one, else the crate's.
pub const OS_VERSION: &str = match option_env!("BOS_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// The server's hooks: a server has no window, tray, Start menu or OS updater of its own, so every hook keeps its default (an OS
/// update call is refused `not_available`; the server updates by image tag).
pub struct ServerHooks;
impl battalion_host::shell::ShellHooks for ServerHooks {
    /// PEER-UPDATE-1: a server `install.sh` (or devloop.sh) set up takes OS updates from a paired computer: the folder its apply
    /// step works in is named by [`osapply::UPDATE_DIR_ENV`]. Without it: run the installer once (a program under the installer's
    /// folder), or the image is the update.
    fn os_packages(&self) -> Option<battalion_host::peerupdate::OsPackages> {
        use battalion_host::peerupdate::{ApplySeam, OsPackages};
        let dir = std::env::var_os(osapply::UPDATE_DIR_ENV).map(std::path::PathBuf::from).filter(|d| d.is_dir());
        let installed = std::env::current_exe().is_ok_and(|e| e.starts_with(osapply::INSTALL_PREFIX));
        Some(OsPackages {
            version: OS_VERSION.to_string(),
            feed: os_feed()?,
            prerelease_list: updater_conf().and_then(|u| u.get("prereleaseList")?.as_str().map(str::to_string)),
            how: if dir.is_some() || installed { "installer" } else { "image" },
            apply: dir.map(|d| ApplySeam { state_file: d.join(osapply::STATE_FILE) }),
        })
    }

    /// An OS command changed a source (a local repo added, linked, renamed, removed): the runner of [`start_sources`] looks now.
    fn sources_changed(&self, why: battalion_host::shell::SourcesChanged) {
        use battalion_host::armory::sources_runner::Nudge;
        if let Some(tx) = SOURCES_NUDGE.get() {
            let _ = tx.send(match why {
                battalion_host::shell::SourcesChanged::Local => Nudge::Local,
                battalion_host::shell::SourcesChanged::Resume => Nudge::Resume,
            });
        }
    }
}

static SOURCES_NUDGE: std::sync::OnceLock<std::sync::mpsc::Sender<battalion_host::armory::sources_runner::Nudge>> = std::sync::OnceLock::new();

/// BOS-SRV-SOURCES-1: run the live sources runner (the one the desktop runs, `battalion_host::armory::sources_runner`) on this
/// server, so a change to os.json `armory.sources`, a local repo or a remote catalog is noticed without a restart (SOURCES-LIVE-1).
/// A change is told as ONE `os://sources-changed` shell event (the shell re-reads its list) and as the `sources` event every app's
/// process part hears. Call once, after [`start_core`]; a second call is ignored.
pub fn start_sources(shell: &std::sync::Arc<battalion_host::shell::ShellApi>) {
    if SOURCES_NUDGE.get().is_some() {
        return;
    }
    let sh = shell.clone();
    let tx = battalion_host::armory::sources_runner::start(shell.core.armory.clone(), true, move |c, started| {
        let v = serde_json::to_value(c).unwrap_or_default();
        sh.emit(battalion_host::shell::events::SOURCES_CHANGED, v.clone());
        if let Some(d) = sh.core.cap_dispatch() {
            d.events().publish("sources", v);
        }
        let ups: Vec<String> = c.updates.iter().map(|u| format!("{} {}->{}", u.id, u.installed, u.available)).collect();
        battalion_host::oslog::line(format!("sources: changed {:?} {:?} updates {:?} ({} ms)", c.what, c.sources, ups, started.elapsed().as_millis()));
    });
    let _ = SOURCES_NUDGE.set(tx);
}

/// RUNNING-TRUTH-1: the first step of a server start, before anything is served or installed: settle what the last run left. A
/// server has no clean end (`docker stop`, a kill, a crash are all one to it), so the owner's apps that were up go on the resume
/// list ([`battalion_host::armory::Armory::os_recover_at_start`], as on the desktop), and every person's leftover worker is
/// ended. Start the apps on the list with [`resume_apps`].
pub fn recover_apps(shell: &battalion_host::shell::ShellApi) {
    for (id, r) in shell.core.armory.os_recover_at_start() {
        if let Err(e) = r {
            battalion_host::oslog::line(format!("bos-server: recover {id}: {e}"));
        }
    }
    for (uid, id, e) in shell.core.sups.recover_users() {
        battalion_host::oslog::line(format!("bos-server: recover {id} of {}: {e}", uid.as_str()));
    }
}

/// RUNNING-TRUTH-1: start the owner's apps that ran when the last run ended, on a thread of its own (an app may take its whole
/// ready time, and the gateway does not wait for it). Another person's apps start when they open them.
pub fn resume_apps(shell: &std::sync::Arc<battalion_host::shell::ShellApi>) -> std::io::Result<std::thread::JoinHandle<()>> {
    let armory = shell.core.armory.clone();
    std::thread::Builder::new().name("bos-resume-apps".into()).spawn(move || {
        for (id, e) in armory.os_resume_apps() {
            battalion_host::oslog::line(format!("bos-server: start {id} again: gave up: {e}"));
        }
    })
}

/// MOD-HEADLESS-1: the module feed timer of a headless host: the same sync the desktop runs on its OS-update cadence
/// (`ShellApi::sync_modules`, feeds = os.json `armory.moduleFeeds` or the local repos' `modules-index.json`), only while
/// `armory.autoUpdate.os` is on, every `modules.feedSyncMs` (read each round; 0 = the start-up sync is the only one). A newer
/// signed module is swapped in live, its state kept. Start once, after [`start_core`]; the thread ends when the shell is dropped.
pub fn start_module_feeds(shell: &std::sync::Arc<battalion_host::shell::ShellApi>) -> std::thread::JoinHandle<()> {
    let sh = std::sync::Arc::downgrade(shell);
    std::thread::Builder::new()
        .name("bos-module-feeds".into())
        .spawn(move || loop {
            let Some(shell) = sh.upgrade() else { return };
            let wait = battalion_host::modules::ModuleSettings::load(&shell.core.paths).feed_sync_ms;
            drop(shell);
            if wait == 0 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(wait));
            let Some(shell) = sh.upgrade() else { return };
            if shell.core.armory.auto_update().os {
                shell.core.sync_modules_now("timer");
            }
        })
        .expect("the module feed timer starts")
}

/// ENGINE-ACTIONS-1: the action requests an agent writes into the inbox, answered with no window: each is staged for the
/// person (the prompt events a client shows, the phones' approval) and, once handed (a read, or a write after Allow), called on
/// the app's engine (manifest `actionCall`). Every `armory.inboxPollMs`. Other inbox requests (a personal app) wait for a host
/// with a person's window. Start once, after [`start_core`]; the thread ends when the shell is dropped.
pub fn start_action_inbox(shell: &std::sync::Arc<battalion_host::shell::ShellApi>) -> std::thread::JoinHandle<()> {
    let sh = std::sync::Arc::downgrade(shell);
    std::thread::Builder::new()
        .name("bos-action-inbox".into())
        .spawn(move || loop {
            let Some(shell) = sh.upgrade() else { return };
            shell.action_inbox_tick();
            let wait = shell.core.armory.settings().inbox_poll_ms.max(1);
            drop(shell);
            std::thread::sleep(std::time::Duration::from_millis(wait));
        })
        .expect("the action inbox timer starts")
}

const TAURI_CONF: &str = include_str!("../../battalion-desktop/tauri.conf.json");

/// The desktop's updater section: the feed, the channel list and the key.
fn updater_conf() -> Option<serde_json::Value> {
    let conf: serde_json::Value = serde_json::from_str(TAURI_CONF).ok()?;
    conf.get("plugins")?.get("updater").cloned()
}

/// PEER-UPDATE-1: the OS feed and key this build reads, for the server bundle's platform.
pub fn os_feed() -> Option<battalion_host::armory::osupdate::OsFeed> {
    let url = updater_conf()?.pointer("/endpoints/0")?.as_str()?.to_string();
    Some(battalion_host::armory::osupdate::OsFeed { url, pubkey: os_public_key()?, platform: battalion_host::osupdate::SERVER_PLATFORM_KEY.into() })
}

/// WEB-APPS-1: the OS publisher key this build trusts, from the same `tauri.conf.json` the desktop reads its updater key from
/// and the image checks the bundled apps with (packaging/server/Dockerfile, verify stage). `None` when it names none.
pub fn os_public_key() -> Option<String> {
    updater_conf()?.get("pubkey")?.as_str().map(str::to_string).filter(|k| !k.trim().is_empty())
}

/// ARMORY-SRV-1: the same plan the Windows installer lays down as `first-run.json` and the Android app carries (AND-2), compiled
/// in: one list of default catalog sources for every build, no second copy.
pub const DEFAULT_PLAN: &str = include_str!("../../../packaging/first-run.json");

/// ARMORY-SRV-1: seed the default Armory sources ([`DEFAULT_PLAN`] `sources`) into os.json `armory.sources` while it names
/// none, so a fresh (or older, never-configured) server home browses the same store as the desktop. A source list the person
/// set is never replaced, and a corrupt os.json is left as it was (an error). Call before [`start_core`]: the Armory reads
/// os.json at start. Only the sources: the plan's apps are the desktop installer's choice, a server installs its `--bundled` apps.
pub fn seed_default_sources(paths: &battalion_host::Paths) -> std::io::Result<bool> {
    battalion_host::firstrun::seed_source_list(paths, &battalion_host::firstrun::plan_sources(DEFAULT_PLAN))
}

/// Start the core on `paths` (no windows; the capability server for app process parts; the shared prompters, which tell the
/// shell's clients through the event log).
pub fn start_core(paths: battalion_host::Paths) -> battalion_host::shell::boot::Booted {
    use battalion_host::shell::boot::{boot, Boot, Prompts};
    boot(
        paths,
        Boot {
            os_version: OS_VERSION.to_string(),
            // No OS update key in a shipped server build yet: the built-in slots serve, no module file loads (WEB-8 bundles them).
            // DEV-LOOP-1: a build with feature `wasm` (a dev server only) trusts the OS publisher key for modules, so a module
            // signed with it swaps in live (`modules.watchMs`).
            module_key: if cfg!(feature = "wasm") { os_public_key().and_then(|k| battalion_host::armory::trust::key_line(&k)).unwrap_or_default() } else { String::new() },
            // WEB-APPS-1: the OS publisher key (the desktop's: tauri.conf.json `plugins.updater.pubkey`), so the bundled Armory,
            // signed with it, holds `armory.manage` here as on the desktop.
            trust_os_key: os_public_key(),
            serve_caps: true,
            extra_caps: None,
            prompts: Prompts::default(),
            hooks: Box::new(ServerHooks),
        },
    )
}
