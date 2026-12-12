// SPDX-License-Identifier: MPL-2.0
//! The installed manifest of an app, as the shell commands read it (WEB-1: moved from the desktop host so the transport-neutral
//! shell table and the Tauri crate read it one way).

use crate::supervisor::platform_key;
use crate::Paths;
use battalion_app_api::{Manifest, CONTRACT};

/// The permissions the installed manifest of app `id` is granted (BOS-25: the native calls of a frame check them; SVC-APP-2: with the
/// `optionalPermissions` this OS knows). Read at every call,
/// so an update that changes them is followed.
pub fn permissions_of(paths: &Paths, id: &str) -> Result<Vec<String>, String> {
    Ok(manifest_of(paths, id)?.granted_permissions())
}

/// OPEN-WITH-1: the installed manifest of app `id` (its `fileTypes`, name and permissions).
pub fn manifest_of(paths: &Paths, id: &str) -> Result<Manifest, String> {
    let cur = installed(paths, id)?;
    manifest_in(&paths.content_dir(id, &cur.version).map_err(|e| e.0)?)
}

/// REF-MAN-1: the `current.json` of installed app `id` (the one place "is not installed" is said).
pub fn installed(paths: &Paths, id: &str) -> Result<crate::Current, String> {
    crate::Current::load(&paths.current_json(id).map_err(|e| e.0)?)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("app '{id}' is not installed"))
}

/// REF-MAN-1: the `app.json` in an installed version folder, parsed for this platform.
pub fn manifest_in(vdir: &std::path::Path) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(vdir.join("app.json")).map_err(|e| e.to_string())?;
    Manifest::parse(&text, &platform_key(), CONTRACT).map_err(|e| format!("manifest: {e:?}"))
}

/// BOS-NOTIFY-1: the installed manifest's permissions and name of app `id` (a desktop notice names the app it is for).
pub fn permissions_and_name(paths: &Paths, id: &str) -> Result<(Vec<String>, String), String> {
    let m = manifest_of(paths, id)?;
    Ok((m.granted_permissions(), m.name))
}

/// COLL-SYNC-8 / AUDIT-FIX-1: the one-time migration of app `id`'s own store into the collections its manifest `m` declares, run
/// on the ONE open path every app open goes through, before the page is handed to a frame: the desktop shell's frame
/// (`os_open_app_window` -> `os://app-open` -> `os_app_page`), the phone's slot (`os_app_page`, served by interception) and an
/// app's own window (the desktop's `open_app_window`) and bos-server's `os_app_page` (WEB-5). Returns the notices (`(title, text)`) of the collections that moved something. A
/// failure is logged and never stops the page; the migration runs again on the next open (it records nothing when it fails).
pub fn migrate_collections(paths: &crate::Paths, id: &str, m: &battalion_app_api::manifest::Manifest) -> Vec<(String, String)> {
    let declared: Vec<(String, String)> = m.collections.iter().map(|(slug, spec)| (slug.clone(), spec.title.clone())).collect();
    if declared.is_empty() {
        return Vec::new();
    }
    // MOD-SYNC-1: through the `sync.` module (`sync.migrate`), like every other sync step.
    let run = match crate::collsync::module::call(paths, "sync.migrate", serde_json::json!({"app": id, "declared": declared})) {
        Ok(v) => v,
        Err(e) => {
            crate::oslog::line(format!("collections: migration skipped: {}", e.message));
            return Vec::new();
        }
    };
    for e in run["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str()) {
        crate::oslog::line(format!("collections: migration {e}"));
    }
    let mut notices = Vec::new();
    for o in run["outcomes"].as_array().into_iter().flatten() {
        if let Some(text) = o["notice"].as_str() {
            crate::oslog::line(text);
            notices.push((format!("{} moved", o["title"].as_str().unwrap_or("")), text.to_string()));
        }
    }
    notices
}
