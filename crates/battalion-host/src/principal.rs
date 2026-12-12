// SPDX-License-Identifier: MPL-2.0
//! UR-4: the session principal (`docs/user-roles.md` 3.2, 4, 5): who is signed in, what role they hold, the rights that role
//! gives, and where their data lives. The host holds one per session (desktop: one at a time; headless: one per connection).
//!
//! - **Sign-in `auto`.** Login off (the default): the host signs `login.defaultUser` in with method `auto`, no window, no
//!   prompt. With no `etc/users.json` that is the built-in owner, so a login-off start is exactly today's start.
//! - **`auto` is local only** (decision 8.3): a non-local transport is refused, whatever the settings say. A headless home
//!   with login off accepts loopback connections only; to serve the network, login must be on (UR-7 adds the providers).
//! - **Login on.** `auto` is refused: a person signs in through a provider (UR-7). Nothing here signs anybody in silently.
//! - **Switch user** (desktop): the previous user's app processes keep running unless `login.stopAppsOnSwitch` (default off,
//!   owner question 5). [`Session::switch`] says which user's apps to stop; the host stops them through that user's supervisor.
//!
//! Rights are computed here from `etc/roles.json`; checking them on each shell command is UR-5.

use crate::paths::{SystemPaths, UserId, UserPaths};
use crate::userreg::{self, Roles, Users, RIGHTS};

/// The transport a sign-in arrives on. Only [`Transport::Local`] may use `auto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// The desktop window, the Android app, a loopback connection.
    Local,
    /// Anything that crossed a network (a headless WebSocket from another host).
    Remote,
}

/// The signed-in person: id, role and the rights the role holds, resolved once at sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub uid: UserId,
    pub role: String,
    pub rights: Vec<String>,
    /// The method that signed them in (`auto`, later `password`, ...).
    pub method: String,
}

impl Principal {
    /// The owner with every right, signed in by `auto`: what a home without `etc/users.json` signs in.
    pub fn owner() -> Principal {
        Principal { uid: UserId::owner(), role: userreg::OWNER_ROLE.to_string(), rights: RIGHTS.iter().map(|r| r.to_string()).collect(), method: AUTO.to_string() }
    }
    /// The principal of record `uid` in `users`, its rights from `roles`.
    pub fn of(users: &Users, roles: &Roles, uid: &UserId, method: &str) -> Result<Principal, SignInError> {
        let rec = users.users.iter().find(|u| u.id == uid.as_str()).ok_or_else(|| SignInError::UnknownUser(uid.to_string()))?;
        let role = if uid.is_owner() { userreg::OWNER_ROLE.to_string() } else { rec.role.clone() };
        if role == userreg::GUEST_ROLE && !users.login.guest_enabled {
            return Err(SignInError::GuestOff);
        }
        let rights = RIGHTS.iter().filter(|r| roles.has_right(&role, r)).map(|r| r.to_string()).collect();
        Ok(Principal { uid: uid.clone(), role, rights, method: method.to_string() })
    }
    pub fn holds(&self, right: &str) -> bool {
        self.rights.iter().any(|r| r == right)
    }
    /// Where this person's data lives.
    pub fn paths(&self, system: &SystemPaths) -> UserPaths {
        UserPaths::new(system.system(), self.uid.clone())
    }
    /// The home scoped to this person (the type every existing call site takes).
    pub fn scoped(&self, system: &SystemPaths) -> SystemPaths {
        system.as_user(&self.uid)
    }
}

/// The sign-in method of login off.
pub const AUTO: &str = "auto";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInError {
    /// `auto` over a non-local transport (8.3).
    NotLocal,
    /// Login is on: a provider must verify the person (UR-7).
    LoginOn,
    /// `defaultUser` (or the named user) is not in `etc/users.json`.
    UnknownUser(String),
    /// `etc/users.json` or `etc/roles.json` cannot be read; never replaced by a default.
    Registry(String),
    /// UR-5: the user's role is `guest` and the owner has not turned guests on (`login.guestEnabled`).
    GuestOff,
}

