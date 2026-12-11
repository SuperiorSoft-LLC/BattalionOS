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

/// Start the core on `paths` (no windows; the capability server for app process parts; the shared prompters, which tell the
/// shell's clients through the event log).
pub fn start_core(paths: battalion_host::Paths) -> battalion_host::shell::boot::Booted {
    use battalion_host::shell::boot::{boot, Boot, Prompts};
    boot(
        paths,
        Boot {
            os_version: OS_VERSION.to_string(),
            // No OS update key in a server build yet: the built-in slots serve, no module file loads (WEB-8 bundles them).
            module_key: String::new(),
            trust_os_key: None,
            serve_caps: true,
            extra_caps: None,
            prompts: Prompts::default(),
            hooks: Box::new(ServerHooks),
        },
    )
}
