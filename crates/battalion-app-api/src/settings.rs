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

/// UR-3: the sections a person may override in `users/<uid>/user.json` (`sections`). Every other section
/// (armory, caps, launch, logs, modules, net, pcRepo, ssh, store, supervisor...) is system: `os.json` only.
pub const USER_SECTIONS: &[&str] = &["windows", "fs", "keystore", "sync", "schedule"];

/// Whether `key` is a user section (a person's overlay may change it).
pub fn is_user_section(key: &str) -> bool {
    USER_SECTIONS.contains(&key)
}

/// UR-3: the `key` section for one person: the system section of `os_json`, with the keys of
/// `user_json` (`{"sections":{<key>:{..}}}`) laid over it. Only a user section takes an overlay, and a key
/// the system locks (`"locks":["fs.root","sync"]` in `os.json`: a section name locks all its keys,
/// `section.key` one) keeps the system value. With no user file (or a missing or broken one) the result
/// equals `section(os_json, key)`.
pub fn section_for<T: DeserializeOwned + Default>(os_json: &Path, user_json: Option<&Path>, key: &str) -> T {
    let Some(user_json) = user_json.filter(|_| is_user_section(key)) else {
        return section(os_json, key);
    };
    let system = read_value(os_json);
    let mut merged = system
        .as_ref()
        .and_then(|r| r.get(key).cloned())
        .unwrap_or_else(|| serde_json::Value::Object(Default::default()));
    let locks: Vec<String> = system
        .as_ref()
        .and_then(|r| serde_json::from_value(r.get("locks")?.clone()).ok())
        .unwrap_or_default();
    let overlay = read_value(user_json).and_then(|r| r.get("sections")?.get(key).cloned());
    if let (Some(serde_json::Value::Object(over)), serde_json::Value::Object(base)) = (overlay, &mut merged) {
        if !locks.iter().any(|l| l == key) {
            for (k, v) in over {
                if !locks.iter().any(|l| l == &format!("{key}.{k}")) {
                    base.insert(k, v);
                }
            }
        }
    }
    T::deserialize(merged).unwrap_or_default()
}

fn read_value(path: &Path) -> Option<serde_json::Value> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            broken(path, &e.to_string());
            None
        }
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

    fn pair(os: &str, user: &str) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let (dir, o) = file(os);
        let u = dir.path().join("user.json");
        std::fs::write(&u, user).unwrap();
        (dir, o, u)
    }

    #[test]
    fn owner_without_overlay_reads_the_same_values() {
        let (dir, o) = file(r#"{"sync":{"files":3,"max_bytes":5},"logs":{"files":9}}"#);
        assert_eq!(section_for::<Logs>(&o, None, "sync"), section::<Logs>(&o, "sync"));
        let none = dir.path().join("absent.json");
        assert_eq!(section_for::<Logs>(&o, Some(&none), "sync"), Logs { files: 3, max_bytes: 5 });
    }

    #[test]
    fn user_override_applies_key_by_key() {
        let (_d, o, u) = pair(r#"{"sync":{"files":3,"max_bytes":5}}"#, r#"{"sections":{"sync":{"files":8}}}"#);
        assert_eq!(section_for::<Logs>(&o, Some(&u), "sync"), Logs { files: 8, max_bytes: 5 });
    }

    #[test]
    fn system_section_ignores_the_overlay() {
        let (_d, o, u) = pair(r#"{"logs":{"files":3}}"#, r#"{"sections":{"logs":{"files":8}}}"#);
        assert_eq!(section_for::<Logs>(&o, Some(&u), "logs"), Logs { files: 3, max_bytes: 0 });
    }

    #[test]
    fn locked_key_ignores_the_override() {
        let (_d, o, u) = pair(
            r#"{"locks":["sync.files"],"sync":{"files":3,"max_bytes":5}}"#,
            r#"{"sections":{"sync":{"files":8,"max_bytes":6}}}"#,
        );
        assert_eq!(section_for::<Logs>(&o, Some(&u), "sync"), Logs { files: 3, max_bytes: 6 });
        let (_d2, o2, u2) = pair(r#"{"locks":["sync"],"sync":{"files":3}}"#, r#"{"sections":{"sync":{"files":8}}}"#);
        assert_eq!(section_for::<Logs>(&o2, Some(&u2), "sync"), Logs { files: 3, max_bytes: 0 });
    }

    #[test]
    fn broken_user_file_falls_back_to_system() {
        let (_d, o, u) = pair(r#"{"sync":{"files":3}}"#, "{ nope");
        assert_eq!(section_for::<Logs>(&o, Some(&u), "sync"), Logs { files: 3, max_bytes: 0 });
    }
}
