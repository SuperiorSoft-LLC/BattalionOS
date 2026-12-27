// SPDX-License-Identifier: MPL-2.0
//! UR-8A: managing the people of `etc/users.json` (`docs/user-roles.md` 2.3): list, add, remove, set role, guest on/off and the
//! guest wipe. Who may call these is the caller's check (`os.users.manage`); the rules that keep the OS reachable live here:
//! the built-in `owner` is never removed, demoted or given away, and the people holding `os.users.manage` never drop to none.

use crate::auth::{self, AuthError, Providers, PASSWORD};
use crate::paths::{SystemPaths, UserId, OWNER_ID};
use crate::userreg::{self, Roles, UserRecord, Users, GUEST_ROLE, OWNER_ROLE};

/// The longest display name taken (characters).
pub const MAX_NAME_CHARS: usize = 64;
const MANAGE: &str = "os.users.manage";

/// One row of [`list`]: never a secret, only whether a password is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRow {
    pub id: String,
    pub name: String,
    pub role: String,
    pub has_password: bool,
}

fn load(paths: &SystemPaths) -> Result<(Users, Roles), AuthError> {
    let users = userreg::load_users(&paths.system()).map_err(|e| AuthError::Registry(e.to_string()))?;
    let roles = userreg::load_roles(&paths.system()).map_err(|e| AuthError::Registry(e.to_string()))?;
    Ok((users, roles))
}
fn save(paths: &SystemPaths, users: &Users) -> Result<(), String> {
    userreg::save_users(&paths.system(), users).map_err(|e| e.to_string())
}
/// Writing needs `etc/users.json` (a home never migrated keeps one owner and writes nothing).
fn need_migrated(home: &crate::paths::Paths) -> Result<(), String> {
    if home.users_migrated() { Ok(()) } else { Err(AuthError::NotMigrated.to_string()) }
}
fn manage_holders(users: &Users, roles: &Roles) -> usize {
    users.users.iter().filter(|u| roles.has_right(&u.role, MANAGE)).count()
}
fn check_role(roles: &Roles, role: &str) -> Result<(), String> {
    if role == OWNER_ROLE {
        return Err("the owner role cannot be assigned".into());
    }
    if roles.roles.contains_key(role) { Ok(()) } else { Err(format!("unknown role '{role}'")) }
}

/// Everyone in `etc/users.json`, owner first.
pub fn list(paths: &SystemPaths, providers: &Providers) -> Result<Vec<UserRow>, String> {
    let (users, _) = load(paths).map_err(|e| e.to_string())?;
    let mut rows: Vec<UserRow> = users
        .users
        .iter()
        .map(|u| {
            let has_password = UserId::new(&u.id).is_ok_and(|uid| auth::methods(paths, providers, &users, &uid).iter().any(|m| m == PASSWORD));
            UserRow { id: u.id.clone(), name: u.name.clone(), role: u.role.clone(), has_password }
        })
        .collect();
    rows.sort_by_key(|r| r.id != OWNER_ID);
    Ok(rows)
}

/// Add a person. `id` is a stable slug (never reused while the record exists); `role` is any role but `owner`.
pub fn add(paths: &SystemPaths, id: &str, name: &str, role: &str, now: u64) -> Result<UserRow, String> {
    need_migrated(paths)?;
    let uid = UserId::new(id).map_err(|_| format!("'{id}' is not a valid user id"))?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.chars().any(|c| c.is_control()) {
        return Err(format!("the name needs 1 to {MAX_NAME_CHARS} characters"));
    }
    let (mut users, roles) = load(paths).map_err(|e| e.to_string())?;
    check_role(&roles, role)?;
    if users.users.iter().any(|u| u.id == uid.as_str()) {
        return Err(format!("user '{id}' already exists"));
    }
    // They sign in with this name (BUG-HUNT-2), so it stands for one person.
    if crate::userreg::find_login(&users, name).is_some() {
        return Err("someone already signs in with that name; add a last name or a number".into());
    }
    users.users.push(UserRecord { id: uid.to_string(), name: name.to_string(), role: role.to_string(), created: now, login: None, auth: vec![] });
    save(paths, &users)?;
    Ok(UserRow { id: uid.to_string(), name: name.to_string(), role: role.to_string(), has_password: false })
}

