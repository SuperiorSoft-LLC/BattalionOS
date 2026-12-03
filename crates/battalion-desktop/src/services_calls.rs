// SPDX-License-Identifier: MPL-2.0
//! CM-A7: the Services app's page calls (`os_services_*`), served by `os_frame_services` for the app of a frame. Pure rules,
//! tested without a window: the call names (the Services app's `apps/services/src/api.ts` CMD, frozen in docs/commands.md),
//! who may make them (an app holding `services.manage`, installed signed by the OS key: the Armory rule of
//! `armory_calls.rs`), the events the page hears, and the arguments each call takes.
//!
//! The service discovery calls of any app (`os_services_resolve`, `os_services_fetch`, `os_services_credentials`, CM-A9) are
//! NOT page calls of the Services app: they have their own gate (`services.connect:<name>`), so they are not listed here.

use serde_json::Value;

pub const TARGETS: &str = "os_services_targets";
pub const LIST: &str = "os_services_list";
pub const CATALOG: &str = "os_services_catalog";
pub const CATALOG_ADD: &str = "os_services_catalog_add";
/// CM-A7b: read a catalog source and answer who signed it (saves nothing).
pub const CATALOG_PROBE: &str = "os_services_catalog_probe";
/// CM-A7b: trust a catalog signer's key, after the person compared its fingerprint.
pub const CATALOG_TRUST: &str = "os_services_catalog_trust";
/// CM-A7b: `settings.set` of one engine setting (`edgeTls`, `managerReleaseKey`), audited.
pub const SETTINGS_SET: &str = "os_services_settings_set";
pub const LOGS: &str = "os_services_logs";
pub const BACKUPS: &str = "os_services_backups";
pub const BACKUP_RUN: &str = "os_services_backup_run";
pub const PLAN: &str = "os_services_plan";
pub const APPLY: &str = "os_services_apply";
pub const RESTART: &str = "os_services_restart";
pub const START: &str = "os_services_start";
pub const STOP: &str = "os_services_stop";
pub const SERVER_PROBE: &str = "os_services_server_probe";
pub const SERVER_TRUST: &str = "os_services_server_trust";
pub const SERVER_INSTALL: &str = "os_services_server_install";
pub const SERVER_PAIR: &str = "os_services_server_pair";
/// CM-UI4: forget a server on this PC (its entry, connection and pinned host key); what runs there stays.
pub const SERVER_REMOVE: &str = "os_services_server_remove";
/// CM-UI4: the plan of a manager update from a release file the person picked (current -> new version, the hash to sign).
pub const MANAGER_PLAN: &str = "os_services_manager_plan";
/// CM-UI4: `manager.update` with that release, signed over the plan hash shown.
pub const MANAGER_UPDATE: &str = "os_services_manager_update";
pub const ADOPTABLE: &str = "os_services_adoptable";
pub const AUDIT: &str = "os_services_audit";
pub const DEVICES: &str = "os_services_devices";
pub const DEVICES_KNOWN: &str = "os_services_devices_known";
/// CM-A7: "Start Docker Desktop", offered when This PC's Docker Desktop is installed but not running.
pub const DOCKER_START: &str = "os_services_docker_start";

/// Every page call, in the order docs/commands.md lists them.
pub const COMMANDS: &[&str] = &[
    TARGETS, LIST, CATALOG, CATALOG_ADD, CATALOG_PROBE, CATALOG_TRUST, LOGS, BACKUPS, BACKUP_RUN, PLAN, APPLY, RESTART, START, STOP, SERVER_PROBE, SERVER_TRUST, SERVER_INSTALL, SERVER_PAIR, ADOPTABLE, AUDIT, DEVICES,
    DEVICES_KNOWN, DOCKER_START, SETTINGS_SET, SERVER_REMOVE, MANAGER_PLAN, MANAGER_UPDATE,
];

/// The events to the page (`{bos: 1, event, ...}`), and the host event each rides on.
pub const EVENT_PROGRESS: &str = "os_services_progress";
pub const EVENT_DONE: &str = "os_services_done";
pub const EVENT_CHANGED: &str = "os_services_changed";
pub const HOST_PROGRESS: &str = "os://services-progress";
pub const HOST_DONE: &str = "os://services-done";
pub const HOST_CHANGED: &str = "os://services-changed";

/// The one target id of This PC (the embedded engine).
pub const THIS_PC: &str = "this-pc";

/// May app `id` make Services call `cmd`? `holds`: the host's check (the installed manifest asks for `services.manage` and
/// its pinned key is the OS key). The refusal says why, so a developer knows what is missing.
pub fn require(id: &str, holds: bool, cmd: &str) -> Result<(), String> {
    if !COMMANDS.contains(&cmd) {
        return Err(format!("bad_args: '{cmd}' is not a Services call"));
    }
    if holds {
        Ok(())
    } else {
        Err(format!(
            "permission: app '{id}' may not make Services calls: only an app with the '{}' permission, signed by BattalionOS itself, may",
            battalion_app_api::manifest::PERM_SERVICES_MANAGE
        ))
    }
}

/// A text argument, when given and not empty.
pub fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string)
}

/// A text argument the call needs.
pub fn need(args: &Value, key: &str, cmd: &str) -> Result<String, String> {
    text(args, key).ok_or_else(|| format!("bad_args: {cmd} needs '{key}'"))
}

/// A flag argument (absent = false).
pub fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A count argument, bounded by `max` (absent = `default`).
pub fn count(args: &Value, key: &str, default: u64, max: u64) -> u64 {
    args.get(key).and_then(Value::as_u64).unwrap_or(default).min(max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_holder_makes_services_calls() {
        for c in COMMANDS {
            assert!(require("services", true, c).is_ok(), "{c}");
            let e = require("files", false, c).unwrap_err();
            assert!(e.starts_with("permission:") && e.contains("services.manage"), "{e}");
        }
        assert!(require("services", true, "os_armory_list").is_err(), "a holder gets the Services calls, nothing else");
        assert!(require("services", true, "os_services_resolve").is_err(), "discovery has its own gate");
    }

    #[test]
    fn arguments() {
        let a = json!({"target": "this-pc", "service": "", "tail": 99999, "deleteData": true});
        assert_eq!(need(&a, "target", LIST).unwrap(), "this-pc");
        assert!(need(&a, "service", LOGS).unwrap_err().starts_with("bad_args:"), "empty is missing");
        assert_eq!(count(&a, "tail", 200, 5000), 5000);
        assert_eq!(count(&json!({}), "tail", 200, 5000), 200);
        assert!(flag(&a, "deleteData") && !flag(&a, "other"));
    }

    #[test]
    fn every_call_matches_the_app_and_is_frozen_in_the_docs() {
        let docs = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/commands.md")).unwrap();
        for c in COMMANDS.iter().chain([EVENT_PROGRESS, EVENT_DONE, EVENT_CHANGED, "os_frame_services"].iter()) {
            assert!(docs.contains(&format!("`{c}`")), "{c} missing from docs/commands.md");
        }
        // The Services app's own list (apps/services/src/api.ts CMD): each of its names is served here.
        let api = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/services/src/api.ts")).unwrap();
        let cmd = api.split("export const CMD = {").nth(1).unwrap().split("} as const").next().unwrap();
        let names: Vec<&str> = cmd.split('"').skip(1).step_by(2).collect();
        assert!(names.len() >= 20, "{names:?}");
        for n in names {
            assert!(COMMANDS.contains(&n), "{n} is in the app's api.ts but not served by os_frame_services");
        }
    }
}
