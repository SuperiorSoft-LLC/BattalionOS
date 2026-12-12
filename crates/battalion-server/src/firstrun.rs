// SPDX-License-Identifier: MPL-2.0
//! WEB-3: the first run with nobody at a keyboard (`docs/web-version.md` 3.5). No default password exists.
//!
//! When the owner has no sign-in method yet:
//! - `BOS_OWNER_PASSWORD_FILE` names a file (a Docker secret): its first line becomes the owner's password, read once and never
//!   logged, and login is turned on. `BOS_OWNER_USER` (SETUP-2), when set, is the owner's sign-in name. A server other people
//!   can reach gets its account this way, at deploy: the create screen never appears on it.
//! - else, with `web.firstRunSetup` on (the image turns it on): SETUP-2, no token and no link. A marker (`run/setup-waiting`)
//!   says the setup waits, and the server logs the address to open. The gateway then serves nothing but `/v1/session`,
//!   `/v1/setup` and health: `/v1/setup` `{user, password}` gives the owner the user name the person chose (their sign-in name;
//!   the internal id stays `owner` and is never asked for) and their password, turns login on, records the page's origin as the
//!   first `web.publicOrigins` and signs the person in. It is accepted only while the owner has no sign-in method: the first
//!   account made wins, every later call is refused.
//!
//! Either way the home is migrated first (UR-2), since login lives in `etc/users.json`.

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::{Paths, UserId};

/// The environment variable that names the owner's password file.
pub const OWNER_PASSWORD_FILE: &str = "BOS_OWNER_PASSWORD_FILE";
/// SETUP-2: the environment variable that names the owner's sign-in name, set at deploy with [`OWNER_PASSWORD_FILE`].
pub const OWNER_USER: &str = "BOS_OWNER_USER";
/// SETUP-1: the environment variable that names the address people open this server at (`http://host:port`), for the
/// first-run log line. Unset: the listen address (a wildcard one as `localhost`).
pub const PUBLIC_URL: &str = "BOS_PUBLIC_URL";

/// What the first run left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirstRun {
    /// The owner already had a sign-in method, or the first-run setup is off: nothing done.
    Nothing,
    /// The owner's password (and, with [`OWNER_USER`], their sign-in name) came from the deploy; login is on.
    PasswordFromFile,
    /// The setup waits for the first person to create the account ([`pending`]).
    SetupWaiting,
}

/// The marker that says the first-run setup waits (`run/setup-waiting`). It holds no secret.
pub fn marker_file(paths: &Paths) -> std::path::PathBuf {
    paths.setup_token().with_file_name("setup-waiting")
}

/// Whether the first-run setup waits for the account to be made.
pub fn pending(paths: &Paths) -> bool {
    marker_file(paths).is_file()
}

/// SETUP-2: drop the marker and the SETUP-1 token a home may still hold (neither is a way in once the owner has a method).
fn clear(paths: &Paths) {
    let _ = std::fs::remove_file(marker_file(paths));
    let _ = std::fs::remove_file(paths.setup_token());
}

fn owner_has_method(paths: &Paths) -> bool {
    let Ok(users) = battalion_host::userreg::load_users(&paths.system()) else { return false };
    !auth::methods(paths, &Providers::shipped(), &users, &UserId::owner()).is_empty()
}

fn migrate(paths: &Paths) -> Result<(), String> {
    if paths.users_migrated() {
        return Ok(());
    }
    let _ = battalion_host::usermigrate::at_start(paths);
    if paths.users_migrated() {
        Ok(())
    } else {
        Err("the home could not be migrated to the users layout (see the OS log)".into())
    }
}

/// SETUP-2: the address to open to create the account: [`PUBLIC_URL`] when set, else `http://<listen>/` with a wildcard host
/// (`0.0.0.0`, `[::]`) shown as `localhost`. `None`: no setup waits.
pub fn open_address(paths: &Paths, listen: &str, public_url: Option<&str>) -> Option<String> {
    if !pending(paths) {
        return None;
    }
    let base = match public_url.map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => u.trim_end_matches('/').to_string(),
        None => {
            let host = crate::signin::host_name(listen);
            let port = listen.rsplit_once(':').map(|(_, p)| p).unwrap_or("");
            let host = if matches!(host.as_str(), "0.0.0.0" | "[::]" | "") { "localhost".to_string() } else { host };
            if port.is_empty() { format!("http://{host}") } else { format!("http://{host}:{port}") }
        }
    };
    Some(format!("{base}/"))
}

