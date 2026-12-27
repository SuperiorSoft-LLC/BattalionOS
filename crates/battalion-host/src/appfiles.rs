// SPDX-License-Identifier: MPL-2.0
//! OS-CAPS-2: a file an app names in a capability call (`ssh.upload`/`ssh.download` `file`, `ssh.exec` `stdinFile`, `net.fetch`
//! `bodyFile`/`saveTo`). Large bodies travel as files so the OS streams them and never holds them in memory or in a JSON call.
//!
//! The name is a relative path (`exports/db.sql`) inside the app's OWN state folder: the one the OS gives its process
//! (`<root>/data/<id>`, or the folder its manifest names). No absolute path, no drive, no `..`, no empty segment, and the real
//! path (after links) must stay inside that folder. One app can never name another app's file or one of the person's.
//!
//! A file being written goes to `<name>.bos-part` first and is renamed over `<name>` only when complete ([`Partial`]), so a
//! reader never sees half a file and a failed transfer leaves the old one in place.

use crate::caps::CapError;
use crate::Paths;
use std::path::{Path, PathBuf};

/// The suffix of a file being written.
pub const PART_SUFFIX: &str = ".bos-part";

/// The longest relative name an app may give.
const MAX_NAME_CHARS: usize = 1024;

/// The app's own state folder: the one its process is given. Made if missing.
pub fn state_dir(paths: &Paths, id: &str) -> Result<PathBuf, CapError> {
    let manifest = installed_manifest(paths, id);
    let dir = match &manifest {
        Some(m) => crate::supervisor::state_dir_of(m, paths, id).map_err(|e| CapError::new("failed", format!("the app's folder: {e}")))?,
        None => paths.data_dir(id).map_err(|e| CapError::bad_args(e.to_string()))?,
    };
    std::fs::create_dir_all(&dir).map_err(|e| CapError::new("failed", format!("the app's folder {}: {e}", dir.display())))?;
    Ok(dir)
}

fn installed_manifest(paths: &Paths, id: &str) -> Option<battalion_app_api::Manifest> {
    let cur = crate::state::Current::load(&paths.current_json(id).ok()?).ok()??;
    let text = std::fs::read_to_string(paths.version_dir(id, &cur.version).ok()?.join("app.json")).ok()?;
    battalion_app_api::Manifest::parse(&text, &crate::supervisor::platform_key(), battalion_app_api::CONTRACT).ok()
}

/// The lexical check of a name an app gives (`what` names the argument in the error).
pub fn check_name(rel: &str, what: &str) -> Result<(), CapError> {
    let bad = |why: &str| Err(CapError::bad_args(format!("'{what}' is a path inside the app's own folder ({why})")));
    if rel.chars().count() > MAX_NAME_CHARS {
        return bad("too long");
    }
    if rel.chars().any(char::is_control) {
        return bad("no control characters");
    }
    if !battalion_app_api::manifest::safe_rel_path(rel) {
        return bad("relative, no drive, no '..', no empty part");
    }
    if rel.ends_with(PART_SUFFIX) {
        return bad("a '.bos-part' file is the OS's own");
    }
    Ok(())
}

fn canonical(p: &Path) -> Result<PathBuf, CapError> {
    std::fs::canonicalize(p).map_err(|e| CapError::new("failed", format!("{}: {e}", p.display())))
}

fn inside(p: &Path, root: &Path, what: &str) -> Result<(), CapError> {
    if p.starts_with(root) {
        Ok(())
    } else {
        Err(CapError::bad_args(format!("'{what}' leads out of the app's own folder")))
    }
}

/// A file app `id` names to read: its path and size. It must exist and be a plain file inside the app's folder.
pub fn for_read(paths: &Paths, id: &str, rel: &str, what: &str) -> Result<(PathBuf, u64), CapError> {
    check_name(rel, what)?;
    let root = canonical(&state_dir(paths, id)?)?;
    let p = root.join(rel);
    let meta = std::fs::metadata(&p).map_err(|_| CapError::new("not-found", format!("'{what}': the app has no file '{rel}'")))?;
    if !meta.is_file() {
        return Err(CapError::new("wrong-kind", format!("'{what}': '{rel}' is not a file")));
    }
    let real = canonical(&p)?;
    inside(&real, &root, what)?;
    Ok((real, meta.len()))
}

