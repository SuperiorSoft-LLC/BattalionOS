// SPDX-License-Identifier: MPL-2.0
//! OS-ENV-1: the environment the OS gives every process it starts, on top of the BattalionOS Path ([`crate::tools`]). Knows no app
//! and no tool by name.
//!
//! ```text
//! every process the OS starts (process part, install init, a tool in a BattalionOS terminal)
//!   BOS_APP_DATA    = the writable data folder of the app it belongs to (its state folder), created before the start
//!                     a terminal: the app that placed the command (tools.json), else the app that opened the terminal,
//!                     else <home>/data/_tools/<command> (a command no app placed, opened by the OS)
//!   XDG_CONFIG_HOME = $BOS_APP_DATA/config   XDG_DATA_HOME = $BOS_APP_DATA/data   (created; a value already given wins)
//!   exports.env     = every installed app's exports: NAME = <that app's data folder>/<value>   (a value already given wins)
//!
//! app.json exports.env {NAME: "<path in the app's data folder>"}: NAME is BOS_<ID>_*, never one the OS sets (manifest checks);
//! a NAME another installed app exports refuses the install / update / dev registration (tools::check_clash).
//! ```
//!
//! Read at each start, so an install, update or removal applies to the next process the OS starts, with no restart.

use crate::state::{AppState, Current};
use crate::Paths;
use battalion_app_api::env;
use battalion_app_api::manifest::{export_env_problem, Manifest};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// The folder under `<home>/data/` that holds the data folders of commands no app placed. Not an app id (ids have no `_`), so
/// it never meets an app's own folder.
pub const TOOLS_DATA: &str = "_tools";

/// One variable an installed app exports, resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvExport {
    pub app: String,
    pub name: String,
    /// As the manifest says it (relative to the app's data folder).
    pub value: String,
    /// What the variable holds: the app's data folder joined with `value`.
    pub path: PathBuf,
}

/// The manifest of app `id`'s current version, when it is installed (not absent or being removed). Read as stored: it was
/// checked when it was placed.
pub fn current_manifest(paths: &Paths, id: &str) -> Option<Manifest> {
    let cur = Current::load(&paths.current_json(id).ok()?).ok().flatten()?;
    if matches!(cur.state, AppState::Absent | AppState::Removing) {
        return None;
    }
    let dir = paths.content_dir(id, &cur.version).ok()?;
    serde_json::from_str(&std::fs::read_to_string(dir.join("app.json")).ok()?).ok()
}

/// The data folder of app `id`: the state folder its process part gets (`BATTALION_STATE_DIR`: the manifest's own `state.dir`,
/// else `<home>/data/<id>`). `None` for an id that is not one.
pub fn app_data_dir(paths: &Paths, id: &str) -> Option<PathBuf> {
    match current_manifest(paths, id) {
        Some(m) => crate::supervisor::state_dir_of(&m, paths, id).ok(),
        None => paths.data_dir(id).ok(),
    }
}

/// The data folder of command `name` when no app placed it: `<home>/data/_tools/<name>` (the file name without its extension,
/// anything but a-z, 0-9, '-', '_', '.' as '_').
pub fn tool_data_dir(paths: &Paths, name: &str) -> PathBuf {
    // Both separators on every OS, so a name means the same folder wherever it is read.
    let file = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let base = match file.rfind('.') {
        Some(i) if i > 0 => &file[..i],
        _ => file,
    };
    let mut clean: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c.to_ascii_lowercase() } else { '_' }).collect();
    if clean.is_empty() || clean.chars().all(|c| c == '.') {
        clean = "_".into();
    }
    paths.root().join("data").join(TOOLS_DATA).join(clean)
}

/// The ids of the apps with a folder under `<home>/apps/`, sorted.
fn app_ids(paths: &Paths) -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir(paths.apps()).into_iter().flatten().flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).filter(|i| battalion_app_api::manifest::valid_id(i)).collect();
    ids.sort();
    ids
}

