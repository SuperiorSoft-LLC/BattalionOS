// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-2: the shared collections the installed apps declare (`collections` in app.json). The registry is derived from
//! the installed manifests every time it is asked for, so install, update, rollback and uninstall need no bookkeeping of
//! their own, and nothing here ever deletes a file. Names no collection.

use crate::fs::{Fs, FsError};
use crate::paths::Paths;
use battalion_app_api::manifest::CollectionAccess;
use battalion_app_api::Manifest;
use std::collections::BTreeMap;
use std::path::Path;

/// The folder under the OS root that holds every collection.
pub const FOLDER: &str = "Collections";
/// The definition kept beside a collection's records.
pub const DEFINITION: &str = "collection.json";

/// One collection as the installed apps declare it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    /// The title of the first declaring app, by app id.
    pub title: String,
    /// Declaring app id -> its access.
    pub apps: BTreeMap<String, CollectionAccess>,
    /// At least one declaring app would like it on the person's other devices.
    pub sync_wanted: bool,
}

/// Slug -> collection, from the installed manifests.
pub fn registry<'a>(manifests: impl IntoIterator<Item = &'a Manifest>) -> BTreeMap<String, Collection> {
    let mut sorted: Vec<&Manifest> = manifests.into_iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let mut out: BTreeMap<String, Collection> = BTreeMap::new();
    for m in sorted {
        for (slug, spec) in &m.collections {
            let c = out.entry(slug.clone()).or_insert_with(|| Collection { title: spec.title.clone(), apps: BTreeMap::new(), sync_wanted: false });
            c.apps.insert(m.id.clone(), spec.access);
            c.sync_wanted |= spec.sync;
        }
    }
    out
}

/// Write each definition of `manifest` (package folder `content`) that its collection does not have yet. Never replaces
/// one. A failure is logged and never undoes the install.
pub fn seed_definitions(paths: &Paths, manifest: &Manifest, content: &Path) {
    for (slug, spec) in &manifest.collections {
        let Some(def) = &spec.definition else { continue };
        if let Err(e) = seed(paths, slug, content, def) {
            crate::oslog::line(format!("collections: {}: the definition of '{slug}' was not written: {e}", manifest.id));
        }
    }
}

fn seed(paths: &Paths, slug: &str, content: &Path, def: &str) -> Result<(), String> {
    let err = |e: FsError| e.to_string();
    let fs = crate::fs::open_for(paths).map_err(err)?;
    // A link at `Collections` or at the collection would put the file somewhere else.
    if first_link(&fs, &[FOLDER, slug, DEFINITION]).is_some() {
        return Err("a link is in the way".into());
    }
    let kept = format!("{FOLDER}/{slug}/{DEFINITION}");
    if fs.resolve(&kept).map_err(err)?.exists() {
        return Ok(());
    }
    // The definition must be a file of the package itself, wherever a link in it points.
    let real = std::fs::canonicalize(content.join(def)).map_err(|e| format!("{def}: {e}"))?;
    if !real.starts_with(std::fs::canonicalize(content).map_err(|e| e.to_string())?) {
        return Err(format!("{def} leaves the package"));
    }
    let max = fs.settings.write_max_bytes;
    if std::fs::metadata(&real).map_err(|e| e.to_string())?.len() > max {
        return Err(format!("{def} is more than {max} bytes (fs.writeMaxBytes)"));
    }
    let data = std::fs::read(&real).map_err(|e| e.to_string())?;
    serde_json::from_slice::<serde_json::Value>(&data).map_err(|e| format!("{def} is not JSON: {e}"))?;
    for dir in [FOLDER.to_string(), format!("{FOLDER}/{slug}")] {
        match fs.mkdir(&dir) {
            Ok(_) | Err(FsError::Exists) => {}
            Err(e) => return Err(err(e)),
        }
    }
    match fs.write(&kept, &data, false) {
        Ok(_) | Err(FsError::Exists) => Ok(()),
        Err(e) => Err(err(e)),
    }
}

/// The first part of `segs` under the OS root that is a link or junction, if one is.
pub fn first_link(fs: &Fs, segs: &[&str]) -> Option<usize> {
    let mut p = fs.root().to_path_buf();
    for (i, s) in segs.iter().enumerate() {
        p.push(s);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if crate::fs::is_link(&m) => return Some(i),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}
