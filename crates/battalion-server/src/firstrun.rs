// SPDX-License-Identifier: MPL-2.0
//! WEB-3: the first run with nobody at a keyboard (`docs/web-version.md` 3.5). No default password exists.
//!
//! When the owner has no sign-in method yet:
//! - `BOS_OWNER_PASSWORD_FILE` names a file (a Docker secret): its first line becomes the owner's password, read once and never
//!   logged, and login is turned on.
//! - else, with `web.firstRunSetup` on (the image turns it on): a one-time setup token is written to `run/setup-token` and once
//!   to the log. The gateway then serves nothing but `/v1/session`, `/v1/setup` and health until the token is used: `/v1/setup`
//!   sets the owner's password, turns login on, records the page's origin as the first `web.publicOrigins`, and deletes the token.
//!
//! Either way the home is migrated first (UR-2), since login lives in `etc/users.json`.

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::{Paths, UserId};

/// The environment variable that names the owner's password file.
pub const OWNER_PASSWORD_FILE: &str = "BOS_OWNER_PASSWORD_FILE";

/// What the first run left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirstRun {
    /// The owner already had a sign-in method, or the first-run setup is off: nothing done.
    Nothing,
    /// The owner's password came from the password file; login is on.
    PasswordFromFile,
    /// A setup token waits at [`token_file`].
    TokenWritten,
}

/// Where the setup token waits.
pub fn token_file(paths: &Paths) -> std::path::PathBuf {
    paths.root().join("run").join("setup-token")
}

/// Whether a setup token waits to be used.
pub fn pending(paths: &Paths) -> bool {
    token_file(paths).is_file()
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

/// Set the owner's password and turn login on.
pub fn set_owner_password(paths: &Paths, password: &str) -> Result<(), String> {
    migrate(paths)?;
    let ps = Providers::shipped();
    auth::enroll(paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret(password)).map_err(|e| e.to_string())?;
    auth::set_login(paths, &ps, true).map_err(|e| e.to_string())?;
    Ok(())
}

/// The first run of `paths` (see the module doc). `password_file`: the value of [`OWNER_PASSWORD_FILE`], if set.
/// `token_bytes`: `web.tokenBytes`.
pub fn prepare(paths: &Paths, setup_on: bool, password_file: Option<&str>, token_bytes: usize) -> Result<FirstRun, String> {
    if owner_has_method(paths) {
        // A token left from an earlier run is no longer a way in.
        let _ = std::fs::remove_file(token_file(paths));
        return Ok(FirstRun::Nothing);
    }
    if let Some(f) = password_file.map(str::trim).filter(|f| !f.is_empty()) {
        let text = zeroize::Zeroizing::new(std::fs::read_to_string(f).map_err(|e| format!("{OWNER_PASSWORD_FILE}: the file cannot be read ({})", e.kind()))?);
        let pw = text.lines().next().unwrap_or("").trim_end_matches(['\r', '\n']);
        set_owner_password(paths, pw)?;
        battalion_host::oslog::line("web: the owner's password was set from the password file; login is on");
        return Ok(FirstRun::PasswordFromFile);
    }
    if !setup_on {
        return Ok(FirstRun::Nothing);
    }
    migrate(paths)?;
    let file = token_file(paths);
    if !file.is_file() {
        let token = crate::sessions::random_token(token_bytes)?;
        battalion_host::store::write_atomic(&file, token.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
        // Once, by design (doc 3.5): the person reads it from the server's log to set the owner's password.
        battalion_host::oslog::line(format!("web: first run, set the owner's password in a browser with this setup token: {token}"));
        eprintln!("bos-server: first run. Setup token (one use): {token}");
    }
    Ok(FirstRun::TokenWritten)
}

/// Use the setup token: `token` must match (compared whole), then the owner's password is set, login turned on and the token
/// deleted. A refused password (too short) keeps the token.
pub fn complete(paths: &Paths, token: &str, password: &str) -> Result<(), SetupError> {
    let file = token_file(paths);
    let want = zeroize::Zeroizing::new(std::fs::read_to_string(&file).map_err(|_| SetupError::NotPending)?);
    if !crate::sessions::same(want.trim().as_bytes(), token.trim().as_bytes()) {
        return Err(SetupError::WrongToken);
    }
    set_owner_password(paths, password).map_err(SetupError::Refused)?;
    std::fs::remove_file(&file).map_err(|e| SetupError::Refused(format!("the setup token could not be deleted: {e}")))?;
    battalion_host::oslog::line("web: first-run setup done; the owner's password is set and login is on");
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupError {
    NotPending,
    WrongToken,
    Refused(String),
}