/// Every variable the installed apps export, by app id then name. An entry that does not pass the manifest's checks any more is
/// left out, and a name a first app (by id) exports is not taken by a later one (install refuses that; this holds on a
/// hand-edited home too).
pub fn exports(paths: &Paths) -> Vec<EnvExport> {
    let mut out: Vec<EnvExport> = Vec::new();
    for id in app_ids(paths) {
        let Some(m) = current_manifest(paths, &id) else { continue };
        if m.exports.env.is_empty() || m.id != id {
            continue;
        }
        let Some(data) = crate::supervisor::state_dir_of(&m, paths, &id).ok() else { continue };
        for (name, value) in &m.exports.env {
            if let Some(why) = export_env_problem(&id, name, value) {
                crate::oslog::line(format!("appenv: {id}: export left out: {why}"));
                continue;
            }
            if out.iter().any(|e| e.name.eq_ignore_ascii_case(name)) {
                continue;
            }
            let path = if value == "." { data.clone() } else { data.join(value) };
            out.push(EnvExport { app: id.clone(), name: name.clone(), value: value.clone(), path });
        }
    }
    out
}

/// The installed app other than `manifest.id` that already exports a name `manifest` exports: `(name, owner)`.
pub fn export_clash(paths: &Paths, manifest: &Manifest) -> Option<(String, String)> {
    if manifest.exports.env.is_empty() {
        return None;
    }
    exports(paths).into_iter().filter(|e| e.app != manifest.id).find(|e| manifest.exports.env.keys().any(|n| n.eq_ignore_ascii_case(&e.name))).map(|e| (e.name, e.app))
}

