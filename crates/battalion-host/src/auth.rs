// SPDX-License-Identifier: MPL-2.0
//! UR-7: sign-in (`docs/user-roles.md` 4): the pluggable [`AuthProvider`]s, turning login on and off, the BattalionOS session
//! lock and the `reset-login` recovery.
//!
//! - **Login is off by default.** [`set_login`] refuses to turn it on until the owner has a sign-in method (no lock-out), and
//!   refuses on a home that was never migrated (UR-2: `etc/users.json` is the migration's commit point, so writing it there
//!   would move the owner's data root).
//! - **Providers.** `auto` (login off only, local transport only: [`crate::principal::sign_in_auto`]) and `password`
//!   (argon2id, a PHC string in `keys/auth/<uid>/password`, never in `users.json`). A provider names a method in the user's
//!   `auth` list; a later one (a PIN, Windows Hello, a SuperiorSoft account token) is another [`AuthProvider`] and another
//!   [`Credential`] kind, with no change here.
//! - **Secrets are never logged, shown or returned.** A [`Credential`] prints as `<redacted>`; no error carries one.
//! - **Lock.** [`SessionLock`]: with login on, a lock covers the session until the signed-in person's credential (or another
//!   person's sign-in) unlocks it. With login off a lock is refused: nothing could unlock it but `auto`.
//! - **Recovery.** [`reset_login`] (`bos-app users reset-login <uid>`, run by the OS account that owns the home): login off,
//!   `defaultUser` = that person. It never reads, shows or changes a secret.

use crate::paths::{SystemPaths, UserId};
use crate::principal::{self, Principal, SignInError, Transport, AUTO};
use crate::store;
use crate::userreg::{self, AuthMethod, Roles, Users};
use zeroize::Zeroizing;

/// The password provider's id (the `provider` of its `auth` entry).
pub const PASSWORD: &str = "password";
/// UR-FIX-1: the passwordless guest sign-in ([`sign_in_guest`]); not a provider, nothing is enrolled.
pub const GUEST: &str = "guest";

/// What a person presents. Never printed (Debug is redacted) and wiped on drop.
#[non_exhaustive]
pub enum Credential {
    /// Nothing: the `auto` method.
    None,
    /// A typed secret (a password; later a PIN).
    Secret(Zeroizing<String>),
}
impl Credential {
    pub fn secret(s: impl Into<String>) -> Credential {
        Credential::Secret(Zeroizing::new(s.into()))
    }
}
impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credential::None => f.write_str("Credential::None"),
            Credential::Secret(_) => f.write_str("Credential::Secret(<redacted>)"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// Turning login on with no sign-in method set for the owner (the lock-out guard).
    NoMethod,
    /// The home was never migrated (UR-2): login and sign-in methods need `etc/users.json`.
    NotMigrated,
    UnknownProvider(String),
    UnknownUser(String),
    /// The person has no method of this provider.
    NotEnrolled { uid: String, provider: String },
    /// The credential did not verify. Says nothing about why.
    Wrong,
    /// The provider takes another kind of credential.
    WrongKind(String),
    /// The provider sets nothing up (`auto`).
    NotEnrollable(String),
    /// A password shorter than `login.minPasswordChars`.
    TooShort(usize),
    /// Locking while login is off: nothing but `auto` could unlock it.
    LoginOff,
    /// Removing the owner's last method while login is on.
    LastMethod,
    /// `auto` refused (remote transport, login on) or the person may not sign in (guest off, unknown user).
    SignIn(SignInError),
    /// `etc/users.json` or `etc/roles.json` cannot be read; never replaced by a default.
    Registry(String),
    /// A sign-in file could not be read or written. The path only, never its content.
    Store(String),
}
impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::NoMethod => f.write_str("set a sign-in method for the owner before turning login on"),
            AuthError::NotMigrated => f.write_str("this home keeps the owner's data in the legacy layout; migrate it (bos-app users migrate) before using login"),
            AuthError::UnknownProvider(p) => write!(f, "unknown sign-in method '{p}'"),
            AuthError::UnknownUser(u) => write!(f, "user '{u}' is not in etc/users.json"),
            AuthError::NotEnrolled { uid, provider } => write!(f, "user '{uid}' has no '{provider}' sign-in method"),
            AuthError::Wrong => f.write_str("the sign-in did not match"),
            AuthError::WrongKind(p) => write!(f, "'{p}' takes another kind of credential"),
            AuthError::NotEnrollable(p) => write!(f, "'{p}' needs nothing set up"),
            AuthError::TooShort(n) => write!(f, "the password needs at least {n} characters"),
            AuthError::LoginOff => f.write_str("login is off: there is nothing to unlock with; turn login on first"),
            AuthError::LastMethod => f.write_str("this is the owner's last sign-in method; turn login off first"),
            AuthError::SignIn(e) => e.fmt(f),
            AuthError::Registry(e) => write!(f, "the user registry cannot be read: {e}"),
            AuthError::Store(e) => write!(f, "a sign-in file could not be used: {e}"),
        }
    }
}
impl std::error::Error for AuthError {}

