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
use battalion_host::armory::{Settings, Sources, SourcesChange};
use battalion_host::oslog;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tauri::{AppHandle, Manager};

/// Why the runner should look now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nudge {
    /// A local source may have changed (a file event, an OS command).
    Local,
    /// Read the remote sources now (the phone came back to the front).
    Resume,
    /// The network changed: read the remote sources if the last read failed or is not recent.
    Network,
}

static NUDGE: OnceLock<Sender<Nudge>> = OnceLock::new();

/// Ask the runner to look (nothing happens before [`start`]).
pub fn nudge(n: Nudge) {
    if let Some(tx) = NUDGE.get() {
        let _ = tx.send(n);
    }
}

/// Start the runner for this OS (once).
pub fn start(app: AppHandle) {
    let (tx, rx) = channel::<Nudge>();
    if NUDGE.set(tx.clone()).is_err() {
        return;
    }
    let armory = app.state::<Host>().armory.clone();
    let sources = Arc::new(Sources::new(armory.clone()));
    #[cfg(windows)]
    watch_network(tx.clone());
    std::thread::spawn(move || {
        sources.prime();
        #[cfg(not(target_os = "android"))]
        let mut watch = FileWatch::new(sources.clone(), tx.clone());
        #[cfg(not(target_os = "android"))]
        if let Some(w) = watch.as_mut() {
            w.sync(sources.watch_targets());
        }
        let mut st = Settings::load(armory.paths());
        let mut failures: u32 = 0;
        let mut last_remote: Option<Instant> = None;
        let mut next_local = Instant::now() + ms(st.sources_rescan_ms);
        let mut next_remote = Instant::now();
        loop {
            let planned = next_local.min(next_remote).saturating_duration_since(Instant::now());
            let (wall0, mono0) = (SystemTime::now(), Instant::now());
            let first = rx.recv_timeout(planned);
            let (mut local, mut remote) = (false, false);
            let take = |n: Nudge, local: &mut bool, remote: &mut bool| match n {
                Nudge::Local => *local = true,
                Nudge::Resume => *remote = true,
                Nudge::Network => *remote |= failures > 0 || last_remote.is_none_or(|t| t.elapsed() >= ms(st.sources_retry_ms)),
            };
            match first {
                Ok(n) => {
                    take(n, &mut local, &mut remote);
                    // A burst of file events is one change.
                    let until = Instant::now() + ms(st.sources_debounce_ms);
                    while let Ok(n) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                        take(n, &mut local, &mut remote);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    // A wait that ended much later than planned: the machine slept. Read the remote sources now.
                    let late = ms(st.sources_resume_gap_ms);
                    let (wall, mono) = (wall0.elapsed().unwrap_or_default(), mono0.elapsed());
                    if wall > mono + late || mono > planned + late {
                        oslog::line(format!("sources: resumed after {}s, reading the sources again", wall.as_secs()));
                        remote = true;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = Instant::now();
            local |= now >= next_local;
            remote |= now >= next_remote;
            if local {
                let t = Instant::now();
                if let Some(c) = sources.check_local() {
                    if c.has("settings") {
                        st = Settings::load(armory.paths());
                        remote = true;
                    }
                    tell(&app, &c, t);
                }
                #[cfg(not(target_os = "android"))]
                if let Some(w) = watch.as_mut() {
                    w.sync(sources.watch_targets());
                }
                next_local = Instant::now() + ms(st.sources_rescan_ms);
            }
            if remote {
                let t = Instant::now();
                let r = sources.check_remote();
                if let Some(c) = &r.change {
                    tell(&app, c, t);
                }
                failures = if r.reached { 0 } else { failures.saturating_add(1) };
                last_remote = Some(Instant::now());
                next_remote = Instant::now() + remote_wait(&st, failures);
            }
        }
    });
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

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// The wait before the next remote read: the poll interval, or after `failures` failed reads the retry delay doubling each time
/// (never longer than the poll interval); plus a random part so machines do not ask at the same moment.
fn remote_wait(st: &Settings, failures: u32) -> Duration {
    let poll = st.sources_poll_ms.max(1_000);
    let base = if failures == 0 { poll } else { st.sources_retry_ms.max(1_000).saturating_mul(1u64 << (failures - 1).min(20)).min(poll) };
    ms(base) + jitter(st.sources_poll_jitter_ms.min(base / 4))
}

fn jitter(max_ms: u64) -> Duration {
    use std::hash::{BuildHasher, Hasher};
    if max_ms == 0 {
        return Duration::ZERO;
    }
    let r = std::collections::hash_map::RandomState::new().build_hasher().finish();
    ms(r % (max_ms + 1))
}

/// The desktop's file watch (ReadDirectoryChangesW on Windows, inotify or FSEvents elsewhere): a relevant event nudges the runner.
#[cfg(not(target_os = "android"))]
struct FileWatch {
    w: notify::RecommendedWatcher,
    on: std::collections::BTreeSet<battalion_host::armory::sources::WatchTarget>,
}

#[cfg(not(target_os = "android"))]
impl FileWatch {
    fn new(sources: Arc<Sources>, tx: Sender<Nudge>) -> Option<FileWatch> {
        let w = notify::recommended_watcher(move |r: notify::Result<notify::Event>| match r {
            Ok(ev) if matches!(ev.kind, notify::EventKind::Access(_)) => {}
            Ok(ev) => {
                if ev.paths.iter().any(|p| sources.concerns(p)) {
                    let _ = tx.send(Nudge::Local);
                }
            }
            // A lost event (an overflowing buffer): look again rather than miss a change.
            Err(_) => {
                let _ = tx.send(Nudge::Local);
            }
        });
        match w {
            Ok(w) => Some(FileWatch { w, on: Default::default() }),
            Err(e) => {
                oslog::line(format!("sources: no file watch on this system ({e}); the rescan timer looks instead"));
                None
            }
        }
    }

    /// Watch exactly `want` (a repo linked or removed changes the set).
    fn sync(&mut self, want: Vec<battalion_host::armory::sources::WatchTarget>) {
        use notify::Watcher;
        let want: std::collections::BTreeSet<_> = want.into_iter().collect();
        for gone in self.on.difference(&want).cloned().collect::<Vec<_>>() {
            let _ = self.w.unwatch(&gone.path);
            self.on.remove(&gone);
        }
        for t in want.difference(&self.on.clone()) {
            let mode = if t.recursive { notify::RecursiveMode::Recursive } else { notify::RecursiveMode::NonRecursive };
            match self.w.watch(&t.path, mode) {
                Ok(()) => {
                    self.on.insert(t.clone());
                }
                Err(e) => oslog::line(format!("sources: cannot watch {} ({e}); the rescan timer covers it", t.path.display())),
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_read_is_retried_sooner_doubling_up_to_the_poll_interval() {
        let st = Settings { sources_poll_ms: 1_200_000, sources_retry_ms: 60_000, sources_poll_jitter_ms: 0, ..Settings::default() };
        let w: Vec<u64> = (0..8).map(|f| remote_wait(&st, f).as_millis() as u64).collect();
        assert_eq!(w, vec![1_200_000, 60_000, 120_000, 240_000, 480_000, 960_000, 1_200_000, 1_200_000]);
        let st = Settings { sources_poll_jitter_ms: 120_000, ..st };
        for _ in 0..50 {
            let d = remote_wait(&st, 0).as_millis() as u64;
            assert!((1_200_000..=1_320_000).contains(&d), "{d}");
        }
    }
}