/// Remove a person from the registry. Their data under `users/<id>/` is kept unless `wipe`. Never the owner, never the last
/// holder of `os.users.manage`, never the person signed in (`signed_in`).
pub fn remove(paths: &SystemPaths, providers: &Providers, id: &str, wipe: bool, signed_in: &str) -> Result<(), String> {
    need_migrated(paths)?;
    let uid = UserId::new(id).map_err(|_| format!("'{id}' is not a valid user id"))?;
    if uid.is_owner() {
        return Err("the owner cannot be removed".into());
    }
    if id == signed_in {
        return Err("you cannot remove the person who is signed in".into());
    }
    let (mut users, roles) = load(paths).map_err(|e| e.to_string())?;
    let i = users.users.iter().position(|u| u.id == id).ok_or_else(|| AuthError::UnknownUser(id.to_string()).to_string())?;
    let mut after = users.clone();
    after.users.remove(i);
    if manage_holders(&after, &roles) == 0 {
        return Err("the last person who can manage users cannot be removed".into());
    }
    // Their sign-in secrets go with the record; the data stays unless asked.
    for m in users.users[i].auth.clone() {
        let _ = providers.get(&m.provider).and_then(|p| p.unenroll(paths, &uid));
    }
    users.users.remove(i);
    save(paths, &users)?;
    if wipe {
        wipe_user_data(paths, &uid)?;
    }
    Ok(())
}

/// Give `id` another role. The owner's role is fixed, `owner` is not assignable, and the last holder of `os.users.manage` keeps it.
pub fn set_role(paths: &SystemPaths, id: &str, role: &str) -> Result<(), String> {
    need_migrated(paths)?;
    let uid = UserId::new(id).map_err(|_| format!("'{id}' is not a valid user id"))?;
    if uid.is_owner() {
        return Err("the owner's role cannot be changed".into());
    }
    let (mut users, roles) = load(paths).map_err(|e| e.to_string())?;
    check_role(&roles, role)?;
    let i = users.users.iter().position(|u| u.id == id).ok_or_else(|| AuthError::UnknownUser(id.to_string()).to_string())?;
    let mut after = users.clone();
    after.users[i].role = role.to_string();
    if manage_holders(&after, &roles) == 0 {
        return Err("the last person who can manage users cannot lose that right".into());
    }
    if users.users[i].role != role {
        users.users[i].role = role.to_string();
        save(paths, &users)?;
    }
    Ok(())
}

/// UR-FIX-1: set or reset `id`'s password (argon2id through the password provider, `login.minPasswordChars` applies). The caller
/// has checked `os.users.manage`; here: only the owner sets the owner's password, and a guest has none (they sign in without).
pub fn set_password(paths: &SystemPaths, providers: &Providers, actor: &str, id: &str, password: &str) -> Result<(), String> {
    need_migrated(paths)?;
    let uid = UserId::new(id).map_err(|_| format!("'{id}' is not a valid user id"))?;
    if uid.is_owner() && actor != OWNER_ID {
        return Err("only the owner sets the owner's password".into());
    }
    let (users, _) = load(paths).map_err(|e| e.to_string())?;
    let rec = users.users.iter().find(|u| u.id == id).ok_or_else(|| AuthError::UnknownUser(id.to_string()).to_string())?;
    if rec.role == GUEST_ROLE {
        return Err("a guest signs in without a password".into());
    }
    auth::enroll(paths, providers, &uid, PASSWORD, &auth::Credential::secret(password)).map_err(|e| e.to_string())
}