/// What a provider sees of the sign-in: the home, the registry as read for this call, and the transport.
pub struct Ctx<'a> {
    pub paths: &'a SystemPaths,
    pub users: &'a Users,
    pub transport: Transport,
}

/// A sign-in method. The check stays in the host (row 10 of the module plan) even if a provider later ships as a module.
pub trait AuthProvider: Send + Sync {
    /// The id written in a user's `auth` list (`auto`, `password`, ...).
    fn id(&self) -> &'static str;
    /// Whether it counts as a sign-in method for turning login on. `auto` does not.
    fn is_method(&self) -> bool {
        true
    }
    /// Whether `uid` has this method set up (no secret is read out).
    fn enrolled(&self, paths: &SystemPaths, uid: &UserId) -> bool;
    /// Check `credential` for `uid`. `Err(Wrong)` says nothing more.
    fn verify(&self, ctx: &Ctx, uid: &UserId, credential: &Credential) -> Result<(), AuthError>;
    /// Set the method up (or replace it); returns the `auth` entry to keep in `users.json` (a reference, never a secret).
    fn enroll(&self, ctx: &Ctx, uid: &UserId, credential: &Credential) -> Result<AuthMethod, AuthError>;
    /// Remove what [`AuthProvider::enroll`] laid down. Nothing there is not an error.
    fn unenroll(&self, paths: &SystemPaths, uid: &UserId) -> Result<(), AuthError>;
}

/// `auto`: login off, local transport, the default user. Sets nothing up.
pub struct AutoProvider;
impl AuthProvider for AutoProvider {
    fn id(&self) -> &'static str {
        AUTO
    }
    fn is_method(&self) -> bool {
        false
    }
    fn enrolled(&self, _: &SystemPaths, _: &UserId) -> bool {
        true
    }
    fn verify(&self, ctx: &Ctx, uid: &UserId, _: &Credential) -> Result<(), AuthError> {
        if ctx.transport != Transport::Local {
            return Err(AuthError::SignIn(SignInError::NotLocal));
        }
        if ctx.users.login.enabled {
            return Err(AuthError::SignIn(SignInError::LoginOn));
        }
        if uid.as_str() != ctx.users.login.default_user {
            return Err(AuthError::Wrong);
        }
        Ok(())
    }
    fn enroll(&self, _: &Ctx, _: &UserId, _: &Credential) -> Result<AuthMethod, AuthError> {
        Err(AuthError::NotEnrollable(AUTO.into()))
    }
    fn unenroll(&self, _: &SystemPaths, _: &UserId) -> Result<(), AuthError> {
        Ok(())
    }
}

/// `password`: an argon2id PHC string (the parameters travel in the string, so a later cost change still verifies old ones).
pub struct PasswordProvider;
impl PasswordProvider {
    fn secret<'c>(credential: &'c Credential) -> Result<&'c str, AuthError> {
        match credential {
            Credential::Secret(s) => Ok(s.as_str()),
            _ => Err(AuthError::WrongKind(PASSWORD.into())),
        }
    }
}
impl AuthProvider for PasswordProvider {
    fn id(&self) -> &'static str {
        PASSWORD
    }
    fn enrolled(&self, paths: &SystemPaths, uid: &UserId) -> bool {
        paths.system().auth_password_file(uid).is_file()
    }
    fn verify(&self, ctx: &Ctx, uid: &UserId, credential: &Credential) -> Result<(), AuthError> {
        use argon2::password_hash::{PasswordHash, PasswordVerifier};
        let pw = Self::secret(credential)?;
        let file = ctx.paths.system().auth_password_file(uid);
        let phc = match std::fs::read_to_string(&file) {
            Ok(s) => Zeroizing::new(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(AuthError::NotEnrolled { uid: uid.to_string(), provider: PASSWORD.into() }),
            Err(e) => return Err(AuthError::Store(format!("{}: {e}", file.display()))),
        };
        let parsed = PasswordHash::new(phc.trim()).map_err(|_| AuthError::Store(format!("{}: not a password hash", file.display())))?;
        argon2::Argon2::default().verify_password(pw.as_bytes(), &parsed).map_err(|_| AuthError::Wrong)
    }
    fn enroll(&self, ctx: &Ctx, uid: &UserId, credential: &Credential) -> Result<AuthMethod, AuthError> {
        use argon2::password_hash::{PasswordHasher, SaltString};
        let pw = Self::secret(credential)?;
        let min = ctx.users.login.min_password_chars;
        if pw.chars().count() < min {
            return Err(AuthError::TooShort(min));
        }
        let mut salt = [0u8; 16];
        getrandom::getrandom(&mut salt).map_err(|e| AuthError::Store(format!("no randomness for the salt: {e}")))?;
        let salt = SaltString::encode_b64(&salt).map_err(|e| AuthError::Store(format!("salt: {e}")))?;
        let phc = argon2::Argon2::default().hash_password(pw.as_bytes(), &salt).map_err(|e| AuthError::Store(format!("hash: {e}")))?;
        let phc = Zeroizing::new(format!("{phc}\n"));
        let file = ctx.paths.system().auth_password_file(uid);
        store::write_atomic(&file, phc.as_bytes()).map_err(|e| AuthError::Store(format!("{}: {e}", file.display())))?;
        Ok(AuthMethod { provider: PASSWORD.into(), reference: format!("keys/auth/{}/password", uid.as_str()) })
    }
    fn unenroll(&self, paths: &SystemPaths, uid: &UserId) -> Result<(), AuthError> {
        let file = paths.system().auth_password_file(uid);
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(AuthError::Store(format!("{}: {e}", file.display()))),
        }
    }
}

