// SPDX-License-Identifier: MPL-2.0
//! One reader for a section of `os.json` (REF-SET-1).
//!
//! Each subsystem reads its own section (`logs`, `store`, `fs`...). A missing file, a missing section,
//! a broken file or a section of the wrong type all give the section's defaults, as before; a broken
//! file is now said once per process instead of silently.

use serde::de::DeserializeOwned;
use std::path::Path;
use std::sync::Once;

static BROKEN: Once = Once::new();

/// The `key` section of the `os.json` at `os_json`, or `T::default()` when it cannot be read.
pub fn section<T: DeserializeOwned + Default>(os_json: &Path, key: &str) -> T {
    let bytes = match std::fs::read(os_json) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return T::default(),
        Err(e) => {
            broken(os_json, &e.to_string());
            return T::default();
        }
    };
    let root: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            broken(os_json, &e.to_string());
            return T::default();
        }
    };
    match root.get(key) {
        Some(v) => T::deserialize(v).unwrap_or_default(),
        None => T::default(),
    }
}

fn broken(os_json: &Path, why: &str) {
    BROKEN.call_once(|| eprintln!("os.json unreadable, settings use their defaults: {}: {why}", os_json.display()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize, Default, Debug, PartialEq)]
    #[serde(default)]
    struct Logs {
        files: u32,
        max_bytes: u64,
    }

    /// TEST-HYGIENE-1: the folder is removed when the guard drops (also on a panic), under TMP/TEMP.
    fn file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::Builder::new().prefix("bos-section-").tempdir().unwrap();
        let p = dir.path().join("os.json");
        std::fs::write(&p, text).unwrap();
        (dir, p)
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::Builder::new().prefix("bos-section-none-").tempdir().unwrap();
        let p = dir.path().join("os.json");
        assert_eq!(section::<Logs>(&p, "logs"), Logs::default());
    }

    #[test]
    fn broken_file_gives_defaults() {
        let (dir, p) = file("{ not json");
        assert_eq!(section::<Logs>(&p, "logs"), Logs::default());
        drop(dir);
    }

    #[test]
    fn wrong_type_in_one_section_spares_the_others() {
        let (dir, p) = file(r#"{"logs":{"files":"three"},"other":{"files":7,"max_bytes":9}}"#);
        assert_eq!(section::<Logs>(&p, "logs"), Logs::default());
        assert_eq!(section::<Logs>(&p, "other"), Logs { files: 7, max_bytes: 9 });
        assert_eq!(section::<Logs>(&p, "absent"), Logs::default());
        drop(dir);
    }
}