/// `login.guestEnabled`: the shipped `guest` role can sign in only while this is on.
pub fn set_guest(paths: &SystemPaths, enabled: bool) -> Result<bool, String> {
    need_migrated(paths)?;
    let (mut users, _) = load(paths).map_err(|e| e.to_string())?;
    if users.login.guest_enabled != enabled {
        users.login.guest_enabled = enabled;
        save(paths, &users)?;
    }
    Ok(enabled)
}

/// UR-FIX-1: the id of the guest record, made on first use (`guest-1`, role `guest`, no sign-in method). The first record whose
/// role is `guest` is the one used again, so guest sign-ins do not pile up records; the data under it is wiped at sign-out.
pub fn ensure_guest(paths: &SystemPaths, now: u64) -> Result<String, String> {
    need_migrated(paths)?;
    let (mut users, _) = load(paths).map_err(|e| e.to_string())?;
    if let Some(g) = users.users.iter().find(|u| u.role == GUEST_ROLE) {
        return Ok(g.id.clone());
    }
    let id = "guest-1".to_string();
    if users.users.iter().any(|u| u.id == id) {
        return Err("the id 'guest-1' is taken by a person who is not a guest".into());
    }
    users.users.push(UserRecord { id: id.clone(), name: "Guest".into(), role: GUEST_ROLE.into(), created: now, login: None, auth: vec![] });
    save(paths, &users)?;
    Ok(id)
}

/// Is `id` a person whose role is `guest`?
pub fn is_guest(paths: &SystemPaths, id: &str) -> bool {
    userreg::load_users(&paths.system()).is_ok_and(|u| u.users.iter().any(|r| r.id == id && r.role == GUEST_ROLE))
}

/// Delete one person's own tree `users/<id>/` (their rows only; never another person's, never the owner's).
pub fn wipe_user_data(paths: &SystemPaths, uid: &UserId) -> Result<(), String> {
    if uid.is_owner() {
        return Err("the owner's data is never wiped".into());
    }
    let dir = paths.users_dir().join(uid.as_str());
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("could not wipe {}: {e}", dir.display())),
    }
}

/// A guest signs out: their data is wiped. Anyone else (and a record whose role is not `guest`) is left alone.
pub fn wipe_if_guest(paths: &SystemPaths, id: &str) -> Result<bool, String> {
    if id == OWNER_ID || !is_guest(paths, id) {
        return Ok(false);
    }
    let uid = UserId::new(id).map_err(|_| format!("'{id}' is not a valid user id"))?;
    wipe_user_data(paths, &uid)?;
    Ok(true)
}

/// The folder-name prefix of a migration backup (`backup/user-migration-<ms>/`, UR-2).
pub const BACKUP_PREFIX: &str = "user-migration-";

/// One migration backup: its folder name, when it was made (ms, read from the name), and its size in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRow {
    pub name: String,
    pub timestamp: u64,
    pub size: u64,
}

fn dir_size(dir: &std::path::Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0, // a link is not followed
        })
        .sum()
}

/// A backup name this module will act on: `user-migration-<digits>` and nothing else (no separator, no `..`).
fn valid_backup_name(name: &str) -> bool {
    name.strip_prefix(BACKUP_PREFIX).is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
}

/// UR-8B: the migration's backups under `backup/`, newest first. Only `user-migration-<ts>` folders count.
pub fn backups_list(paths: &SystemPaths) -> Result<Vec<BackupRow>, String> {
    let dir = paths.backup_dir();
    let rd = match std::fs::read_dir(&dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(format!("could not read {}: {e}", dir.display())),
    };
    let mut rows: Vec<BackupRow> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let real_dir = e.file_type().is_ok_and(|t| t.is_dir());
            (real_dir && valid_backup_name(&name)).then(|| BackupRow {
                timestamp: name[BACKUP_PREFIX.len()..].parse().unwrap_or(0),
                size: dir_size(&e.path()),
                name,
            })
        })
        .collect();
    rows.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(a.name.cmp(&b.name)));
    Ok(rows)
}