/// The providers this host knows, looked up by id.
pub struct Providers {
    list: Vec<Box<dyn AuthProvider>>,
}
impl Providers {
    /// The shipped ones: `auto` and `password`.
    pub fn shipped() -> Providers {
        Providers { list: vec![Box::new(AutoProvider), Box::new(PasswordProvider)] }
    }
    /// Add (or replace by id) a provider: the seam a later provider plugs into.
    pub fn with(mut self, p: Box<dyn AuthProvider>) -> Providers {
        self.list.retain(|q| q.id() != p.id());
        self.list.push(p);
        self
    }
    pub fn get(&self, id: &str) -> Result<&dyn AuthProvider, AuthError> {
        self.list.iter().find(|p| p.id() == id).map(|p| p.as_ref()).ok_or_else(|| AuthError::UnknownProvider(id.to_string()))
    }
    pub fn ids(&self) -> Vec<&'static str> {
        self.list.iter().map(|p| p.id()).collect()
    }
}

fn load(paths: &SystemPaths) -> Result<(Users, Roles), AuthError> {
    let sys = paths.system();
    let users = userreg::load_users(&sys).map_err(|e| AuthError::Registry(e.to_string()))?;
    let roles = userreg::load_roles(&sys).map_err(|e| AuthError::Registry(e.to_string()))?;
    Ok((users, roles))
}
fn save(paths: &SystemPaths, users: &Users) -> Result<(), AuthError> {
    userreg::save_users(&paths.system(), users).map_err(|e| AuthError::Store(e.to_string()))
}
fn record_index(users: &Users, uid: &UserId) -> Result<usize, AuthError> {
    users.users.iter().position(|u| u.id == uid.as_str()).ok_or_else(|| AuthError::UnknownUser(uid.to_string()))
}

/// The sign-in methods `uid` can use: the providers in their `auth` list that count as methods and are set up.
pub fn methods(paths: &SystemPaths, providers: &Providers, users: &Users, uid: &UserId) -> Vec<String> {
    let Some(rec) = users.users.iter().find(|u| u.id == uid.as_str()) else { return Vec::new() };
    rec.auth
        .iter()
        .filter(|m| providers.get(&m.provider).is_ok_and(|p| p.is_method() && p.enrolled(paths, uid)))
        .map(|m| m.provider.clone())
        .collect()
}

/// Set up (or replace) `uid`'s method of `provider` and record it in `users.json`. Who may call it is the caller's check
/// (a person for themself; `os.login` / `os.users.manage` for another).
pub fn enroll(paths: &SystemPaths, providers: &Providers, uid: &UserId, provider: &str, credential: &Credential) -> Result<(), AuthError> {
    if !paths.users_migrated() {
        return Err(AuthError::NotMigrated);
    }
    let (mut users, _) = load(paths)?;
    let i = record_index(&users, uid)?;
    let p = providers.get(provider)?;
    let entry = p.enroll(&Ctx { paths, users: &users, transport: Transport::Local }, uid, credential)?;
    let auth = &mut users.users[i].auth;
    auth.retain(|m| m.provider != entry.provider);
    auth.push(entry);
    save(paths, &users)
}

/// Remove `uid`'s method of `provider`. Refused for the owner's last method while login is on.
pub fn unenroll(paths: &SystemPaths, providers: &Providers, uid: &UserId, provider: &str) -> Result<(), AuthError> {
    let (mut users, _) = load(paths)?;
    let i = record_index(&users, uid)?;
    let p = providers.get(provider)?;
    if users.login.enabled && uid.is_owner() && methods(paths, providers, &users, uid).iter().all(|m| m == provider) {
        return Err(AuthError::LastMethod);
    }
    p.unenroll(paths, uid)?;
    let before = users.users[i].auth.len();
    users.users[i].auth.retain(|m| m.provider != provider);
    if users.users[i].auth.len() != before {
        save(paths, &users)?;
    }
    Ok(())
}

/// Turn login on or off (`os.login`). On is refused until the owner has a sign-in method; off always works. Returns the
/// registry as written.
pub fn set_login(paths: &SystemPaths, providers: &Providers, enabled: bool) -> Result<Users, AuthError> {
    if !paths.users_migrated() {
        // A legacy home has no users.json: login is off and stays off, and nothing is written (it would move the data root).
        return if enabled { Err(AuthError::NotMigrated) } else { load(paths).map(|(u, _)| u) };
    }
    let (mut users, _) = load(paths)?;
    if enabled && methods(paths, providers, &users, &UserId::owner()).is_empty() {
        return Err(AuthError::NoMethod);
    }
    if users.login.enabled != enabled {
        users.login.enabled = enabled;
        save(paths, &users)?;
    }
    Ok(users)
}

