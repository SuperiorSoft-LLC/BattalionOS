// SPDX-License-Identifier: MPL-2.0
//! WEB-3: the first run with nobody at a keyboard (`docs/web-version.md` 3.5). No default password exists.
//!
//! When the owner has no sign-in method yet:
//! - `BOS_OWNER_PASSWORD_FILE` names a file (a Docker secret): its first line becomes the owner's password, read once and never
//!   logged, and login is turned on.
//! - else, with `web.firstRunSetup` on (the image turns it on): a one-time setup token is written to `run/setup-token`, and the
//!   server prints a one-click setup link holding it ([`setup_link`], SETUP-1) on every start until it is used. The gateway then
//!   serves nothing but `/v1/session`, `/v1/setup` and health: `/v1/setup` `{token, user, password}` gives the owner the user
//!   name the person chose (their sign-in name; the internal id stays `owner` and is never asked for) and their password, turns
//!   login on, records the page's origin as the first `web.publicOrigins`, deletes the token and signs the person in.
//!
//! Either way the home is migrated first (UR-2), since login lives in `etc/users.json`.

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::{Paths, UserId};

/// The environment variable that names the owner's password file.
pub const OWNER_PASSWORD_FILE: &str = "BOS_OWNER_PASSWORD_FILE";
/// SETUP-1: the environment variable that names the address people open this server at (`http://host:port`), for the setup
/// link. Unset: the listen address (a wildcard one as `localhost`).
pub const PUBLIC_URL: &str = "BOS_PUBLIC_URL";
/// SETUP-1: the query parameter of the setup link that carries the token.
pub const LINK_PARAM: &str = "setup";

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
    paths.setup_token()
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

/// SETUP-1: the one-click setup link: `<base>/?setup=<token>`. `base`: [`PUBLIC_URL`] when set, else `http://<listen>` with a
/// wildcard host (`0.0.0.0`, `[::]`) shown as `localhost`. `None`: no setup waits.
pub fn setup_link(paths: &Paths, listen: &str, public_url: Option<&str>) -> Option<String> {
    let token = zeroize::Zeroizing::new(std::fs::read_to_string(token_file(paths)).ok()?);
    let base = match public_url.map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => u.trim_end_matches('/').to_string(),
        None => {
            let host = crate::signin::host_name(listen);
            let port = listen.rsplit_once(':').map(|(_, p)| p).unwrap_or("");
            let host = if matches!(host.as_str(), "0.0.0.0" | "[::]" | "") { "localhost".to_string() } else { host };
            if port.is_empty() { format!("http://{host}") } else { format!("http://{host}:{port}") }
        }
    };
    Some(format!("{base}/?{LINK_PARAM}={}", token.trim()))
}

/// SETUP-1: write the setup link to the OS log and the console (each start while the setup waits): the person opens it to create
/// their account.
pub fn announce(paths: &Paths, listen: &str, public_url: Option<&str>) {
    if let Some(link) = setup_link(paths, listen, public_url) {
        battalion_host::oslog::line(format!("web: first run. Open this link in a browser to create your account (one use): {link}"));
        eprintln!("bos-server: first run. Open this link in a browser to create your account (one use): {link}");
        eprintln!("bos-server: reached at another address? Keep the '/?{LINK_PARAM}=...' part and change the address (or set {PUBLIC_URL}).");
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
        // SETUP-1: the token reaches the person inside the setup link the server prints once it listens ([`announce`]).
        battalion_host::oslog::line("web: first run, a setup token was made; the setup link follows once the server listens");
    }
    Ok(FirstRun::TokenWritten)
}

/// SETUP-1: give the owner the sign-in name `user` the person chose (also their display name). Checked before anything is set.
fn set_owner_login(paths: &Paths, user: &str) -> Result<(), String> {
    migrate(paths)?;
    let sys = paths.system();
    let mut users = battalion_host::userreg::load_users(&sys).map_err(|e| format!("the user registry cannot be read: {e}"))?;
    battalion_host::userreg::set_login(&mut users, UserId::owner().as_str(), user)?;
    battalion_host::userreg::save_users(&sys, &users).map_err(|e| format!("the user registry cannot be written: {e}"))
}

/// Use the setup token: `token` must match (compared whole), then the owner gets the user name `user` and the password
/// `password`, login is turned on and the token deleted. A refused name or password keeps the token (the person tries again).
pub fn complete(paths: &Paths, token: &str, user: &str, password: &str) -> Result<(), SetupError> {
    let file = token_file(paths);
    let want = zeroize::Zeroizing::new(std::fs::read_to_string(&file).map_err(|_| SetupError::NotPending)?);
    if !crate::sessions::same(want.trim().as_bytes(), token.trim().as_bytes()) {
        return Err(SetupError::WrongToken);
    }
    battalion_host::userreg::login_name(user).map_err(SetupError::Refused)?;
    set_owner_login(paths, user).map_err(SetupError::Refused)?;
    set_owner_password(paths, password).map_err(SetupError::Refused)?;
    std::fs::remove_file(&file).map_err(|e| SetupError::Refused(format!("the setup token could not be deleted: {e}")))?;
    battalion_host::oslog::line("web: first-run setup done; the owner's user name and password are set and login is on");
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupError {
    NotPending,
    WrongToken,
    Refused(String),
}
