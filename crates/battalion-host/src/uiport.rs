// SPDX-License-Identifier: MPL-2.0
//! The one page port of each app. The OS serves an app's page from `http://127.0.0.1:<port>` (its own origin) and tells
//! the app that origin before the app starts (`BATTALION_UI_ORIGIN`). The port is chosen once, kept in a file, and stays the
//! same between runs and updates, so the page's saved settings (its origin's storage) stay and the app's allow list is stable.

use crate::paths::Paths;
use std::collections::BTreeMap;
use std::io;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// What this run of the OS decided, per kept-port file: the port it uses (REVIEW-NEXT-1 A5). One lock: the page server and the app's start
/// both ask, possibly at the same moment, and are told the same.
static THIS_RUN: Mutex<BTreeMap<PathBuf, u16>> = Mutex::new(BTreeMap::new());

fn this_run() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, u16>> {
    THIS_RUN.lock().unwrap_or_else(|p| p.into_inner())
}

fn file_of(paths: &Paths, id: &str) -> io::Result<PathBuf> {
    paths.ui_port_file(id).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))
}

fn read_port(f: &Path) -> Option<u16> {
    std::fs::read_to_string(f).ok().and_then(|t| t.trim().parse::<u16>().ok()).filter(|p| *p != 0)
}

/// The page port of app `id`, the same for the whole run: the kept one, or a free loopback port chosen now and kept (a file that is created
/// only if it is not there). The port is the page's origin and what the page saved goes by it, so a kept port that something else
/// holds at the first ask (or that Windows has reserved, os error 10013) is left alone and another one serves in this run only.
pub fn port_for(paths: &Paths, id: &str) -> io::Result<u16> {
    let file = file_of(paths, id)?;
    let mut run = this_run();
    if let Some(p) = run.get(&file) {
        return Ok(*p);
    }
    let port = match read_port(&file) {
        Some(p) if can_bind(p) => p,
        Some(p) => other_port(paths, &file, p)?,
        None => choose(paths, &file)?,
    };
    run.insert(file, port);
    Ok(port)
}

/// The first port of an app, kept.
fn choose(paths: &Paths, file: &Path) -> io::Result<u16> {
    let port = free_port_not_kept(paths, 0)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    use std::io::Write;
    match std::fs::OpenOptions::new().write(true).create_new(true).open(file) {
        Ok(mut f) => {
            f.write_all(port.to_string().as_bytes())?;
            f.sync_all()?;
            Ok(port)
        }
        // Another process chose first: its port is the one.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => read_port(file).ok_or(e),
        Err(e) => Err(e),
    }
}

/// How often and how long a kept port is tried: the OS that ran before (an update, a restart) may still let go of it.
const BIND_TRIES: usize = 50;
const BIND_WAIT: Duration = Duration::from_millis(20);

fn can_bind(port: u16) -> bool {
    (0..BIND_TRIES).any(|i| {
        if i > 0 {
            std::thread::sleep(BIND_WAIT);
        }
        TcpListener::bind(("127.0.0.1", port)).is_ok()
    })
}

/// The port that serves while the kept one `bad` cannot: the second port of this app (`<id>.other`, so what the page saved there in such a
/// run is there in the next one), or a free one chosen now. The kept port's file is not touched.
fn other_port(paths: &Paths, file: &Path, bad: u16) -> io::Result<u16> {
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(".other");
    let second = file.with_file_name(name);
    if let Some(p) = read_port(&second).filter(|p| *p != bad && TcpListener::bind(("127.0.0.1", *p)).is_ok()) {
        return Ok(p);
    }
    let port = free_port_not_kept(paths, bad)?;
    let tmp = second.with_extension("tmp");
    std::fs::write(&tmp, port.to_string())?;
    std::fs::rename(&tmp, &second)?;
    Ok(port)
}

/// UR-4: how many free ports are tried before giving up on one no other user keeps.
const PICK_TRIES: usize = 32;

/// A free loopback port that no app of any user keeps (the legacy `ui-ports/` and every `users/<uid>/ui-ports/`), so two
/// people's pages never share an origin. The listeners of refused tries stay bound until the choice, so each try is new.
fn free_port_not_kept(paths: &Paths, avoid: u16) -> io::Result<u16> {
    let system = paths.system();
    let mut dirs = vec![system.legacy_row("ui-ports")];
    if let Ok(rd) = std::fs::read_dir(system.users_dir()) {
        dirs.extend(rd.flatten().map(|d| d.path().join("ui-ports")));
    }
    let kept: std::collections::HashSet<u16> = dirs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten())
        .filter_map(|f| std::fs::read_to_string(f.path()).ok()?.trim().parse::<u16>().ok())
        .collect();
    let mut held = Vec::new();
    for _ in 0..PICK_TRIES {
        let l = TcpListener::bind(("127.0.0.1", 0))?;
        let port = l.local_addr()?.port();
        if port != avoid && !kept.contains(&port) {
            return Ok(port);
        }
        held.push(l);
    }
    Err(io::Error::other("no free page port that another app does not keep"))
}