/// Sign `uid` in with `provider`. `auto` is the login-off sign-in of the default user (local only); any other provider must be
/// in the person's `auth` list and verify the credential. Works with login on or off (a switch of user with login off).
pub fn sign_in(paths: &SystemPaths, providers: &Providers, uid: &UserId, provider: &str, credential: &Credential, transport: Transport) -> Result<Principal, AuthError> {
    let p = providers.get(provider)?;
    if provider == AUTO {
        let who = principal::sign_in_auto(paths, transport).map_err(AuthError::SignIn)?;
        return if &who.uid == uid { Ok(who) } else { Err(AuthError::Wrong) };
    }
    let (users, roles) = load(paths)?;
    let rec = &users.users[record_index(&users, uid)?];
    if !rec.auth.iter().any(|m| m.provider == provider) {
        return Err(AuthError::NotEnrolled { uid: uid.to_string(), provider: provider.to_string() });
    }
    p.verify(&Ctx { paths, users: &users, transport }, uid, credential)?;
    Principal::of(&users, &roles, uid, provider).map_err(AuthError::SignIn)
}

/// WEB-3: a password hash nobody can match, made once with the same argon2 cost as a real one. [`sign_in_uniform`] verifies
/// against it when there is no real hash to check (an unknown user, a person with no password), so every refusal costs the same.
fn dummy_hash() -> &'static str {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DUMMY.get_or_init(|| {
        use argon2::password_hash::{PasswordHasher, SaltString};
        let mut bytes = [0u8; 32];
        let _ = getrandom::getrandom(&mut bytes);
        let salt = SaltString::encode_b64(&bytes[..16]).ok();
        salt.and_then(|s| argon2::Argon2::default().hash_password(&bytes[16..], &s).ok().map(|h| h.to_string())).unwrap_or_default()
    })
}

/// WEB-3: make the dummy hash now (a server's start), so the first refusal costs no more than the next.
pub fn warm_uniform() {
    let _ = dummy_hash();
}

fn burn_dummy(credential: &Credential) {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    let pw = match credential {
        Credential::Secret(s) => s.as_bytes(),
        _ => b"".as_slice(),
    };
    if let Ok(h) = PasswordHash::new(dummy_hash()) {
        let _ = argon2::Argon2::default().verify_password(pw, &h);
    }
}

/// WEB-3: sign-in for a client that may learn nothing about who exists (a browser over the network). `user` is the name as typed: the
/// person's chosen sign-in name, or their id when they have none (SETUP-1, [`userreg::find_login`]).
/// An id that is not valid, an unknown user, a person without a `provider` method, a wrong credential and a person who may not
/// sign in (a guest while guests are off) all answer the same [`AuthError::Wrong`], and each costs one password verification
/// (against [`dummy_hash`] when there is nothing real to check). `auto` keeps its own rules (local only, login off). A registry
/// that cannot be read is the OS's fault and says so.
pub fn sign_in_uniform(paths: &SystemPaths, providers: &Providers, user: &str, provider: &str, credential: &Credential, transport: Transport) -> Result<Principal, AuthError> {
    let p = providers.get(provider)?;
    if provider == AUTO {
        let uid = UserId::new(user).map_err(|_| AuthError::Wrong)?;
        return sign_in(paths, providers, &uid, AUTO, credential, transport);
    }
    let (users, roles) = load(paths)?;
    // SETUP-1: the typed name is the person's chosen sign-in name, or their id when they have none.
    let enrolled = userreg::find_login(&users, user)
        .filter(|r| r.auth.iter().any(|m| m.provider == provider))
        .and_then(|r| UserId::new(&r.id).ok())
        .filter(|uid| p.enrolled(paths, uid));
    let Some(uid) = enrolled else {
        burn_dummy(credential);
        return Err(AuthError::Wrong);
    };
    match p.verify(&Ctx { paths, users: &users, transport }, &uid, credential) {
        Ok(()) => Principal::of(&users, &roles, &uid, provider).map_err(|_| AuthError::Wrong),
        Err(AuthError::Store(e)) => {
            // A damaged hash file: the log says which, the client hears only "did not match".
            crate::oslog::line(format!("sign-in: {e}"));
            Err(AuthError::Wrong)
        }
        // Another kind of credential, a wrong one: the same answer as an unknown user.
        Err(_) => Err(AuthError::Wrong),
    }
}

/// UR-FIX-1: sign a guest in with no password. Only on a local transport and only while `login.guestEnabled` is on (doc 8.3, the
/// same rule as `auto`); the record's role must be `guest`. Anyone else must use a real method.
pub fn sign_in_guest(paths: &SystemPaths, uid: &UserId, transport: Transport) -> Result<Principal, AuthError> {
    if transport != Transport::Local {
        return Err(AuthError::SignIn(SignInError::NotLocal));
    }
    let (users, roles) = load(paths)?;
    if !users.login.guest_enabled {
        return Err(AuthError::SignIn(SignInError::GuestOff));
    }
    let rec = &users.users[record_index(&users, uid)?];
    if rec.role != userreg::GUEST_ROLE {
        return Err(AuthError::Wrong);
    }
    Principal::of(&users, &roles, uid, GUEST).map_err(AuthError::SignIn)
}

