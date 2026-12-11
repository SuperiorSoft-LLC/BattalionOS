// SPDX-License-Identifier: MPL-2.0
//! UR-1: the user registry (`etc/users.json`) and the rights table (`etc/roles.json`), `docs/user-roles.md` 2.3 and 3.1.
//! Data, not code: the code knows rights and exactly one role by name (`owner`). Written atomically. UR-4 reads them at
//! sign-in ([`crate::principal`]); a home without them signs in the built-in owner, as before.

use crate::paths::{SystemPaths, OWNER_ID};
use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const OWNER_ROLE: &str = "owner";
/// The shipped guest role (off until `login.guestEnabled`).
pub const GUEST_ROLE: &str = "guest";
/// Every right the code knows (3.1). The owner holds all of them, always.
pub const RIGHTS: &[&str] = &[
    "os.users.manage",
    "os.apps.install",
    "os.apps.install.self",
    "os.apps.use",
    "os.modules",
    "os.settings",
    "os.update",
    "os.trust",
    "os.login",
    // WEB-7: read the System view (host, per-app cost, call latency, people); the owner and an admin hold it.
    "os.telemetry.read",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginSettings {
    pub enabled: bool,
    pub default_user: String,
    pub lock_on_os_lock: bool,
    /// UR-4 (owner question 5): stop the previous user's apps on a desktop user switch. Off: they keep running.
    #[serde(default)]
    pub stop_apps_on_switch: bool,
    /// UR-5 (owner question 2): the `guest` role is shipped but off. A user whose role is `guest` cannot sign in until the owner
    /// turns this on.
    #[serde(default)]
    pub guest_enabled: bool,
    /// UR-7: the shortest password the `password` provider takes (counted in characters).
    #[serde(default = "default_min_password_chars")]
    pub min_password_chars: usize,
}
/// UR-7: the shipped shortest password, the same as the keystore's passphrase floor.
pub const DEFAULT_MIN_PASSWORD_CHARS: usize = 8;
fn default_min_password_chars() -> usize {
    DEFAULT_MIN_PASSWORD_CHARS
}
impl Default for LoginSettings {
    fn default() -> Self {
        LoginSettings { enabled: false, default_user: OWNER_ID.to_string(), lock_on_os_lock: true, stop_apps_on_switch: false, guest_enabled: false, min_password_chars: DEFAULT_MIN_PASSWORD_CHARS }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthMethod {
    pub provider: String,
    #[serde(rename = "ref")]
    pub reference: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRecord {
    pub id: String,
    pub name: String,
    pub role: String,
    pub created: u64,
    #[serde(default)]
    pub auth: Vec<AuthMethod>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Users {
    pub version: u32,
    #[serde(default)]
    pub login: LoginSettings,
    pub users: Vec<UserRecord>,
}
impl Default for Users {
    /// One built-in `owner`, login off.
    fn default() -> Self {
        Users {
            version: 1,
            login: LoginSettings::default(),
            users: vec![UserRecord { id: OWNER_ID.to_string(), name: "Owner".to_string(), role: OWNER_ROLE.to_string(), created: 0, auth: vec![] }],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roles {
    pub version: u32,
    pub roles: BTreeMap<String, Vec<String>>,
}
impl Default for Roles {
    /// The shipped defaults of the 3.1 table. `owner` is listed for readers; the code grants it every right regardless.
    fn default() -> Self {
        let r = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut roles = BTreeMap::new();
        roles.insert(OWNER_ROLE.to_string(), r(RIGHTS));
        roles.insert("admin".to_string(), r(&["os.users.manage", "os.apps.install", "os.apps.install.self", "os.apps.use", "os.modules", "os.settings", "os.update", "os.telemetry.read"]));
        roles.insert("user".to_string(), r(&["os.apps.install.self", "os.apps.use"]));
        roles.insert("guest".to_string(), r(&["os.apps.use"]));
        Roles { version: 1, roles }
    }
}
impl Roles {
    /// The one place a right is decided: `owner` always holds every right (the lock-out guard); any other role holds what
    /// the table says; an unknown role holds nothing.
    pub fn has_right(&self, role: &str, right: &str) -> bool {
        role == OWNER_ROLE || self.roles.get(role).is_some_and(|v| v.iter().any(|x| x == right))
    }
}

/// Load `etc/users.json`. A missing file is the default (one owner); a damaged one is an error, never silently replaced.
pub fn load_users(paths: &SystemPaths) -> std::io::Result<Users> {
    let mut users = store::read_json::<Users>(&paths.users_json())?.unwrap_or_default();
    for u in &mut users.users {
        u.created = created_ms(u.created);
    }
    Ok(users)
}

/// UR-FIX-1: `created` is milliseconds since the epoch everywhere. An older record may hold seconds (UR-8A wrote them); a value
/// that is a plausible Unix-seconds time (2001 to 5138) is read as seconds and scaled, anything else is already milliseconds
/// (or the unset 0). The file is rewritten in ms the next time the registry is saved.
pub fn created_ms(v: u64) -> u64 {
    if (1_000_000_000..100_000_000_000).contains(&v) { v * 1000 } else { v }
}
pub fn save_users(paths: &SystemPaths, users: &Users) -> std::io::Result<()> {
    store::write_json(&paths.users_json(), users)
}
pub fn load_roles(paths: &SystemPaths) -> std::io::Result<Roles> {
    Ok(store::read_json::<Roles>(&paths.roles_json())?.unwrap_or_default())
}
pub fn save_roles(paths: &SystemPaths, roles: &Roles) -> std::io::Result<()> {
    store::write_json(&paths.roles_json(), roles)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn home(tag: &str) -> (crate::test_dir::TestDir, SystemPaths) {
        let d = crate::test_dir::TestDir::new(&format!("bos-userreg-{tag}"));
        let p = SystemPaths::new(d.to_path_buf());
        (d, p)
    }
    #[test]
    fn missing_files_give_one_owner_and_no_write() {
        let (_d, p) = home("missing");
        let u = load_users(&p).unwrap();
        assert_eq!(u.users.len(), 1);
        assert_eq!(u.users[0].id, "owner");
        assert!(!u.login.enabled);
        assert!(!p.users_json().exists(), "loading writes nothing");
    }
    #[test]
    fn users_round_trip_and_leave_no_temp() {
        let (_d, p) = home("rt");
        let mut u = Users::default();
        u.users.push(UserRecord { id: "sam".into(), name: "Sam".into(), role: "user".into(), created: 5, auth: vec![AuthMethod { provider: "password".into(), reference: "k".into() }] });
        save_users(&p, &u).unwrap();
        assert_eq!(load_users(&p).unwrap(), u);
        let names: Vec<_> = std::fs::read_dir(p.etc()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["users.json".to_string()]);
        let _ = std::fs::remove_dir_all(p.root());
    }
    #[test]
    fn json_shape_matches_the_design() {
        let v = serde_json::to_value(Users::default()).unwrap();
        assert_eq!(v["login"]["defaultUser"], "owner");
        assert_eq!(v["login"]["lockOnOsLock"], true);
        assert_eq!(v["login"]["stopAppsOnSwitch"], false);
        let old: Users = serde_json::from_str(r#"{"version":1,"login":{"enabled":false,"defaultUser":"owner","lockOnOsLock":true},"users":[]}"#).unwrap();
        assert!(!old.login.stop_apps_on_switch, "a UR-1 file without the key reads as off");
        assert_eq!(v["users"][0]["auth"], serde_json::json!([]));
    }
    #[test]
    fn damaged_file_is_an_error_not_a_reset() {
        let (_d, p) = home("bad");
        std::fs::create_dir_all(p.etc()).unwrap();
        std::fs::write(p.users_json(), "{nope").unwrap();
        assert!(load_users(&p).is_err());
        assert_eq!(std::fs::read_to_string(p.users_json()).unwrap(), "{nope");
        let _ = std::fs::remove_dir_all(p.root());
    }
    #[test]
    fn rights_table_matches_section_3_1() {
        let r = Roles::default();
        for right in RIGHTS {
            assert!(r.has_right("owner", right));
        }
        assert!(r.has_right("owner", "anything.new"), "owner holds every right, listed or not");
        assert!(r.has_right("admin", "os.users.manage") && !r.has_right("admin", "os.trust") && !r.has_right("admin", "os.login"));
        assert!(r.has_right("user", "os.apps.install.self") && !r.has_right("user", "os.apps.install"));
        assert!(r.has_right("guest", "os.apps.use") && !r.has_right("guest", "os.apps.install.self"));
        assert!(!r.has_right("nobody", "os.apps.use"));
    }
    #[test]
    fn roles_round_trip() {
        let (_d, p) = home("roles");
        let mut r = Roles::default();
        r.roles.get_mut("user").unwrap().push("os.update".into());
        save_roles(&p, &r).unwrap();
        assert_eq!(load_roles(&p).unwrap(), r);
        let _ = std::fs::remove_dir_all(p.root());
    }
}