impl std::fmt::Display for SignInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignInError::NotLocal => f.write_str("automatic sign-in is for local connections only; turn login on to serve the network"),
            SignInError::LoginOn => f.write_str("login is on: sign in with a sign-in method"),
            SignInError::UnknownUser(u) => write!(f, "user '{u}' is not in etc/users.json"),
            SignInError::Registry(e) => write!(f, "the user registry cannot be read: {e}"),
            SignInError::GuestOff => f.write_str("guest sign-in is off; the owner can turn it on"),
        }
    }
}
impl std::error::Error for SignInError {}

/// Login off: sign `login.defaultUser` in with `auto`. Refused on a non-local transport and when login is on.
pub fn sign_in_auto(paths: &SystemPaths, transport: Transport) -> Result<Principal, SignInError> {
    if transport != Transport::Local {
        return Err(SignInError::NotLocal);
    }
    let users = userreg::load_users(&paths.system()).map_err(|e| SignInError::Registry(e.to_string()))?;
    if users.login.enabled {
        return Err(SignInError::LoginOn);
    }
    let roles = userreg::load_roles(&paths.system()).map_err(|e| SignInError::Registry(e.to_string()))?;
    let uid = UserId::new(&users.login.default_user).map_err(|_| SignInError::UnknownUser(users.login.default_user.clone()))?;
    Principal::of(&users, &roles, &uid, AUTO)
}

/// The desktop session: the one signed-in principal, and every user whose apps still run in the background.
#[derive(Debug, Clone)]
pub struct Session {
    current: Principal,
    /// Users signed out by a switch whose apps were left running (`login.stopAppsOnSwitch` off).
    background: Vec<UserId>,
}

/// What a switch asks the host to do with the previous user's apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnSwitch {
    /// Keep them running in the background (the default).
    KeepRunning(UserId),
    /// Stop them (`login.stopAppsOnSwitch` on).
    Stop(UserId),
    /// The same person signed in again: nothing to do.
    Same,
}