/// A file app `id` names to write: its folders are made, and the target is checked to stay inside the app's folder.
pub fn for_write(paths: &Paths, id: &str, rel: &str, what: &str) -> Result<Partial, CapError> {
    check_name(rel, what)?;
    let root = canonical(&state_dir(paths, id)?)?;
    let target = root.join(rel);
    let parent = target.parent().ok_or_else(|| CapError::bad_args(format!("'{what}' names no file")))?;
    std::fs::create_dir_all(parent).map_err(|e| CapError::new("failed", format!("'{what}': {e}")))?;
    let parent = canonical(parent)?;
    inside(&parent, &root, what)?;
    let name = target.file_name().ok_or_else(|| CapError::bad_args(format!("'{what}' names no file")))?.to_os_string();
    let target = parent.join(&name);
    if target.is_dir() {
        return Err(CapError::new("wrong-kind", format!("'{what}': '{rel}' is a folder")));
    }
    if let Ok(real) = std::fs::canonicalize(&target) {
        inside(&real, &root, what)?;
    }
    let mut part = name;
    part.push(PART_SUFFIX);
    Ok(Partial { part: parent.join(part), target, rel: rel.to_string(), done: false })
}

/// A file being written: bytes go to [`Partial::part`]; [`Partial::commit`] renames it over the target. Dropped without a
/// commit, the part file is removed and the target is left as it was.
pub struct Partial {
    pub part: PathBuf,
    pub target: PathBuf,
    /// The name the app gave.
    pub rel: String,
    done: bool,
}

impl Partial {
    pub fn commit(mut self) -> Result<(), CapError> {
        std::fs::rename(&self.part, &self.target).map_err(|e| CapError::new("failed", format!("saving '{}': {e}", self.rel)))?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.part);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_inside_the_apps_own_folder() {
        for bad in ["", "/etc/passwd", "\\x", "C:/x", "../other/x", "a/../../x", "a//b", "a\0b", "x.bos-part", "a\nb"] {
            assert_eq!(check_name(bad, "file").unwrap_err().code, "bad-args", "{bad:?}");
        }
        for ok in ["db.sql", "exports/2026/db.sql", "a b/c.tar.gz"] {
            assert!(check_name(ok, "file").is_ok(), "{ok}");
        }
    }

    #[test]
    fn read_needs_a_file_and_write_goes_through_a_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        assert_eq!(for_read(&paths, "example-a", "none.bin", "file").unwrap_err().code, "not-found");
        let w = for_write(&paths, "example-a", "out/x.bin", "file").unwrap();
        std::fs::write(&w.part, b"hello").unwrap();
        assert!(!w.target.exists(), "nothing at the name until it is complete");
        w.commit().unwrap();
        let (p, n) = for_read(&paths, "example-a", "out/x.bin", "file").unwrap();
        assert_eq!((n, std::fs::read(&p).unwrap()), (5, b"hello".to_vec()));
        assert!(p.starts_with(std::fs::canonicalize(dir.path().join("data").join("example-a")).unwrap()));
        assert_eq!(for_read(&paths, "example-a", "out", "file").unwrap_err().code, "wrong-kind");
        // Another app's file is not reachable by name.
        assert_eq!(for_read(&paths, "example-b", "out/x.bin", "file").unwrap_err().code, "not-found");
        // An abandoned write leaves the old file and no part file.
        let w = for_write(&paths, "example-a", "out/x.bin", "file").unwrap();
        std::fs::write(&w.part, b"half").unwrap();
        let part = w.part.clone();
        drop(w);
        assert!(!part.exists());
        assert_eq!(std::fs::read(&p).unwrap(), b"hello");
    }
}
