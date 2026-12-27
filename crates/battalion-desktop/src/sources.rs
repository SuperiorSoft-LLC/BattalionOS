// SPDX-License-Identifier: MPL-2.0
//! SOURCES-LIVE-1: the OS notices by itself that where apps come from changed, and tells every app once.
//!
//! The detection is battalion-host's [`Sources`] (no window, no app named). This runs it for a desktop or a phone:
//!
//! ```text
//! file watch (desktop)   <home>/os.json, <home>/local-repos/**, each linked folder    -> check_local (debounced)
//! rescan timer           armory.sourcesRescanMs (the phone's only local look)        -> check_local
//! remote timer           armory.sourcesPollMs + jitter; after a failed read sooner,  -> check_remote
//!                        doubling (armory.sourcesRetryMs); at start; after a resume
//!                        (a late tick, or the phone coming back); network back (Windows)
//! ```
//!
//! A change goes out as ONE event, `os://sources-changed` (`SourcesChange`: `what`, `sources`, `updates`): the shell re-reads its
//! list (the update marks) and hands it to every app frame as `{bos: 1, event: "os_sources_changed", ...}`; every app's process
//! part hears the `sources` event. Apps read the OS again when told; none polls on its own. An OS command that changes a source
//! (a local repo added, linked, renamed, removed) only nudges this runner, so there is one path for every change.

use crate::host::Host;
pub use battalion_host::armory::sources_runner::Nudge;
use battalion_host::armory::SourcesChange;
use battalion_host::oslog;
use std::sync::mpsc::Sender;
use std::sync::OnceLock;
use std::time::Instant;
use tauri::{AppHandle, Manager};

static NUDGE: OnceLock<Sender<Nudge>> = OnceLock::new();

/// Ask the runner to look (nothing happens before [`start`]).
pub fn nudge(n: Nudge) {
    if let Some(tx) = NUDGE.get() {
        let _ = tx.send(n);
    }
}

/// Start the runner for this OS (once). The runner itself is battalion-host's (`armory::sources_runner`), the same one `bos-server`
/// runs; this host tells the webviews and the apps, and feeds it the Windows network change.
pub fn start(app: AppHandle) {
    if NUDGE.get().is_some() {
        return;
    }
    let armory = app.state::<Host>().armory.clone();
    let app2 = app.clone();
    let tx = battalion_host::armory::sources_runner::start(armory, cfg!(not(bos_mobile)), move |c, t| tell(&app2, c, t));
    if NUDGE.set(tx.clone()).is_err() {
        return;
    }
    #[cfg(windows)]
    watch_network(tx);
    #[cfg(not(windows))]
    let _ = tx;
}

/// Tell the shell (it re-reads and tells every app frame) and every app's process part.
fn tell(app: &AppHandle, c: &SourcesChange, started: Instant) {
    let v = serde_json::to_value(c).unwrap_or_default();
    let _ = tauri::Emitter::emit(app, crate::events::SOURCES_CHANGED, &v);
    if let Some(d) = app.state::<Host>().cap_dispatch() {
        d.events().publish("sources", v);
    }
    // OS-LOCAL-CHANNEL-2: a local source changed (a repo added, removed, linked, renamed, or its files): the OS row's channels
    // and the local channel's offer are read again and told to the shell and the Armory (`os://os-update`).
    if c.has("local") || c.has("settings") {
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move {
            let host = app2.state::<Host>();
            crate::commands::os_sources_changed(&app2, &host).await;
        });
    }
    let ups: Vec<String> = c.updates.iter().map(|u| format!("{} {}->{}", u.id, u.installed, u.available)).collect();
    oslog::line(format!("sources: changed {:?} {:?} updates {:?} ({} ms)", c.what, c.sources, ups, started.elapsed().as_millis()));
}

/// Windows: the network came up or changed (an address was added or removed): nudge the runner.
#[cfg(windows)]
fn watch_network(tx: Sender<Nudge>) {
    std::thread::spawn(move || loop {
        // SAFETY: the synchronous form (no handle, no overlapped): it blocks this thread until an address changes.
        let r = unsafe { windows_sys::Win32::NetworkManagement::IpHelper::NotifyAddrChange(std::ptr::null_mut(), std::ptr::null()) };
        if r != 0 || tx.send(Nudge::Network).is_err() {
            return;
        }
        // OS-GAP-NET-1: every app hears the network changed (a sync app tries again now).
        crate::commands::network_changed();
    });
}

