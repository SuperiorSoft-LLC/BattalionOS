// SPDX-License-Identifier: MPL-2.0
//! WEB-8: the home-version guard (doc 5.3). A home records the highest OS version that wrote it in `state/home-version`; an
//! older server refuses a newer home with a clear message instead of corrupting it. Same or older home: the file is raised to
//! this version. A version is dotted numbers (`0.12.3`, a `-suffix` is ignored); a part that is not a number counts as zero.

use std::cmp::Ordering;
use std::path::Path;

fn parts(v: &str) -> Vec<u64> {
    let core = v.trim().split(['-', '+']).next().unwrap_or("");
    core.split('.').map(|p| p.trim().parse().unwrap_or_default()).collect()
}

/// Compare two dotted versions (missing parts are zero).
pub fn compare(a: &str, b: &str) -> Ordering {
    let (x, y) = (parts(a), parts(b));
    for i in 0..x.len().max(y.len()) {
        let o = x.get(i).copied().unwrap_or_default().cmp(&y.get(i).copied().unwrap_or_default());
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

/// Check the home at `file` against `current`, then record `current` when it is newer than what is written.
pub fn guard(file: &Path, current: &str) -> Result<(), String> {
    let written = std::fs::read_to_string(file).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if let Some(w) = &written {
        if compare(w, current) == Ordering::Greater {
            return Err(format!(
                "this home was written by bos-server {w}, newer than this server ({current}); run the newer image on it, or restore the backup taken before the update"
            ));
        }
        if compare(w, current) == Ordering::Equal {
            return Ok(());
        }
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("the home version cannot be recorded: {e}"))?;
    }
    std::fs::write(file, format!("{current}\n")).map_err(|e| format!("the home version cannot be recorded: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_home_is_refused_older_is_raised() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("state").join("home-version");
        guard(&f, "0.9.0").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap().trim(), "0.9.0");
        guard(&f, "0.10.0").unwrap();
        assert!(guard(&f, "0.9.5").unwrap_err().contains("newer than this server"));
        assert_eq!(std::fs::read_to_string(&f).unwrap().trim(), "0.10.0");
        assert_eq!(compare("1.0", "1.0.0-rc1"), Ordering::Equal);
    }
}