impl Session {
    pub fn new(current: Principal) -> Session {
        Session { current, background: Vec::new() }
    }
    pub fn current(&self) -> &Principal {
        &self.current
    }
    pub fn background(&self) -> &[UserId] {
        &self.background
    }
    /// `next` signs in. With `stop_apps_on_switch` off the previous user's apps keep running and the user is listed as
    /// background; on, the caller stops them.
    pub fn switch(&mut self, next: Principal, stop_apps_on_switch: bool) -> OnSwitch {
        if next.uid == self.current.uid {
            self.current = next;
            return OnSwitch::Same;
        }
        let prev = std::mem::replace(&mut self.current, next).uid;
        self.background.retain(|u| *u != self.current.uid);
        if stop_apps_on_switch {
            self.background.retain(|u| *u != prev);
            OnSwitch::Stop(prev)
        } else {
            if !self.background.contains(&prev) {
                self.background.push(prev.clone());
            }
            OnSwitch::KeepRunning(prev)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::userreg::{save_users, UserRecord};

    use crate::test_dir::TestDir;
    fn home(tag: &str) -> (TestDir, SystemPaths) {
        let d = TestDir::new(&format!("bos-principal-{tag}"));
        let p = SystemPaths::new(d.join("home"));
        (d, p)
    }
    fn with_sam(p: &SystemPaths, login_on: bool, default_user: &str) {
        let mut u = Users::default();
        u.login.enabled = login_on;
        u.login.default_user = default_user.into();
        u.users.push(UserRecord { id: "sam".into(), name: "Sam".into(), role: "user".into(), created: 1, login: None, auth: vec![] });
        save_users(p, &u).unwrap();
    }

    #[test]
    fn login_off_on_a_fresh_home_signs_in_the_owner_and_writes_nothing() {
        let (_d, p) = home("fresh");
        let who = sign_in_auto(&p, Transport::Local).unwrap();
        assert_eq!(who, Principal::owner());
        assert!(RIGHTS.iter().all(|r| who.holds(r)));
        assert!(!p.root().exists(), "a sign-in writes nothing");
        // Identical to today: the owner's scope is the unscoped home.
        assert_eq!(who.scoped(&p), p);
    }

    #[test]
    fn auto_is_refused_on_a_remote_transport_and_with_login_on() {
        let (_d, p) = home("strict");
        assert_eq!(sign_in_auto(&p, Transport::Remote), Err(SignInError::NotLocal));
        with_sam(&p, true, "owner");
        assert_eq!(sign_in_auto(&p, Transport::Local), Err(SignInError::LoginOn));
        assert_eq!(sign_in_auto(&p, Transport::Remote), Err(SignInError::NotLocal));
    }

    #[test]
    fn default_user_gets_its_role_rights() {
        let (_d, p) = home("sam");
        with_sam(&p, false, "sam");
        let who = sign_in_auto(&p, Transport::Local).unwrap();
        assert_eq!(who.uid.as_str(), "sam");
        assert_eq!(who.role, "user");
        assert!(who.holds("os.apps.use") && who.holds("os.apps.install.self"));
        assert!(!who.holds("os.apps.install") && !who.holds("os.trust"));
        assert_eq!(who.paths(&p).data_dir("my-app").unwrap(), p.root().join("users").join("sam").join("data").join("my-app"));
    }

    #[test]
    fn unknown_default_user_and_damaged_registry_are_errors() {
        let (_d, p) = home("bad");
        with_sam(&p, false, "nobody");
        assert_eq!(sign_in_auto(&p, Transport::Local), Err(SignInError::UnknownUser("nobody".into())));
        std::fs::write(p.users_json(), "{nope").unwrap();
        assert!(matches!(sign_in_auto(&p, Transport::Local), Err(SignInError::Registry(_))));
    }

    #[test]
    fn switch_keeps_the_previous_users_apps_unless_told() {
        let sam = Principal { uid: UserId::new("sam").unwrap(), role: "user".into(), rights: vec![], method: AUTO.into() };
        let mut s = Session::new(Principal::owner());
        assert_eq!(s.switch(sam.clone(), false), OnSwitch::KeepRunning(UserId::owner()));
        assert_eq!(s.background(), &[UserId::owner()]);
        assert_eq!(s.current().uid.as_str(), "sam");
        // Back to the owner: the owner is no longer background; sam is.
        assert_eq!(s.switch(Principal::owner(), false), OnSwitch::KeepRunning(sam.uid.clone()));
        assert_eq!(s.background(), &[sam.uid.clone()]);
        assert_eq!(s.switch(Principal::owner(), false), OnSwitch::Same);
        // stopAppsOnSwitch on: the previous user's apps are to be stopped and they are not background.
        assert_eq!(s.switch(sam.clone(), true), OnSwitch::Stop(UserId::owner()));
        assert!(s.background().is_empty(), "sam is current again and the owner's apps are stopped");
    }

    #[test]
    fn guest_is_off_until_the_owner_turns_it_on() {
        let mut users = Users::default();
        users.users.push(userreg::UserRecord { id: "guest-1".into(), name: "Guest".into(), role: "guest".into(), created: 0, login: None, auth: vec![] });
        let roles = Roles::default();
        let g = UserId::new("guest-1").unwrap();
        assert!(!users.login.guest_enabled, "shipped off");
        assert_eq!(Principal::of(&users, &roles, &g, "x"), Err(SignInError::GuestOff));
        users.login.guest_enabled = true;
        let p = Principal::of(&users, &roles, &g, "x").unwrap();
        assert!(p.holds("os.apps.use") && !p.holds("os.apps.install.self") && !p.holds("os.update"));
    }
}
