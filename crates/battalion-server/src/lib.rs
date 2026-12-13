// SPDX-License-Identifier: MPL-2.0
//! WEB-2: `bos-server`, the OS core with no window. It starts the core through the same sequence the desktop uses
//! (`battalion_host::shell::boot`) and serves the shell's command table and events over HTTP and one WebSocket ([`gateway`]).
//! Design: `docs/web-version.md` sections 2 and 8 (WEB-2), the `/v1` wire contract in 9.1, web sign-in in 3 (WEB-3).

pub mod apps;
mod files;
pub mod firstrun;
pub mod gateway;
pub mod homeversion;
pub mod http;
#[cfg(feature = "load")]
pub mod load;
pub mod limiter;
mod peer;
mod procproxy;
pub mod sessions;
pub mod settings;
pub mod signin;
mod ws;

pub use gateway::{Gateway, Options};
pub use signin::RedirectSignIn;
pub use settings::{check_listen, login_on, WebSettings};

/// This build's version: `BOS_VERSION` when the build stamps one, else the crate's.
pub const OS_VERSION: &str = match option_env!("BOS_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// The server's hooks: a server has no window, tray, Start menu or OS updater of its own, so every hook keeps its default (an OS
/// update call is refused `not_available`; the server updates by image tag).
pub struct ServerHooks;
impl battalion_host::shell::ShellHooks for ServerHooks {}

/// WEB-APPS-1: the OS publisher key this build trusts, from the same `tauri.conf.json` the desktop reads its updater key from
/// and the image checks the bundled apps with (packaging/server/Dockerfile, verify stage). `None` when it names none.
pub fn os_public_key() -> Option<String> {
    let conf: serde_json::Value = serde_json::from_str(include_str!("../../battalion-desktop/tauri.conf.json")).ok()?;
    conf.pointer("/plugins/updater/pubkey")?.as_str().map(str::to_string).filter(|k| !k.trim().is_empty())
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