/// `http://127.0.0.1:<port>`, no trailing slash.
pub fn origin_for(paths: &Paths, id: &str) -> io::Result<String> {
    Ok(format!("http://127.0.0.1:{}", port_for(paths, id)?))
}

/// This run's port `bad` could not be bound after all (taken between the ask and the bind): another one for this run. When another caller
/// moved on already, its port.
pub fn other_for_this_run(paths: &Paths, id: &str, bad: u16) -> io::Result<u16> {
    let file = file_of(paths, id)?;
    let mut run = this_run();
    if let Some(p) = run.get(&file).filter(|p| **p != bad) {
        return Ok(*p);
    }
    let port = other_port(paths, &file, bad)?;
    run.insert(file, port);
    Ok(port)
}

/// The kept port of app `id`, when this run uses another one in its place.
pub fn moved(paths: &Paths, id: &str) -> Option<u16> {
    let file = file_of(paths, id).ok()?;
    let now = *this_run().get(&file)?;
    read_port(&file).filter(|kept| *kept != now)
}

/// Forget what this run decided, as a new start of the OS does (tests).
#[doc(hidden)]
pub fn new_run(paths: &Paths, id: &str) {
    if let Ok(f) = file_of(paths, id) {
        this_run().remove(&f);
    }
}

/// Forget the kept port (the next `port_for` chooses a new one). For a port something else holds.
pub fn forget(paths: &Paths, id: &str) {
    if let Ok(f) = paths.ui_port_file(id) {
        this_run().remove(&f);
        let _ = std::fs::remove_file(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_port_stays_the_same_between_runs_and_differs_per_app() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        let a = port_for(&paths, "app-a").unwrap();
        assert_eq!(a, port_for(&paths, "app-a").unwrap(), "same port on the second call");
        // a new Paths over the same folder = a restart of the OS
        assert_eq!(a, port_for(&Paths::new(d.path()), "app-a").unwrap(), "same port after a restart");
        let b = port_for(&paths, "app-b").unwrap();
        assert_ne!(a, b);
        assert_eq!(origin_for(&paths, "app-a").unwrap(), format!("http://127.0.0.1:{a}"));
        forget(&paths, "app-a");
        assert!(paths.ui_port_file("app-a").unwrap().exists() == false);
    }

    #[test]
    fn a_port_taken_after_the_ask_moves_for_this_run_too() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        let old = port_for(&paths, "app-a").unwrap();
        let new = other_for_this_run(&paths, "app-a", old).unwrap();
        assert_ne!(old, new);
        assert_eq!(port_for(&paths, "app-a").unwrap(), new, "this run goes on with it");
        assert_eq!(other_for_this_run(&paths, "app-a", old).unwrap(), new, "a second caller with the same bad port gets the same new one");
        new_run(&paths, "app-a");
        assert_eq!(port_for(&paths, "app-a").unwrap(), old, "the next run has the kept one");
    }

    /// REVIEW-NEXT-1 A5: the port is the page's origin, and what the page saved goes by it. Another program on it for one run must not
    /// cost the app its saved data for good.
    #[test]
    fn a_busy_kept_port_is_left_for_this_run_only() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        let old = port_for(&paths, "app-a").unwrap();
        new_run(&paths, "app-a");
        let held = TcpListener::bind(("127.0.0.1", old)).unwrap();
        let other = port_for(&paths, "app-a").unwrap();
        assert_ne!(other, old);
        assert_eq!(moved(&paths, "app-a"), Some(old));
        assert_eq!(port_for(&paths, "app-a").unwrap(), other, "the app and its page are told the same one");
        new_run(&paths, "app-a");
        assert_eq!(port_for(&paths, "app-a").unwrap(), other, "held again: the same second port, so what was saved there is there");
        drop(held);
        assert_eq!(port_for(&paths, "app-a").unwrap(), other, "it does not change while the OS runs");
        new_run(&paths, "app-a");
        assert_eq!(port_for(&paths, "app-a").unwrap(), old, "free again: the first one, with its data");
        assert_eq!(moved(&paths, "app-a"), None);
    }

    #[test]
    fn two_askers_at_once_get_the_same_port() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        for round in 0..20 {
            let id = format!("app-{round}");
            let ports: Vec<u16> = (0..8)
                .map(|_| {
                    let (p, id) = (paths.clone(), id.clone());
                    std::thread::spawn(move || port_for(&p, &id).unwrap())
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect();
            assert!(ports.iter().all(|p| *p == ports[0]), "round {round}: {ports:?}");
        }
    }

    #[test]
    fn a_bad_id_is_refused() {
        let d = tempfile::tempdir().unwrap();
        assert!(port_for(&Paths::new(d.path()), "../x").is_err());
    }
}