/// SETUP-2: while the setup waits, log where to open the server to create the account (each start, until it is made).
pub fn announce(paths: &Paths, listen: &str, public_url: Option<&str>) {
    if let Some(at) = open_address(paths, listen, public_url) {
        battalion_host::oslog::line(format!("web: first run: open {at} to create your account"));
        eprintln!("bos-server: first run: open {at} to create your account");
    }
}

/// Set the owner's password and turn login on.
pub fn set_owner_password(paths: &Paths, password: &str) -> Result<(), String> {
    migrate(paths)?;
    let ps = Providers::shipped();
    auth::enroll(paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret(password)).map_err(|e| e.to_string())?;
    auth::set_login(paths, &ps, true).map_err(|e| e.to_string())?;
    Ok(())
}

/// The first run of `paths` (see the module doc). `password_file`: the value of [`OWNER_PASSWORD_FILE`], if set; `owner_user`:
/// the value of [`OWNER_USER`], if set (used only with the password file).
pub fn prepare(paths: &Paths, setup_on: bool, password_file: Option<&str>, owner_user: Option<&str>) -> Result<FirstRun, String> {
    if owner_has_method(paths) {
        clear(paths);
        return Ok(FirstRun::Nothing);
    }
    if let Some(f) = password_file.map(str::trim).filter(|f| !f.is_empty()) {
        let text = zeroize::Zeroizing::new(std::fs::read_to_string(f).map_err(|e| format!("{OWNER_PASSWORD_FILE}: the file cannot be read ({})", e.kind()))?);
        let pw = text.lines().next().unwrap_or("").trim_end_matches(['\r', '\n']);
        let user = owner_user.map(str::trim).filter(|u| !u.is_empty());
        if let Some(u) = user {
            battalion_host::userreg::login_name(u).map_err(|e| format!("{OWNER_USER}: {e}"))?;
            set_owner_login(paths, u).map_err(|e| format!("{OWNER_USER}: {e}"))?;
        }
        set_owner_password(paths, pw)?;
        clear(paths);
        battalion_host::oslog::line(if user.is_some() {
            "web: the owner's user name and password were set at deploy; login is on"
        } else {
            "web: the owner's password was set from the password file; login is on"
        });
        return Ok(FirstRun::PasswordFromFile);
    }
    if !setup_on {
        return Ok(FirstRun::Nothing);
    }
    migrate(paths)?;
    // SETUP-1 left a token file: it is no longer used.
    let _ = std::fs::remove_file(paths.setup_token());
    let file = marker_file(paths);
    if !file.is_file() {
        battalion_host::store::write_atomic(&file, b"waiting").map_err(|e| format!("{}: {e}", file.display()))?;
        battalion_host::oslog::line("web: first run, the setup waits for the account to be created");
    }
    Ok(FirstRun::SetupWaiting)
}

/// SETUP-1: give the owner the sign-in name `user` the person chose (also their display name). Checked before anything is set.
fn set_owner_login(paths: &Paths, user: &str) -> Result<(), String> {
    migrate(paths)?;
    let sys = paths.system();
    let mut users = battalion_host::userreg::load_users(&sys).map_err(|e| format!("the user registry cannot be read: {e}"))?;
    battalion_host::userreg::set_login(&mut users, UserId::owner().as_str(), user)?;
    battalion_host::userreg::save_users(&sys, &users).map_err(|e| format!("the user registry cannot be written: {e}"))
}

/// SETUP-2: make the account: accepted only while the setup waits and the owner has no sign-in method (the first account made
/// wins). The owner gets the user name `user` and the password `password`, login is turned on and the marker deleted. A refused
/// name or password keeps the setup waiting (the person tries again). The caller holds the gateway's setup lock.
pub fn complete(paths: &Paths, user: &str, password: &str) -> Result<(), SetupError> {
    if !pending(paths) || owner_has_method(paths) {
        return Err(SetupError::NotPending);
    }
    battalion_host::userreg::login_name(user).map_err(SetupError::Refused)?;
    set_owner_login(paths, user).map_err(SetupError::Refused)?;
    set_owner_password(paths, password).map_err(SetupError::Refused)?;
    std::fs::remove_file(marker_file(paths)).map_err(|e| SetupError::Refused(format!("the setup marker could not be deleted: {e}")))?;
    battalion_host::oslog::line("web: first-run setup done; the owner's user name and password are set and login is on");
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupError {
    NotPending,
    Refused(String),
}