/// What [`reset_login`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reset {
    /// Login turned off; `uid` is signed in by `auto` at the next start.
    Done { uid: String, was_on: bool },
    /// A legacy home (no `etc/users.json`): login was never on; nothing written.
    NothingToDo,
}

/// Recovery (`bos-app users reset-login <uid>`): login off, `defaultUser` = `uid`. Secrets are left as they are: never read,
/// shown or changed (the person sets a new password once signed in).
pub fn reset_login(paths: &SystemPaths, uid: &UserId) -> Result<Reset, AuthError> {
    if !paths.users_migrated() {
        return Ok(Reset::NothingToDo);
    }
    let (mut users, _) = load(paths)?;
    record_index(&users, uid)?;
    let was_on = users.login.enabled;
    users.login.enabled = false;
    users.login.default_user = uid.to_string();
    save(paths, &users)?;
    Ok(Reset::Done { uid: uid.to_string(), was_on })
}

/// The BattalionOS session lock. Locked = the shell is covered and refuses commands; apps keep running.
#[derive(Debug, Default)]
pub struct SessionLock {
    locked: bool,
}
impl SessionLock {
    pub fn new() -> SessionLock {
        SessionLock::default()
    }
    /// A start with login on begins locked: the login page signs the person in.
    pub fn at_start(users: &Users) -> SessionLock {
        SessionLock { locked: users.login.enabled }
    }
    pub fn locked(&self) -> bool {
        self.locked
    }
    /// Whether the OS locking (Win+L) locks the BattalionOS session: login on and `login.lockOnOsLock`.
    pub fn follows_os_lock(users: &Users) -> bool {
        users.login.enabled && users.login.lock_on_os_lock
    }
    /// Lock now. Refused with login off (nothing but `auto` could unlock it).
    pub fn lock(&mut self, users: &Users) -> Result<(), AuthError> {
        if !users.login.enabled {
            return Err(AuthError::LoginOff);
        }
        self.locked = true;
        Ok(())
    }
    /// Unlock with a sign-in: `uid` (the locked person, or another one switching in) and their credential. The lock stays on
    /// when the sign-in fails. The caller switches the session when the principal is another person.
    pub fn unlock(&mut self, paths: &SystemPaths, providers: &Providers, uid: &UserId, provider: &str, credential: &Credential) -> Result<Principal, AuthError> {
        let who = sign_in(paths, providers, uid, provider, credential, Transport::Local)?;
        self.locked = false;
        Ok(who)
    }
}

