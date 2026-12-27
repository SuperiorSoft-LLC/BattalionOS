// SPDX-License-Identifier: MPL-2.0
//! UR-7: `bos-app users reset-login <uid>` (the forgotten-password recovery) turns login off, signs that person in at the next
//! start, and never prints or changes a secret.

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::userreg;
use battalion_host::{Paths, UserId};
use std::process::Command;

mod common;

fn bos_app(home: &Paths, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_bos-app")).arg("--home").arg(home.root()).args(args).output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).to_string())
}

#[test]
fn reset_login_turns_login_off_and_shows_no_secret() {
    let d = common::TestDir::new("ur7-reset-cli");
    let p = Paths::new(d.join("home"));
    // A legacy home: nothing to do, nothing written.
    let (code, out) = bos_app(&p, &["users", "reset-login", "owner"]);
    assert_eq!(code, 0, "{out}");
    assert!(!p.users_json().exists());
    // A migrated home with login on and a password.
    userreg::save_users(&p, &userreg::Users::default()).unwrap();
    let ps = Providers::shipped();
    auth::enroll(&p, &ps, &UserId::owner(), PASSWORD, &Credential::secret("forgotten-pass")).unwrap();
    auth::set_login(&p, &ps, true).unwrap();
    let hash = std::fs::read(p.auth_password_file(&UserId::owner())).unwrap();
    let (code, out) = bos_app(&p, &["users", "reset-login", "owner"]);
    assert_eq!(code, 0, "{out}");
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((v["state"].as_str(), v["loginWasOn"].as_bool(), v["login"].as_bool()), (Some("done"), Some(true), Some(false)));
    assert!(!out.contains("argon2") && !out.contains("forgotten"), "no secret or hash is printed");
    assert!(!userreg::load_users(&p).unwrap().login.enabled);
    assert_eq!(std::fs::read(p.auth_password_file(&UserId::owner())).unwrap(), hash, "the secret is untouched");
    // An unknown user fails; bad use is 64.
    assert_eq!(bos_app(&p, &["users", "reset-login", "nobody"]).0, 1);
    assert_eq!(bos_app(&p, &["users", "reset-login"]).0, 64);
}
