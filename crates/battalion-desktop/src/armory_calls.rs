// SPDX-License-Identifier: MPL-2.0
//! BOS-ARMORY-APP-1: the Armory's page calls (`os_armory_*`), served by `os_frame_armory` for the app of a frame. Pure rules,
//! tested without a window: the call names (frozen in docs/commands.md), who may make them (an app holding `armory.manage`,
//! installed signed by the OS key), and the arguments each takes. Each call runs the body of the shell command of the same
//! job (`commands.rs`), so the answers are the same.
//!
//! The app a call acts on is `app` in the arguments, never `id`: a frame message's `id` is always the frame's own app.

use serde_json::Value;

pub const LIST: &str = "os_armory_list";
pub const CATALOG: &str = "os_armory_catalog";
pub const INSTALL: &str = "os_armory_install";
pub const UPDATE: &str = "os_armory_update";
pub const UPDATE_LATER: &str = "os_armory_update_later";
pub const ROLLBACK: &str = "os_armory_rollback";
pub const REMOVE: &str = "os_armory_remove";
pub const SET_CHANNEL: &str = "os_armory_set_channel";
pub const SWITCH_SOURCE: &str = "os_armory_switch_source";
/// APP-COMPAT-1: "Update x (local build: <repo>)" and "Back to release".
pub const UPDATE_LOCAL: &str = "os_armory_update_local";
pub const BACK_TO_RELEASE: &str = "os_armory_back_to_release";
pub const INSTALL_FROM_FOLDER: &str = "os_armory_install_from_folder";
pub const LOCAL_REPOS: &str = "os_armory_local_repos";
pub const LOCAL_REPO_ADD: &str = "os_armory_local_repo_add";
pub const LOCAL_REPO_RENAME: &str = "os_armory_local_repo_rename";
pub const LOCAL_REPO_REMOVE: &str = "os_armory_local_repo_remove";
pub const LOCAL_REPO_LINK: &str = "os_armory_local_repo_link";
pub const OS_STATE: &str = "os_armory_os_state";
pub const OS_CHECK: &str = "os_armory_os_check";
pub const OS_SET_CHANNEL: &str = "os_armory_os_set_channel";
pub const OS_INSTALL: &str = "os_armory_os_install";
pub const OPEN: &str = "os_armory_open";

/// Every page call, in the order docs/commands.md lists them.
pub const COMMANDS: &[&str] = &[
    LIST, CATALOG, INSTALL, UPDATE, UPDATE_LATER, ROLLBACK, REMOVE, SET_CHANNEL, SWITCH_SOURCE, UPDATE_LOCAL, BACK_TO_RELEASE, INSTALL_FROM_FOLDER, LOCAL_REPOS, LOCAL_REPO_ADD, LOCAL_REPO_RENAME, LOCAL_REPO_REMOVE, LOCAL_REPO_LINK, OS_STATE, OS_CHECK,
    OS_SET_CHANNEL, OS_INSTALL, OPEN,
];

/// May app `id` make Armory call `cmd`? `holds`: the host's check (the installed manifest asks for `armory.manage` and its
/// pinned key is the OS key). The refusal says why, so a developer knows what is missing.
pub fn require(id: &str, holds: bool, cmd: &str) -> Result<(), String> {
    if !COMMANDS.contains(&cmd) {
        return Err(format!("'{cmd}' is not an Armory call"));
    }
    if holds {
        Ok(())
    } else {
        Err(format!("app '{id}' may not make Armory calls: only an app with the '{}' permission, signed by BattalionOS itself, may [permission]", battalion_app_api::manifest::PERM_ARMORY_MANAGE))
    }
}

/// A text argument, when given.
pub fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

/// A text argument the call needs.
pub fn need(args: &Value, key: &str, cmd: &str) -> Result<String, String> {
    text(args, key).filter(|v| !v.is_empty()).ok_or_else(|| format!("{cmd} needs '{key}' [bad_args]"))
}

/// A flag argument (absent = `None`).
pub fn flag(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_holder_makes_armory_calls() {
        for c in COMMANDS {
            assert!(require("armory", true, c).is_ok(), "{c}");
            let e = require("files", false, c).unwrap_err();
            assert!(e.contains("armory.manage") && e.contains("[permission]"), "{e}");
        }
        assert!(require("armory", true, "os_exit").is_err(), "a holder gets the Armory calls, nothing else");
        assert!(require("armory", true, "os_install_app").is_err(), "the shell command names are not page calls");
    }
    #[test]
    fn the_target_app_is_an_argument_of_its_own() {
        let a = json!({"app": "files", "channel": "stable", "now": true});
        assert_eq!(need(&a, "app", INSTALL).unwrap(), "files");
        assert_eq!(text(&a, "channel").as_deref(), Some("stable"));
        assert_eq!(flag(&a, "now"), Some(true));
        assert!(need(&json!({}), "app", INSTALL).unwrap_err().contains("[bad_args]"));
        assert!(need(&json!({"app": ""}), "app", INSTALL).is_err());
    }
    #[test]
    fn every_call_is_frozen_in_the_docs() {
        let docs = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/commands.md")).unwrap();
        for c in COMMANDS {
            assert!(docs.contains(&format!("`{c}`")), "{c} missing from docs/commands.md");
        }
    }
}
