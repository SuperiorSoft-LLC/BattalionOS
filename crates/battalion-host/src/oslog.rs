// SPDX-License-Identifier: MPL-2.0
//! BOS-P0-1: the OS's own log, `<home>/logs/os.log` (beside each app's `<id>.log` and `os-update.log`), so a start that fails
//! or a crash leaves evidence. A release build is a GUI program with no console: everything it printed to stderr was lost.
//!
//! - `init` caps the log with the `logs` limits of os.json (LOG-TS-2's rotation), opens it for appending, and, when the
//!   process has no stderr (a GUI start from Explorer, a shortcut or the update helper), points stderr at the log so every
//!   existing `eprintln!` lands there too. A run with a console or a redirected stderr (developer runs) keeps its stderr.
//! - A panic hook writes the panic, its thread and a backtrace to the log before the default hook runs.
//! - `line` writes one timestamped line (UTC) with the pid: the steps of a start, a hand-off, a takeover, an update.

use crate::{applog, paths::Paths};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static LOG: OnceLock<Mutex<std::fs::File>> = OnceLock::new();
static HOOK: std::sync::Once = std::sync::Once::new();

pub const FILE: &str = "os.log";

/// Open (and cap) `<home>/logs/os.log`, take stderr when the process has none, and install the panic hook. Returns the log's
/// path. A second call in the same process changes nothing.
pub fn init(paths: &Paths) -> std::io::Result<PathBuf> {
    let path = paths.logs().join(FILE);
    if LOG.get().is_none() {
        std::fs::create_dir_all(paths.logs())?;
        let _ = applog::rotate_if_over(&path, &applog::Settings::load(paths));
        let f = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
        take_stderr_if_none(&f);
        let _ = LOG.set(Mutex::new(f));
    }
    HOOK.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let t = std::thread::current();
            line(format!("PANIC in thread '{}': {info}\n{}", t.name().unwrap_or("?"), std::backtrace::Backtrace::force_capture()));
            prev(info);
        }));
    });
    Ok(path)
}

/// One line in the OS log (stderr when the log is not open).
pub fn line(msg: impl std::fmt::Display) {
    let text = format!("{} [{}] {msg}\n", utc_now(), std::process::id());
    match LOG.get() {
        Some(m) => {
            let mut f = m.lock().unwrap_or_else(|p| p.into_inner());
            let _ = f.write_all(text.as_bytes());
            let _ = f.flush();
        }
        None => eprint!("{text}"),
    }
}

#[cfg(windows)]
fn take_stderr_if_none(f: &std::fs::File) {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{GetStdHandle, SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_ERROR_HANDLE, STD_OUTPUT_HANDLE] {
        let h = unsafe { GetStdHandle(which) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            // The clone's handle is kept for the life of the process (stdio is never closed).
            if let Ok(c) = f.try_clone() {
                unsafe { SetStdHandle(which, c.into_raw_handle() as _) };
            }
        }
    }
}

#[cfg(not(windows))]
fn take_stderr_if_none(_f: &std::fs::File) {}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` from the system clock.
pub fn utc_now() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    utc(d.as_millis() as u64)
}

fn utc(ms: u64) -> String {
    let (secs, milli) = (ms / 1000, ms % 1000);
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{milli:03}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// The OS log of `paths` (for a message that tells the person where to look).
pub fn path(paths: &Paths) -> PathBuf {
    paths.logs().join(FILE)
}

/// Last lines of a log, for a test or a report.
pub fn tail(path: &Path, max_bytes: usize) -> String {
    crate::process::log_tail(path, max_bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn utc_dates_are_right() {
        assert_eq!(super::utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(super::utc(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(super::utc(1_795_939_200_123), "2026-11-29T08:00:00.123Z");
    }
}
