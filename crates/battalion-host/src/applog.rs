// SPDX-License-Identifier: MPL-2.0
//! LOG-TS-2: a size cap on every app's worker log (`<home>/logs/<id>.log`, the worker's stdout and stderr).
//! Before a worker starts, a log at or over `logs.maxBytes` is rotated: `<id>.log` -> `<id>.log.1` -> ... ->
//! `<id>.log.<files-1>`, the oldest dropped, so at most `logs.files` files are kept. Knows no app by name.
//! The cap is applied at start only: one long run can still grow its log past it (a live cap is later work).

use crate::paths::Paths;
use crate::store;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// The app log limits (`logs` in os.json).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// A log at or over this many bytes is rotated before the next start. 0 = never rotate.
    pub max_bytes: u64,
    /// The most log files kept per app, the live one included (at least 1).
    pub files: usize,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { max_bytes: 10 * 1024 * 1024, files: 5 }
    }
}

impl Settings {
    pub fn load(paths: &Paths) -> Settings {
        #[derive(Deserialize, Default)]
        struct Os {
            #[serde(default)]
            logs: Settings,
        }
        match store::read_json::<Os>(&paths.os_json()) {
            Ok(Some(o)) => o.logs,
            _ => Settings::default(),
        }
    }
}

fn numbered(log: &Path, n: usize) -> PathBuf {
    let mut s = log.as_os_str().to_owned();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

/// Rotate `log` when it is at or over the cap. Returns whether it rotated. A missing log is not an error.
pub fn rotate_if_over(log: &Path, s: &Settings) -> std::io::Result<bool> {
    if s.max_bytes == 0 {
        return Ok(false);
    }
    let len = match std::fs::metadata(log) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if len < s.max_bytes {
        return Ok(false);
    }
    let keep = s.files.max(1);
    if keep == 1 {
        std::fs::remove_file(log)?;
        return Ok(true);
    }
    let _ = std::fs::remove_file(numbered(log, keep - 1));
    for n in (1..keep - 1).rev() {
        let from = numbered(log, n);
        if from.exists() {
            std::fs::rename(&from, numbered(log, n + 1))?;
        }
    }
    std::fs::rename(log, numbered(log, 1))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, n: usize) {
        std::fs::write(p, vec![b'x'; n]).unwrap();
    }

    #[test]
    fn under_the_cap_or_missing_is_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("app.log");
        let s = Settings { max_bytes: 10, files: 3 };
        assert!(!rotate_if_over(&log, &s).unwrap());
        write(&log, 9);
        assert!(!rotate_if_over(&log, &s).unwrap());
        assert_eq!(std::fs::metadata(&log).unwrap().len(), 9);
    }

    #[test]
    fn over_the_cap_rotates_and_keeps_at_most_files() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("app.log");
        let s = Settings { max_bytes: 10, files: 3 };
        for size in [10, 11, 12, 13] {
            write(&log, size);
            assert!(rotate_if_over(&log, &s).unwrap());
            assert!(!log.exists());
        }
        // Newest rotated first: .1 = 13 bytes, .2 = 12; the 10 and 11 byte logs were dropped.
        assert_eq!(std::fs::metadata(numbered(&log, 1)).unwrap().len(), 13);
        assert_eq!(std::fs::metadata(numbered(&log, 2)).unwrap().len(), 12);
        assert!(!numbered(&log, 3).exists());
    }

    #[test]
    fn files_one_drops_and_zero_bytes_disables() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("app.log");
        write(&log, 20);
        assert!(!rotate_if_over(&log, &Settings { max_bytes: 0, files: 5 }).unwrap());
        assert!(rotate_if_over(&log, &Settings { max_bytes: 10, files: 1 }).unwrap());
        assert!(!log.exists() && !numbered(&log, 1).exists());
    }

    #[test]
    fn settings_default_and_read_from_os_json() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path().to_path_buf());
        let s = Settings::load(&p);
        assert_eq!((s.max_bytes, s.files), (10 * 1024 * 1024, 5));
        std::fs::create_dir_all(p.os_json().parent().unwrap()).unwrap();
        std::fs::write(p.os_json(), r#"{"logs":{"maxBytes":7,"files":2}}"#).unwrap();
        let s = Settings::load(&p);
        assert_eq!((s.max_bytes, s.files), (7, 2));
    }
}