/// UR-8B: delete one migration backup by folder name. Refuses anything that is not `user-migration-<digits>` directly under
/// `backup/` (so no path, no `..`), a link, or a missing folder. Never deletes anything else.
pub fn backup_delete(paths: &SystemPaths, name: &str) -> Result<(), String> {
    if !valid_backup_name(name) {
        return Err(format!("'{name}' is not a migration backup"));
    }
    let dir = paths.backup_dir().join(name);
    let meta = std::fs::symlink_metadata(&dir).map_err(|_| format!("no backup named '{name}'"))?;
    if !meta.file_type().is_dir() {
        return Err(format!("'{name}' is not a backup folder"));
    }
    std::fs::remove_dir_all(&dir).map_err(|e| format!("could not delete {}: {e}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    fn home(tag: &str) -> (TestDir, SystemPaths) {
        let d = TestDir::new(&format!("bos-usermgmt-{tag}"));
        let p = SystemPaths::new(d.join("home"));
        userreg::save_users(&p, &Users::default()).unwrap();
        (d, p)
    }
    fn row(p: &SystemPaths, uid: &str, file: &str) -> std::path::PathBuf {
        let f = p.users_dir().join(uid).join("data").join(file);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, b"x").unwrap();
        f
    }
    #[test]
    fn add_set_role_remove_round_trip() {
        let (_d, p) = home("rt");
        let ps = Providers::shipped();
        assert_eq!(add(&p, "sam", " Sam ", "user", 7).unwrap().name, "Sam");
        assert!(add(&p, "sam", "Sam", "user", 7).is_err(), "duplicate id");
        assert!(add(&p, "Bad Id", "x", "user", 7).is_err());
        assert!(add(&p, "kim", "Kim", "nope", 7).is_err(), "unknown role");
        assert!(add(&p, "kim", "Kim", "owner", 7).is_err(), "owner not assignable");
        set_role(&p, "sam", "admin").unwrap();
        let rows = list(&p, &ps).unwrap();
        assert_eq!(rows[0].id, "owner");
        assert_eq!(rows.iter().find(|r| r.id == "sam").unwrap().role, "admin");
        assert_eq!(userreg::load_users(&p).unwrap().users.len(), 2);
        let f = row(&p, "sam", "a.txt");
        remove(&p, &ps, "sam", false, "owner").unwrap();
        assert_eq!(userreg::load_users(&p).unwrap().users.len(), 1);
        assert!(f.exists(), "data kept without the wipe flag");
        add(&p, "sam", "Sam", "user", 8).unwrap();
        remove(&p, &ps, "sam", true, "owner").unwrap();
        assert!(!f.exists(), "wipe flag removes users/sam");
    }
    #[test]
    fn owner_cannot_be_removed_or_demoted() {
        let (_d, p) = home("owner");
        let ps = Providers::shipped();
        assert!(remove(&p, &ps, "owner", true, "sam").is_err());
        assert!(set_role(&p, "owner", "user").is_err());
        assert!(add(&p, "sam", "Sam", "user", 1).and_then(|_| set_role(&p, "sam", "owner")).is_err());
        assert_eq!(userreg::load_users(&p).unwrap().users[0].role, "owner");
        assert!(remove(&p, &ps, "sam", false, "sam").is_err(), "not yourself");
    }
    #[test]
    fn last_manager_guard() {
        let (_d, p) = home("last");
        // A registry whose only manager is `kim` (no owner row): removing or demoting kim is refused.
        let mut u = Users::default();
        u.users.clear();
        u.users.push(UserRecord { id: "kim".into(), name: "Kim".into(), role: "admin".into(), created: 1, login: None, auth: vec![] });
        u.users.push(UserRecord { id: "sam".into(), name: "Sam".into(), role: "user".into(), created: 1, login: None, auth: vec![] });
        userreg::save_users(&p, &u).unwrap();
        let ps = Providers::shipped();
        assert!(remove(&p, &ps, "kim", false, "sam").is_err());
        assert!(set_role(&p, "kim", "user").is_err());
        set_role(&p, "sam", "admin").unwrap();
        remove(&p, &ps, "kim", false, "sam").unwrap();
    }
    #[test]
    fn admin_sets_another_persons_password_and_they_sign_in() {
        use crate::auth::{sign_in, Credential, PASSWORD};
        use crate::Transport;
        let (_d, p) = home("pwset");
        let ps = Providers::shipped();
        add(&p, "alice", "Alice", "user", 1).unwrap();
        add(&p, "kim", "Kim", "admin", 1).unwrap();
        let alice = UserId::new("alice").unwrap();
        assert!(sign_in(&p, &ps, &alice, PASSWORD, &Credential::secret("hunter2hunter2"), Transport::Local).is_err(), "no password yet");
        set_password(&p, &ps, "kim", "alice", "hunter2hunter2").unwrap();
        assert!(list(&p, &ps).unwrap().iter().find(|r| r.id == "alice").unwrap().has_password);
        let who = sign_in(&p, &ps, &alice, PASSWORD, &Credential::secret("hunter2hunter2"), Transport::Local).unwrap();
        assert_eq!(who.uid.as_str(), "alice");
        // A reset replaces the old one.
        set_password(&p, &ps, "kim", "alice", "another-pass-9").unwrap();
        assert!(sign_in(&p, &ps, &alice, PASSWORD, &Credential::secret("hunter2hunter2"), Transport::Local).is_err());
        assert!(sign_in(&p, &ps, &alice, PASSWORD, &Credential::secret("another-pass-9"), Transport::Local).is_ok());
        assert!(set_password(&p, &ps, "kim", "alice", "short").is_err(), "min length rule");
        assert!(set_password(&p, &ps, "kim", "nobody", "long-enough-pw").is_err(), "unknown person");
    }
    #[test]
    fn only_the_owner_sets_the_owners_password() {
        let (_d, p) = home("pwowner");
        let ps = Providers::shipped();
        add(&p, "kim", "Kim", "admin", 1).unwrap();
        assert!(set_password(&p, &ps, "kim", "owner", "long-enough-pw").unwrap_err().contains("only the owner"));
        set_password(&p, &ps, "owner", "owner", "long-enough-pw").unwrap();
    }
    #[test]
    fn a_guest_takes_no_password() {
        let (_d, p) = home("pwguest");
        add(&p, "visitor", "Visitor", "guest", 1).unwrap();
        assert!(set_password(&p, &Providers::shipped(), "owner", "visitor", "long-enough-pw").is_err());
    }
    #[test]
    fn guest_sign_in_is_local_only_and_only_with_guest_on() {
        use crate::auth::sign_in_guest;
        use crate::principal::SignInError;
        use crate::Transport;
        let (_d, p) = home("gsign");
        let id = ensure_guest(&p, 5).unwrap();
        assert_eq!(ensure_guest(&p, 6).unwrap(), id, "one guest record is reused");
        let g = UserId::new(&id).unwrap();
        add(&p, "sam", "Sam", "user", 1).unwrap();
        assert_eq!(sign_in_guest(&p, &g, Transport::Local), Err(AuthError::SignIn(SignInError::GuestOff)), "guest off");
        set_guest(&p, true).unwrap();
        assert_eq!(sign_in_guest(&p, &g, Transport::Remote), Err(AuthError::SignIn(SignInError::NotLocal)), "remote refused");
        assert_eq!(sign_in_guest(&p, &g, Transport::Local).unwrap().uid.as_str(), id);
        assert!(sign_in_guest(&p, &UserId::new("sam").unwrap(), Transport::Local).is_err(), "a non-guest needs a real method");
        set_guest(&p, false).unwrap();
        assert!(sign_in_guest(&p, &g, Transport::Local).is_err(), "off again");
    }
    #[test]
    fn guest_sign_out_wipes_the_guests_rows_only() {
        let (_d, p) = home("gwipe");
        set_guest(&p, true).unwrap();
        let id = ensure_guest(&p, 5).unwrap();
        add(&p, "sam", "Sam", "user", 1).unwrap();
        let (g, s) = (row(&p, &id, "g.txt"), row(&p, "sam", "s.txt"));
        assert!(wipe_if_guest(&p, &id).unwrap());
        assert!(!g.exists() && s.exists());
    }
    #[test]
    fn created_seconds_are_read_as_milliseconds() {
        let (_d, p) = home("created");
        let mut u = userreg::load_users(&p).unwrap();
        for (id, c) in [("secs", 1_700_000_000u64), ("ms", 1_700_000_000_123), ("zero", 0)] {
            u.users.push(UserRecord { id: id.into(), name: id.into(), role: "user".into(), created: c, login: None, auth: vec![] });
        }
        userreg::save_users(&p, &u).unwrap();
        let r = userreg::load_users(&p).unwrap();
        let c = |id: &str| r.users.iter().find(|u| u.id == id).unwrap().created;
        assert_eq!(c("secs"), 1_700_000_000_000);
        assert_eq!(c("ms"), 1_700_000_000_123);
        assert_eq!(c("zero"), 0);
    }
    #[test]
    fn guest_flag_and_wipe_touch_only_the_guest() {
        let (_d, p) = home("guest");
        assert!(!userreg::load_users(&p).unwrap().login.guest_enabled);
        assert!(set_guest(&p, true).unwrap());
        assert!(userreg::load_users(&p).unwrap().login.guest_enabled);
        add(&p, "visitor", "Visitor", "guest", 1).unwrap();
        add(&p, "sam", "Sam", "user", 1).unwrap();
        let (g, s, o) = (row(&p, "visitor", "g.txt"), row(&p, "sam", "s.txt"), row(&p, "owner", "o.txt"));
        assert!(!wipe_if_guest(&p, "sam").unwrap());
        assert!(!wipe_if_guest(&p, "owner").unwrap());
        assert!(wipe_if_guest(&p, "visitor").unwrap());
        assert!(!g.exists() && s.exists() && o.exists());
        assert!(wipe_user_data(&p, &UserId::owner()).is_err());
        assert!(userreg::load_users(&p).unwrap().users.iter().any(|u| u.id == "visitor"), "the record stays");
    }
    #[test]
    fn backups_list_and_delete_only_migration_backups() {
        let (_d, p) = home("bk");
        assert!(backups_list(&p).unwrap().is_empty(), "no backup dir yet");
        let b = p.backup_dir();
        for (n, body) in [("user-migration-100", "abc"), ("user-migration-200", "hello!")] {
            std::fs::create_dir_all(b.join(n).join("files")).unwrap();
            std::fs::write(b.join(n).join("files").join("a.txt"), body).unwrap();
        }
        std::fs::create_dir_all(b.join("other-backup")).unwrap();
        std::fs::write(b.join("user-migration-300"), b"a file, not a dir").unwrap();
        let rows = backups_list(&p).unwrap();
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["user-migration-200", "user-migration-100"]);
        assert_eq!((rows[0].timestamp, rows[0].size), (200, 6));
        for bad in ["other-backup", "../etc", "user-migration-100/files", "user-migration-100/..", "..", "", "user-migration-", "user-migration-1x", "user-migration-300", "user-migration-999"] {
            assert!(backup_delete(&p, bad).is_err(), "{bad:?} refused");
        }
        assert!(b.join("other-backup").exists() && b.join("user-migration-100/files/a.txt").exists());
        backup_delete(&p, "user-migration-100").unwrap();
        assert!(!b.join("user-migration-100").exists());
        assert!(b.join("user-migration-200").exists() && b.join("other-backup").exists() && p.users_json().exists());
    }
    #[test]
    fn not_migrated_writes_nothing() {
        let d = TestDir::new("bos-usermgmt-legacy");
        let p = SystemPaths::new(d.join("home"));
        assert!(add(&p, "sam", "Sam", "user", 1).is_err());
        assert!(set_guest(&p, true).is_err());
        assert!(!p.users_json().exists());
    }
}