/// The principal and lock state of a start. Login off: `auto` (as UR-4). Login on: the default user, locked until the login page
/// signs someone in. An unreadable registry signs the owner in unlocked and says why (the OS stays usable; the file is kept).
pub fn start(paths: &SystemPaths) -> (Principal, SessionLock, Option<String>) {
    let users = match userreg::load_users(&paths.system()) {
        Ok(u) => u,
        Err(e) => return (Principal::owner(), SessionLock::new(), Some(format!("the user registry cannot be read: {e}; the owner is signed in"))),
    };
    if !users.login.enabled {
        return match principal::sign_in_auto(paths, Transport::Local) {
            Ok(p) => (p, SessionLock::new(), None),
            Err(e) => (Principal::owner(), SessionLock::new(), Some(format!("{e}; the owner is signed in"))),
        };
    }
    let roles = userreg::load_roles(&paths.system()).unwrap_or_default();
    let who = UserId::new(&users.login.default_user)
        .ok()
        .and_then(|u| Principal::of(&users, &roles, &u, "locked").ok())
        .unwrap_or_else(Principal::owner);
    (who, SessionLock::at_start(&users), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use crate::userreg::{save_users, UserRecord};

    fn home(tag: &str) -> (TestDir, SystemPaths) {
        let d = TestDir::new(&format!("bos-auth-{tag}"));
        let p = SystemPaths::new(d.join("home"));
        (d, p)
    }
    /// A migrated home (users.json exists) with the owner and `sam`.
    fn migrated(p: &SystemPaths) {
        let mut u = Users::default();
        u.users.push(UserRecord { id: "sam".into(), name: "Sam".into(), role: "user".into(), created: 1, login: None, auth: vec![] });
        save_users(p, &u).unwrap();
    }
    fn owner() -> UserId {
        UserId::owner()
    }
    fn sam() -> UserId {
        UserId::new("sam").unwrap()
    }
    fn pw(s: &str) -> Credential {
        Credential::secret(s)
    }
    fn users(p: &SystemPaths) -> Users {
        userreg::load_users(p).unwrap()
    }

    #[test]
    fn login_is_off_by_default_and_enabling_is_refused_without_a_method() {
        let (_d, p) = home("enable");
        let ps = Providers::shipped();
        // A legacy home: refused, and nothing written (users.json would move the data root).
        assert_eq!(set_login(&p, &ps, true).unwrap_err(), AuthError::NotMigrated);
        assert!(!p.users_json().exists());
        migrated(&p);
        assert!(!users(&p).login.enabled, "shipped off");
        assert_eq!(set_login(&p, &ps, true).unwrap_err(), AuthError::NoMethod);
        // Another user's password is not the owner's method.
        enroll(&p, &ps, &sam(), PASSWORD, &pw("sam-secret-1")).unwrap();
        assert_eq!(set_login(&p, &ps, true).unwrap_err(), AuthError::NoMethod);
        assert!(!users(&p).login.enabled);
        // A users.json entry with no hash behind it is not a method either.
        let mut u = users(&p);
        u.users[0].auth.push(AuthMethod { provider: PASSWORD.into(), reference: "keys/auth/owner/password".into() });
        save_users(&p, &u).unwrap();
        assert_eq!(set_login(&p, &ps, true).unwrap_err(), AuthError::NoMethod);
        enroll(&p, &ps, &owner(), PASSWORD, &pw("owner-secret-1")).unwrap();
        assert!(set_login(&p, &ps, true).unwrap().login.enabled);
        assert!(users(&p).login.enabled);
        assert!(!set_login(&p, &ps, false).unwrap().login.enabled, "off always works");
    }

    #[test]
    fn correct_and_incorrect_password() {
        let (_d, p) = home("pw");
        let ps = Providers::shipped();
        migrated(&p);
        enroll(&p, &ps, &sam(), PASSWORD, &pw("correct horse")).unwrap();
        let who = sign_in(&p, &ps, &sam(), PASSWORD, &pw("correct horse"), Transport::Local).unwrap();
        assert_eq!((who.uid.as_str(), who.role.as_str(), who.method.as_str()), ("sam", "user", PASSWORD));
        assert_eq!(sign_in(&p, &ps, &sam(), PASSWORD, &pw("correct horsE"), Transport::Local).unwrap_err(), AuthError::Wrong);
        assert_eq!(sign_in(&p, &ps, &sam(), PASSWORD, &pw(""), Transport::Local).unwrap_err(), AuthError::Wrong);
        assert_eq!(sign_in(&p, &ps, &sam(), PASSWORD, &Credential::None, Transport::Local).unwrap_err(), AuthError::WrongKind(PASSWORD.into()));
        // The password provider is not local-only (the browser version signs in over the network with it).
        assert!(sign_in(&p, &ps, &sam(), PASSWORD, &pw("correct horse"), Transport::Remote).is_ok());
        // The owner has no password: not enrolled, even with sam's.
        assert!(matches!(sign_in(&p, &ps, &owner(), PASSWORD, &pw("correct horse"), Transport::Local), Err(AuthError::NotEnrolled { .. })));
        assert!(matches!(sign_in(&p, &ps, &UserId::new("nobody").unwrap(), PASSWORD, &pw("x"), Transport::Local), Err(AuthError::UnknownUser(_))));
        assert!(matches!(sign_in(&p, &ps, &sam(), "windows-hello", &pw("x"), Transport::Local), Err(AuthError::UnknownProvider(_))));
        // Replacing the password: the old one no longer works.
        enroll(&p, &ps, &sam(), PASSWORD, &pw("battery staple")).unwrap();
        assert_eq!(sign_in(&p, &ps, &sam(), PASSWORD, &pw("correct horse"), Transport::Local).unwrap_err(), AuthError::Wrong);
        assert!(sign_in(&p, &ps, &sam(), PASSWORD, &pw("battery staple"), Transport::Local).is_ok());
        assert_eq!(users(&p).users[1].auth.len(), 1, "one entry per provider");
    }

    #[test]
    fn the_secret_is_never_stored_in_users_json_or_shown() {
        let (_d, p) = home("secret");
        let ps = Providers::shipped();
        migrated(&p);
        enroll(&p, &ps, &sam(), PASSWORD, &pw("hunter2-but-long")).unwrap();
        let reg = std::fs::read_to_string(p.users_json()).unwrap();
        assert!(!reg.contains("hunter2") && !reg.contains("argon2"), "users.json holds a reference only");
        let hash = std::fs::read_to_string(p.auth_password_file(&sam())).unwrap();
        assert!(hash.starts_with("$argon2id$") && !hash.contains("hunter2"));
        assert_eq!(format!("{:?}", pw("hunter2-but-long")), "Credential::Secret(<redacted>)");
        let err = sign_in(&p, &ps, &sam(), PASSWORD, &pw("hunter2-wrong"), Transport::Local).unwrap_err();
        assert!(!err.to_string().contains("hunter2") && !format!("{err:?}").contains("hunter2"));
    }

    #[test]
    fn short_passwords_follow_the_setting() {
        let (_d, p) = home("short");
        let ps = Providers::shipped();
        migrated(&p);
        assert_eq!(enroll(&p, &ps, &sam(), PASSWORD, &pw("1234567")).unwrap_err(), AuthError::TooShort(8));
        assert!(!p.auth_password_file(&sam()).exists());
        let mut u = users(&p);
        u.login.min_password_chars = 4;
        save_users(&p, &u).unwrap();
        enroll(&p, &ps, &sam(), PASSWORD, &pw("1234")).unwrap();
        assert_eq!(enroll(&p, &ps, &sam(), AUTO, &Credential::None).unwrap_err(), AuthError::NotEnrollable(AUTO.into()));
    }

    #[test]
    fn auto_is_login_off_local_and_the_default_user_only() {
        let (_d, p) = home("auto");
        let ps = Providers::shipped();
        migrated(&p);
        assert_eq!(sign_in(&p, &ps, &owner(), AUTO, &Credential::None, Transport::Local).unwrap(), Principal::owner());
        assert_eq!(sign_in(&p, &ps, &sam(), AUTO, &Credential::None, Transport::Local).unwrap_err(), AuthError::Wrong);
        assert_eq!(sign_in(&p, &ps, &owner(), AUTO, &Credential::None, Transport::Remote).unwrap_err(), AuthError::SignIn(SignInError::NotLocal));
        enroll(&p, &ps, &owner(), PASSWORD, &pw("owner-secret-1")).unwrap();
        set_login(&p, &ps, true).unwrap();
        assert_eq!(sign_in(&p, &ps, &owner(), AUTO, &Credential::None, Transport::Local).unwrap_err(), AuthError::SignIn(SignInError::LoginOn));
    }

    #[test]
    fn lock_needs_the_password() {
        let (_d, p) = home("lock");
        let ps = Providers::shipped();
        migrated(&p);
        let mut lock = SessionLock::new();
        // Login off: a lock is refused and the OS lock does not lock the session.
        assert_eq!(lock.lock(&users(&p)).unwrap_err(), AuthError::LoginOff);
        assert!(!SessionLock::follows_os_lock(&users(&p)));
        assert!(!lock.locked());
        enroll(&p, &ps, &owner(), PASSWORD, &pw("owner-secret-1")).unwrap();
        enroll(&p, &ps, &sam(), PASSWORD, &pw("sam-secret-1")).unwrap();
        let u = set_login(&p, &ps, true).unwrap();
        assert!(SessionLock::follows_os_lock(&u));
        lock.lock(&u).unwrap();
        assert!(lock.locked());
        // Nothing, auto, a wrong password: still locked.
        assert!(lock.unlock(&p, &ps, &owner(), PASSWORD, &Credential::None).is_err());
        assert!(lock.unlock(&p, &ps, &owner(), AUTO, &Credential::None).is_err());
        assert_eq!(lock.unlock(&p, &ps, &owner(), PASSWORD, &pw("owner-secret-2")).unwrap_err(), AuthError::Wrong);
        assert_eq!(lock.unlock(&p, &ps, &owner(), PASSWORD, &pw("sam-secret-1")).unwrap_err(), AuthError::Wrong, "another person's password");
        assert!(lock.locked());
        assert_eq!(lock.unlock(&p, &ps, &owner(), PASSWORD, &pw("owner-secret-1")).unwrap().uid, owner());
        assert!(!lock.locked());
        // Another person may sign in at the lock screen; the caller switches the session.
        lock.lock(&u).unwrap();
        assert_eq!(lock.unlock(&p, &ps, &sam(), PASSWORD, &pw("sam-secret-1")).unwrap().uid, sam());
        assert!(!lock.locked());
        // lockOnOsLock off: the OS lock leaves the session alone.
        let mut u2 = users(&p);
        u2.login.lock_on_os_lock = false;
        assert!(!SessionLock::follows_os_lock(&u2));
    }

    #[test]
    fn a_start_with_login_on_is_locked_and_with_login_off_is_auto() {
        let (_d, p) = home("start");
        let ps = Providers::shipped();
        let (who, lock, note) = start(&p);
        assert_eq!(who, Principal::owner());
        assert!(!lock.locked() && note.is_none());
        assert!(!p.root().exists(), "a start writes nothing");
        migrated(&p);
        enroll(&p, &ps, &owner(), PASSWORD, &pw("owner-secret-1")).unwrap();
        set_login(&p, &ps, true).unwrap();
        let (who, lock, _) = start(&p);
        assert!(lock.locked());
        assert_eq!(who.uid, owner());
        std::fs::write(p.users_json(), "{nope").unwrap();
        let (who, lock, note) = start(&p);
        assert_eq!(who, Principal::owner());
        assert!(!lock.locked() && note.is_some());
        assert_eq!(std::fs::read_to_string(p.users_json()).unwrap(), "{nope", "never replaced");
    }

    #[test]
    fn reset_turns_login_off() {
        let (_d, p) = home("reset");
        let ps = Providers::shipped();
        // Legacy home: nothing to do, nothing written.
        assert_eq!(reset_login(&p, &owner()).unwrap(), Reset::NothingToDo);
        assert!(!p.users_json().exists());
        migrated(&p);
        enroll(&p, &ps, &owner(), PASSWORD, &pw("forgotten-1")).unwrap();
        let mut u = set_login(&p, &ps, true).unwrap();
        u.login.default_user = "sam".into();
        save_users(&p, &u).unwrap();
        let hash_before = std::fs::read(p.auth_password_file(&owner())).unwrap();
        assert_eq!(reset_login(&p, &owner()).unwrap(), Reset::Done { uid: "owner".into(), was_on: true });
        let u = users(&p);
        assert!(!u.login.enabled);
        assert_eq!(u.login.default_user, "owner");
        // The next start signs the owner in by auto, unlocked.
        let (who, lock, _) = start(&p);
        assert_eq!(who, Principal::owner());
        assert!(!lock.locked());
        // No secret was touched.
        assert_eq!(std::fs::read(p.auth_password_file(&owner())).unwrap(), hash_before);
        assert!(matches!(reset_login(&p, &UserId::new("nobody").unwrap()), Err(AuthError::UnknownUser(_))));
        assert_eq!(reset_login(&p, &owner()).unwrap(), Reset::Done { uid: "owner".into(), was_on: false });
    }

    #[test]
    fn the_owners_last_method_cannot_be_removed_while_login_is_on() {
        let (_d, p) = home("last");
        let ps = Providers::shipped();
        migrated(&p);
        enroll(&p, &ps, &owner(), PASSWORD, &pw("owner-secret-1")).unwrap();
        set_login(&p, &ps, true).unwrap();
        assert_eq!(unenroll(&p, &ps, &owner(), PASSWORD).unwrap_err(), AuthError::LastMethod);
        assert!(p.auth_password_file(&owner()).exists());
        set_login(&p, &ps, false).unwrap();
        unenroll(&p, &ps, &owner(), PASSWORD).unwrap();
        assert!(!p.auth_password_file(&owner()).exists());
        assert!(users(&p).users[0].auth.is_empty());
        assert_eq!(methods(&p, &ps, &users(&p), &owner()), Vec::<String>::new());
    }

    /// WEB-3: one answer for every refusal, so a client cannot tell who exists.
    #[test]
    fn uniform_sign_in_says_nothing_about_who_exists() {
        let (_d, p) = home("uniform");
        let ps = Providers::shipped();
        migrated(&p);
        enroll(&p, &ps, &sam(), PASSWORD, &pw("sam-secret-1")).unwrap();
        let r = Transport::Remote;
        assert_eq!(sign_in_uniform(&p, &ps, "sam", PASSWORD, &pw("sam-secret-1"), r).unwrap().uid, sam());
        for (user, cred) in [("sam", pw("wrong-one-1")), ("nobody", pw("sam-secret-1")), ("owner", pw("sam-secret-1")), ("Not An Id!", pw("x")), ("sam", Credential::None)] {
            assert_eq!(sign_in_uniform(&p, &ps, user, PASSWORD, &cred, r).unwrap_err(), AuthError::Wrong, "{user}");
        }
        // auto keeps its own rule: never over the network.
        assert_eq!(sign_in_uniform(&p, &ps, "owner", AUTO, &Credential::None, r).unwrap_err(), AuthError::SignIn(SignInError::NotLocal));
    }

    /// WEB-3: an unknown user costs a password verification too (the dummy hash), so it is not answered faster than a wrong
    /// password. The bound is loose (a third), enough to catch a skipped verification, which is hundreds of times faster.
    #[test]
    fn an_unknown_user_takes_as_long_as_a_wrong_password() {
        let (_d, p) = home("timing");
        let ps = Providers::shipped();
        migrated(&p);
        enroll(&p, &ps, &sam(), PASSWORD, &pw("sam-secret-1")).unwrap();
        warm_uniform();
        let time = |user: &str| {
            let mut best = std::time::Duration::MAX;
            for _ in 0..3 {
                let t = std::time::Instant::now();
                let _ = sign_in_uniform(&p, &ps, user, PASSWORD, &pw("wrong-one-1"), Transport::Remote);
                best = best.min(t.elapsed());
            }
            best
        };
        let (wrong, unknown) = (time("sam"), time("nobody"));
        assert!(unknown * 3 >= wrong, "unknown {unknown:?} vs wrong {wrong:?}");
        assert!(wrong * 3 >= unknown, "unknown {unknown:?} vs wrong {wrong:?}");
    }

    #[test]
    fn a_later_provider_plugs_in_by_id() {
        struct Fixed;
        impl AuthProvider for Fixed {
            fn id(&self) -> &'static str {
                "test-token"
            }
            fn enrolled(&self, _: &SystemPaths, _: &UserId) -> bool {
                true
            }
            fn verify(&self, _: &Ctx, _: &UserId, c: &Credential) -> Result<(), AuthError> {
                match c {
                    Credential::Secret(s) if s.as_str() == "ok" => Ok(()),
                    _ => Err(AuthError::Wrong),
                }
            }
            fn enroll(&self, _: &Ctx, uid: &UserId, _: &Credential) -> Result<AuthMethod, AuthError> {
                Ok(AuthMethod { provider: "test-token".into(), reference: uid.to_string() })
            }
            fn unenroll(&self, _: &SystemPaths, _: &UserId) -> Result<(), AuthError> {
                Ok(())
            }
        }
        let (_d, p) = home("plug");
        let ps = Providers::shipped().with(Box::new(Fixed));
        assert_eq!(ps.ids(), vec![AUTO, PASSWORD, "test-token"]);
        migrated(&p);
        enroll(&p, &ps, &owner(), "test-token", &Credential::None).unwrap();
        assert!(set_login(&p, &ps, true).is_ok(), "any provider that counts as a method satisfies the guard");
        assert!(sign_in(&p, &ps, &owner(), "test-token", &pw("ok"), Transport::Remote).is_ok());
        assert_eq!(sign_in(&p, &ps, &owner(), "test-token", &pw("no"), Transport::Remote).unwrap_err(), AuthError::Wrong);
    }
}
