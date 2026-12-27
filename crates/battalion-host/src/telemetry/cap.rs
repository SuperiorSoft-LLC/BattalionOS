// SPDX-License-Identifier: MPL-2.0
//! WEB-7: the `telemetry.*` capability: `telemetry.now` and `telemetry.range {from, to, group}`. It answers only the OS's own
//! caller (the shell), and only a person who holds the right `os.telemetry.read`: an app never reads another person's cost.

use super::Telemetry;
use crate::caps::{CapError, Caller, Capability};
use crate::paths::Paths;
use serde_json::{json, Value};

pub const PREFIX: &str = "telemetry.";
/// The right (UR-5) a person needs.
pub const RIGHT: &str = "os.telemetry.read";
/// The permission an app would have to ask for: no app is granted it (the OS's own caller holds it).
pub const PERMISSION: &str = "telemetry.read";

pub struct TelemetryCap {
    paths: Paths,
}

impl TelemetryCap {
    pub fn new(paths: Paths) -> TelemetryCap {
        TelemetryCap { paths }
    }
}

/// Does `user` hold `right`? The owner always does; any other person holds what their role gives (`etc/roles.json`).
pub fn holds(paths: &Paths, user: &crate::paths::UserId, right: &str) -> bool {
    if user.is_owner() {
        return true;
    }
    let sys = paths.system();
    let (Ok(users), Ok(roles)) = (crate::userreg::load_users(&sys), crate::userreg::load_roles(&sys)) else { return false };
    users.users.iter().find(|u| u.id == user.as_str()).is_some_and(|u| roles.has_right(&u.role, right))
}

impl Capability for TelemetryCap {
    fn prefix(&self) -> &'static str {
        PREFIX
    }
    fn permission(&self) -> Option<&'static str> {
        Some(PERMISSION)
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        if caller.id != "os" || !holds(&self.paths, &caller.user, RIGHT) {
            return Err(CapError::new("denied", "telemetry is for a person who holds os.telemetry.read"));
        }
        let t = Telemetry::of(&self.paths);
        match cmd {
            "telemetry.now" => Ok(json!({"on": t.is_on(), "now": t.now(), "bucketMs": t.settings().bucket_ms})),
            "telemetry.range" => {
                let n = |k: &str| args.get(k).and_then(Value::as_u64);
                let (from, to) = (n("from").unwrap_or(0), n("to").unwrap_or(u64::MAX));
                let group = args.get("group").and_then(Value::as_str).unwrap_or("minute");
                Ok(json!({"lines": t.range(from, to, group), "bucketMs": t.settings().bucket_ms}))
            }
            other => Err(CapError::new("unknown_command", format!("'{other}' is not a telemetry command"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::UserId;

    fn caller(id: &str, user: &str) -> Caller {
        Caller { id: id.into(), permissions: vec![PERMISSION.into()], user: UserId::new(user).unwrap() }
    }

    fn home(name: &str) -> (crate::test_dir::TestDir, Paths) {
        let d = crate::test_dir::TestDir::new(name);
        let p = Paths::new(d.join("os"));
        p.ensure().unwrap();
        (d, p)
    }

    #[test]
    fn the_owner_reads_and_an_app_never_does() {
        let (_d, p) = home("telcap-owner");
        let cap = TelemetryCap::new(p);
        assert!(cap.call(&caller("os", "owner"), "telemetry.now", &json!({})).is_ok());
        assert!(cap.call(&caller("os", "owner"), "telemetry.range", &json!({"from": 0, "to": 10})).is_ok());
        let e = cap.call(&caller("notes", "owner"), "telemetry.now", &json!({})).unwrap_err();
        assert_eq!(e.code, "denied", "an app is refused even when its person is the owner");
        assert_eq!(cap.call(&caller("os", "owner"), "telemetry.nope", &json!({})).unwrap_err().code, "unknown_command");
    }

    #[test]
    fn a_role_without_the_right_is_refused_and_admin_holds_it() {
        let (_d, p) = home("telcap-roles");
        let mut users = crate::userreg::Users::default();
        for (id, role) in [("ann", "admin"), ("bob", "user"), ("gil", "guest")] {
            users.users.push(crate::userreg::UserRecord { id: id.into(), name: id.into(), role: role.into(), created: 0, login: None, auth: vec![] });
        }
        crate::store::write_json(&p.system().users_json(), &users).unwrap();
        let cap = TelemetryCap::new(p);
        assert!(cap.call(&caller("os", "ann"), "telemetry.now", &json!({})).is_ok(), "an admin holds os.telemetry.read");
        for who in ["bob", "gil", "nobody"] {
            assert_eq!(cap.call(&caller("os", who), "telemetry.now", &json!({})).unwrap_err().code, "denied", "{who}");
        }
    }
}
