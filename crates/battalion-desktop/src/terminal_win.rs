// SPDX-License-Identifier: MPL-2.0
//! BOS-TERM-1: the BattalionOS terminal windows. Each session of [`battalion_host::terminal::Terminals`] is drawn in an OS window of
//! its own, `term-<id>` (the bundled terminal.html: the OS window bar and xterm.js), built by the one window builder. The window
//! hears its session's output as `os://term` and sends keys and its size back (`os_term_*`, its own session only); closing it ends
//! the program and everything it started. Desktop only: a phone has no pseudo terminal.

use battalion_host::terminal::{SessionInfo, TerminalCap, TerminalSettings, Terminals};
use battalion_host::Paths;
use std::sync::{Arc, OnceLock};
use tauri::{AppHandle, Manager, WebviewUrl};

/// The page a terminal window loads (bundled with the shell).
pub const PAGE: &str = "terminal.html";
/// What the window hears: `{data}` (base64 of the bytes printed) or `{exit}` (the exit code, `null` when unknown).
pub const EVENT: &str = "os://term";
/// The size a terminal window opens at (logical pixels) and the smallest it may get.
pub const WIDTH: f64 = 920.0;
pub const HEIGHT: f64 = 580.0;
pub const MIN_WIDTH: f64 = 360.0;
pub const MIN_HEIGHT: f64 = 200.0;

static TERMINALS: OnceLock<Arc<Terminals>> = OnceLock::new();
static APP: OnceLock<AppHandle> = OnceLock::new();

/// The OS's terminals (one set, started with the capabilities).
pub fn terminals(paths: &Paths) -> Arc<Terminals> {
    TERMINALS.get_or_init(|| Terminals::new(paths.clone(), TerminalSettings::load(paths))).clone()
}

/// The terminals once started (`None` before).
pub fn started() -> Option<Arc<Terminals>> {
    TERMINALS.get().cloned()
}

/// The app the windows are built in (set once at setup).
pub fn set_app(app: AppHandle) {
    let _ = APP.set(app);
}

/// `terminal.*` for the apps (process part and page): the session opens in a terminal window.
pub fn capability(paths: &Paths) -> TerminalCap {
    TerminalCap::new(terminals(paths), Arc::new(|i: &SessionInfo| open_window(i)))
}

/// The window of session `id` of person `uid`.
pub fn label(id: u64, uid: &str) -> String {
    crate::access::person_label(&format!("{}{id}", crate::access::TERM_PREFIX), uid)
}

/// Show session `info` in a terminal window of its own. Closing the window ends the session.
pub fn open_window(info: &SessionInfo) -> Result<(), String> {
    let app = APP.get().ok_or("the desktop is not ready")?;
    let id = info.id;
    let title = match info.owner.as_str() {
        "os" => info.title.clone(),
        app_id => format!("{} ({app_id})", info.title),
    };
    let w = crate::os_window::builder(app, &label(id, &info.user), WebviewUrl::App(PAGE.into()), None)?
        .title(&title)
        .decorations(false)
        .inner_size(WIDTH, HEIGHT)
        .min_inner_size(MIN_WIDTH, MIN_HEIGHT);
    // BOS-TERM-2, developer builds: the same web data folder as the desktop window (front.rs), so the window shares its browser
    // process and stays inside the dev data folder.
    #[cfg(feature = "dev")]
    let w = w.data_directory(app.state::<crate::host::Host>().paths.webview_os_dir());
    let w = w
        .build()
        .map_err(|e| e.to_string())?;
    w.on_window_event(move |e| {
        if matches!(e, tauri::WindowEvent::Destroyed) {
            if let Some(t) = started() {
                let _ = t.kill(id);
            }
        }
    });
    // LOCK-PERSON-1: one opened by a program of someone who is away waits for them, and takes nobody's keys.
    if !crate::cover::hidden(w.label()) {
        let _ = w.set_focus();
    }
    Ok(())
}

/// The window `label` (its session's) hears every event from now on (see [`EVENT`]).
pub fn sink(app: AppHandle, label: String) -> battalion_host::terminal::Sink {
    use base64::Engine;
    use tauri::Emitter;
    Arc::new(move |e| {
        let payload = match e {
            battalion_host::terminal::TermEvent::Output(b) => serde_json::json!({ "data": base64::engine::general_purpose::STANDARD.encode(b) }),
            battalion_host::terminal::TermEvent::Exit(c) => serde_json::json!({ "exit": c }),
        };
        if let Some(w) = app.get_webview_window(&label) {
            let _ = w.emit_to(tauri::EventTarget::webview_window(&label), EVENT, payload);
        }
    })
}