/// Give `env` (the variables a process is started with on top of the inherited ones) `BOS_APP_DATA` = `data` (created, with its
/// `config` and `data` folders), `XDG_CONFIG_HOME` / `XDG_DATA_HOME` under it, and every installed app's exports. `BOS_APP_DATA`
/// is always the OS's; a variable `env` already holds otherwise wins (the caller's own value).
pub fn apply(paths: &Paths, data: &Path, env: &mut Vec<(String, String)>) {
    let config = data.join("config");
    let xdg_data = data.join("data");
    for d in [&config, &xdg_data] {
        if let Err(e) = std::fs::create_dir_all(d) {
            crate::oslog::line(format!("appenv: could not create {}: {e}", d.display()));
        }
    }
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(env::BOS_APP_DATA));
    env.push((env::BOS_APP_DATA.into(), data.display().to_string()));
    let add = |env: &mut Vec<(String, String)>, k: &str, v: &Path| {
        if !env.iter().any(|(n, _)| n.eq_ignore_ascii_case(k)) {
            env.push((k.to_string(), v.display().to_string()));
        }
    };
    add(env, env::XDG_CONFIG_HOME, &config);
    add(env, env::XDG_DATA_HOME, &xdg_data);
    for e in exports(paths) {
        add(env, &e.name, &e.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(paths: &Paths, id: &str, exports: serde_json::Value) {
        let dir = paths.version_dir(id, "1.0.0").unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let m = serde_json::json!({"manifest": 1, "id": id, "name": id, "version": "1.0.0", "contract": {"min": 1, "max": 1}, "ui": {"entry": "index.html"}, "exports": {"env": exports}});
        std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
        let cur = Current { version: "1.0.0".into(), previous: None, state: AppState::Stopped, public_key: String::new() };
        crate::store::write_json(&paths.current_json(id).unwrap(), &cur).unwrap();
    }

    fn home() -> (tempfile::TempDir, Paths) {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::new(t.path().join("home"));
        (t, p)
    }

    #[test]
    fn apply_gives_app_data_xdg_and_exports() {
        let (_t, p) = home();
        install(&p, "services", serde_json::json!({"BOS_SERVICES_HOME": ".", "BOS_SERVICES_LOGS": "logs/x"}));
        let data = p.data_dir("starbase").unwrap();
        let mut env = vec![("BOS_APP_DATA".to_string(), "stale".to_string())];
        apply(&p, &data, &mut env);
        let get = |k: &str| env.iter().filter(|(n, _)| n == k).map(|(_, v)| v.clone()).collect::<Vec<_>>();
        assert_eq!(get("BOS_APP_DATA"), [data.display().to_string()], "one value, the OS's");
        assert_eq!(get("XDG_CONFIG_HOME"), [data.join("config").display().to_string()]);
        assert_eq!(get("XDG_DATA_HOME"), [data.join("data").display().to_string()]);
        assert!(data.join("config").is_dir() && data.join("data").is_dir(), "created on first use");
        assert_eq!(get("BOS_SERVICES_HOME"), [p.data_dir("services").unwrap().display().to_string()]);
        assert_eq!(get("BOS_SERVICES_LOGS"), [p.data_dir("services").unwrap().join("logs/x").display().to_string()]);
    }

    #[test]
    fn a_value_already_given_wins_except_app_data() {
        let (_t, p) = home();
        install(&p, "services", serde_json::json!({"BOS_SERVICES_HOME": "."}));
        let mut env = vec![("XDG_CONFIG_HOME".to_string(), "/mine".to_string()), ("BOS_SERVICES_HOME".to_string(), "/dev-channel".to_string())];
        apply(&p, &p.data_dir("x1").unwrap(), &mut env);
        assert!(env.contains(&("XDG_CONFIG_HOME".into(), "/mine".into())) && env.contains(&("BOS_SERVICES_HOME".into(), "/dev-channel".into())));
        assert_eq!(env.iter().filter(|(k, _)| k == "BOS_SERVICES_HOME" || k == "XDG_CONFIG_HOME").count(), 2);
    }

    #[test]
    fn removed_apps_and_bad_entries_export_nothing() {
        let (_t, p) = home();
        install(&p, "gone", serde_json::json!({"BOS_GONE_HOME": "."}));
        let mut cur: Current = crate::store::read_json(&p.current_json("gone").unwrap()).unwrap().unwrap();
        cur.state = AppState::Absent;
        crate::store::write_json(&p.current_json("gone").unwrap(), &cur).unwrap();
        // A hand-edited home: names that are not the app's, reserved, or leave its folder are left out.
        install(&p, "evil", serde_json::json!({"PATH": ".", "BOS_APP_DATA": ".", "BOS_OTHER_X": ".", "BOS_EVIL_UP": "../x", "BOS_EVIL_OK": "a"}));
        let names: Vec<String> = exports(&p).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["BOS_EVIL_OK"]);
    }

    #[test]
    fn a_name_another_app_exports_is_a_clash() {
        let (_t, p) = home();
        // `my` may export BOS_MY_APP_HOME (its own prefix BOS_MY_); so may `my-app`: the second one is refused.
        install(&p, "my", serde_json::json!({"BOS_MY_APP_HOME": "."}));
        let other: Manifest = serde_json::from_value(serde_json::json!({"manifest": 1, "id": "my-app", "name": "x", "version": "1.0.0", "contract": {"min": 1, "max": 1}, "exports": {"env": {"BOS_MY_APP_HOME": "."}}})).unwrap();
        assert_eq!(export_clash(&p, &other), Some(("BOS_MY_APP_HOME".into(), "my".into())));
        // The app itself (an update) never clashes with its own installed version.
        let same: Manifest = serde_json::from_value(serde_json::json!({"manifest": 1, "id": "my", "name": "x", "version": "2.0.0", "contract": {"min": 1, "max": 1}, "exports": {"env": {"BOS_MY_APP_HOME": "."}}})).unwrap();
        assert_eq!(export_clash(&p, &same), None);
    }

    #[test]
    fn a_command_no_app_placed_gets_a_folder_of_its_own() {
        let (_t, p) = home();
        let d = tool_data_dir(&p, "C:\\Tools\\My Tool.EXE");
        assert_eq!(d, p.root().join("data").join("_tools").join("my_tool"));
        assert_eq!(tool_data_dir(&p, ".."), p.root().join("data").join("_tools").join("_"));
    }
}
