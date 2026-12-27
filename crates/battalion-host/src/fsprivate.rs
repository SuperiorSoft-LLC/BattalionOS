// SPDX-License-Identifier: MPL-2.0
//! FS-PRIVATE-1: Settings, "Folders apps can't see": read and change `fs.private` in `os.json`. The rules themselves are
//! `battalion_fs::private`. The list is the whole computer's and its paths are relative to the OS root (the owner's Files), so
//! every function here takes the unscoped home. Who may call is decided by the commands (`os_fs_private_*`).

use crate::fs::{display, private, Fs, FsError};
use crate::paths::Paths;
use crate::store;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One change at a time: each reads the file, changes the list and writes it back.
static CHANGE: Mutex<()> = Mutex::new(());

fn coded(e: FsError) -> String {
    format!("{e} [{}]", e.code())
}

/// `{root, folders: [{path, there}]}`: the OS root and each hidden folder, with whether it is there now.
pub fn view(paths: &Paths) -> Result<Value, String> {
    let fs = Fs::open(paths).map_err(coded)?;
    let files = fs.root();
    let folders: Vec<Value> = fs.settings.private.iter().map(|p| json!({"path": p, "there": files.join(p).exists()})).collect();
    Ok(json!({"root": display(fs.root()), "folders": folders}))
}

/// Hide `given`: a full path (the host's folder dialog) or a path in Files. A folder that is hidden already changes nothing.
pub fn add(paths: &Paths, given: &str) -> Result<Value, String> {
    let _one = CHANGE.lock().unwrap_or_else(|e| e.into_inner());
    let fs = Fs::open(paths).map_err(coded)?;
    let rel = private::clean(&relative(fs.root(), given)?, fs.settings.max_path_chars).map_err(|e| format!("{e} [bad_path]"))?;
    let real = rel.split('/').fold(fs.root().to_path_buf(), |p, s| p.join(s));
    let real = std::fs::canonicalize(real).ok().filter(|p| p.is_dir()).ok_or_else(|| format!("there is no folder '{rel}' in your Files [not_found]"))?;
    if fs.root().starts_with(&real) {
        return Err("the Files folder itself cannot be hidden [bad_path]".into());
    }
    // Apps keep the person's records there (docs/collection-sync): hidden, every one of them would stop working.
    let files = fs.root();
    if let Ok(c) = std::fs::canonicalize(files.join(crate::collections::FOLDER)) {
        if c.starts_with(&real) || real.starts_with(&c) {
            return Err(format!("apps keep your data in '{}', so it cannot be hidden [bad_path]", crate::collections::FOLDER));
        }
    }
    let hidden = match fs.real_path(&rel) {
        Ok(_) => false,
        Err(FsError::Private) => true,
        Err(e) => return Err(coded(e)),
    };
    if !hidden {
        let mut list = fs.settings.private.clone();
        list.push(rel);
        save(paths, &list)?;
    }
    view(paths)
}

/// Show `path` (an entry of the list, as [`view`] gave it) to apps again.
pub fn remove(paths: &Paths, path: &str) -> Result<Value, String> {
    let _one = CHANGE.lock().unwrap_or_else(|e| e.into_inner());
    let fs = Fs::open(paths).map_err(coded)?;
    let list: Vec<String> = fs.settings.private.iter().filter(|p| *p != path).cloned().collect();
    if list.len() == fs.settings.private.len() {
        return Err(format!("'{path}' is not in the list [not_found]"));
    }
    save(paths, &list)?;
    view(paths)
}

/// `given` relative to the root. A full path keeps its last name as it is (a link there is hidden as the link and its target).
fn relative(root: &Path, given: &str) -> Result<String, String> {
    let p = PathBuf::from(given.trim());
    if !p.is_absolute() {
        return Ok(given.to_string());
    }
    if std::fs::canonicalize(&p).is_ok_and(|r| r == root) {
        return Ok(String::new());
    }
    let place = match (p.parent().map(std::fs::canonicalize), p.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => return Err(format!("there is no folder '{given}' [not_found]")),
    };
    let rel = place.strip_prefix(root).map_err(|_| format!("that folder is not in your Files ({}), so apps cannot see it already [bad_path]", display(root)))?;
    Ok(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

/// Write the list to `os.json`, every other key kept. A damaged os.json is the person's file: refused, never written over.
fn save(paths: &Paths, list: &[String]) -> Result<(), String> {
    let file = paths.os_json();
    let mut os: Value = store::read_json(&file).map_err(|e| format!("os.json is unreadable, left as it was: {e} [io]"))?.unwrap_or_else(|| json!({}));
    let fs = os.as_object_mut().ok_or("os.json is not an object [io]")?.entry("fs").or_insert_with(|| json!({}));
    fs.as_object_mut().ok_or("the 'fs' part of os.json is not an object [io]")?.insert("private".into(), json!(list));
    paths.ensure().map_err(|e| format!("{e} [io]"))?;
    store::write_json(&file, &os).map_err(|e| format!("the list could not be saved ({:?}) [io]", e.kind()))
}
