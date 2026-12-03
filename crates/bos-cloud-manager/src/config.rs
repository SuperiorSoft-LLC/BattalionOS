// SPDX-License-Identifier: MPL-2.0
//! `serve --config <path>`: the install-time file WebServices' cloud-init writes (contract agreed with WebServices,
//! CM-B2). JSON, mode 0600, camelCase keys, unknown keys ignored:
//!
//! ```json
//! {"schema": 1, "adminKey": "...", "adminName": "...", "apiUrl": "...", "serverId": "...", "bootstrapToken": "...",
//!  "controlPublicKey": "..."}
//! ```
//!
//! - `--admin-key` and `--admin-name` override the file (design section 4.2).
//! - `bootstrapToken` comes ONLY from the file, never a flag: a process's argv is readable in `/proc/<pid>/cmdline`. It
//!   is held in memory only ([`BootstrapToken`]: no `Debug`, no `Display`, no `Serialize`, wiped on drop) and dropped
//!   after use. Phase B only parses and keeps `apiUrl`, `serverId` and the token; the dial-home that spends the token is
//!   phase D.
//! - `controlPublicKey` (optional in phase B): the WebServices control key, a minisign public line. A malformed one
//!   refuses the config. It is pinned in `manager.json` at first start (`StateDir::pin_control_key`).

use serde::Deserialize;
use std::io;
use std::path::Path;

pub const CONFIG_SCHEMA: u32 = 1;

/// The single-use dial-home token. Never logged, never written to disk, wiped when dropped.
pub struct BootstrapToken(Vec<u8>);

impl BootstrapToken {
    pub fn new(s: String) -> BootstrapToken {
        BootstrapToken(s.into_bytes())
    }
    /// The token, for the one call that spends it (phase D).
    #[allow(dead_code)]
    pub fn expose(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("")
    }
}

impl Drop for BootstrapToken {
    fn drop(&mut self) {
        for b in self.0.iter_mut() {
            // Volatile so the wipe is not optimized away.
            unsafe { std::ptr::write_volatile(b, 0) };
        }
    }
}

impl std::fmt::Debug for BootstrapToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BootstrapToken(<redacted>)")
    }
}

/// The file as read. Every field optional; unknown keys ignored.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ConfigFile {
    schema: Option<u32>,
    admin_key: Option<String>,
    admin_name: Option<String>,
    api_url: Option<String>,
    server_id: Option<String>,
    bootstrap_token: Option<String>,
    control_public_key: Option<String>,
}

/// What `serve` runs with, after the file and the flags are merged.
#[derive(Debug, Default)]
pub struct ServeConfig {
    pub admin_key: Option<String>,
    pub admin_name: Option<String>,
    pub api_url: Option<String>,
    pub server_id: Option<String>,
    pub bootstrap_token: Option<BootstrapToken>,
    pub control_public_key: Option<String>,
}

/// The install flags (`--admin-key`, `--admin-name`). There is deliberately no bootstrap-token flag.
#[derive(Debug, Default, Clone)]
pub struct Flags {
    pub admin_key: Option<String>,
    pub admin_name: Option<String>,
}

fn nonempty(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Parse the file's bytes. A wrong schema or bad JSON is an error; the message never quotes the file's contents.
pub fn parse(bytes: &[u8]) -> io::Result<ServeConfig> {
    let f: ConfigFile = serde_json::from_slice(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("config is not valid JSON (line {}, column {})", e.line(), e.column())))?;
    match f.schema {
        Some(CONFIG_SCHEMA) => {}
        Some(other) => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("config schema {other} is not supported (expected {CONFIG_SCHEMA})"))),
        None => return Err(io::Error::new(io::ErrorKind::InvalidData, "config has no schema")),
    }
    let control_public_key = nonempty(f.control_public_key);
    if control_public_key.as_deref().is_some_and(|k| !battalion_services_auth::devices::valid_key(k)) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "config controlPublicKey is not a minisign public key"));
    }
    Ok(ServeConfig {
        control_public_key,
        admin_key: nonempty(f.admin_key),
        admin_name: nonempty(f.admin_name),
        api_url: nonempty(f.api_url),
        server_id: nonempty(f.server_id),
        bootstrap_token: nonempty(f.bootstrap_token).map(BootstrapToken::new),
    })
}

/// Read and parse the file. On unix the file must not be readable by group or others (the contract says 0600): it
/// may hold the bootstrap token.
pub fn load(path: &Path) -> io::Result<ServeConfig> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("config mode is {mode:o}; it must be 0600 (it may hold the bootstrap token)")));
        }
    }
    parse(&std::fs::read(path)?)
}

/// A flag overrides the file.
pub fn merge(file: ServeConfig, flags: &Flags) -> ServeConfig {
    ServeConfig {
        admin_key: nonempty(flags.admin_key.clone()).or(file.admin_key),
        admin_name: nonempty(flags.admin_name.clone()).or(file.admin_name),
        ..file
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"{"schema":1,"adminKey":"RWQfile","adminName":"File PC","apiUrl":"https://api.example.com","serverId":"srv-1","bootstrapToken":"tok-123","future":{"x":1}}"#;

    #[test]
    fn parses_every_field_and_ignores_unknown_keys() {
        let c = parse(FULL.as_bytes()).unwrap();
        assert_eq!(c.admin_key.as_deref(), Some("RWQfile"));
        assert_eq!(c.admin_name.as_deref(), Some("File PC"));
        assert_eq!(c.api_url.as_deref(), Some("https://api.example.com"));
        assert_eq!(c.server_id.as_deref(), Some("srv-1"));
        assert_eq!(c.bootstrap_token.as_ref().unwrap().expose(), "tok-123");
    }

    #[test]
    fn only_schema_is_required_and_empty_strings_are_absent() {
        let c = parse(br#"{"schema":1,"adminKey":"  "}"#).unwrap();
        assert!(c.admin_key.is_none() && c.bootstrap_token.is_none() && c.api_url.is_none());
    }

    #[test]
    fn wrong_schema_or_bad_json_is_refused_without_echoing_the_file() {
        assert!(parse(br#"{"adminKey":"k"}"#).is_err());
        assert!(parse(br#"{"schema":2}"#).is_err());
        let e = parse(br#"{"schema":1,"bootstrapToken":"tok-secret""#).unwrap_err().to_string();
        assert!(!e.contains("tok-secret"), "{e}");
    }

    #[test]
    fn a_flag_overrides_the_file_and_the_rest_is_kept() {
        let flags = Flags { admin_key: Some("RWQflag".into()), admin_name: None };
        let c = merge(parse(FULL.as_bytes()).unwrap(), &flags);
        assert_eq!(c.admin_key.as_deref(), Some("RWQflag"));
        assert_eq!(c.admin_name.as_deref(), Some("File PC"));
        assert_eq!(c.server_id.as_deref(), Some("srv-1"));
        assert_eq!(c.bootstrap_token.as_ref().unwrap().expose(), "tok-123");
        // Flags alone, no file.
        let c = merge(ServeConfig::default(), &Flags { admin_key: Some("RWQflag".into()), admin_name: Some("Flag PC".into()) });
        assert_eq!((c.admin_key.as_deref(), c.admin_name.as_deref()), (Some("RWQflag"), Some("Flag PC")));
    }

    #[test]
    fn control_public_key_is_optional_and_checked() {
        assert!(parse(FULL.as_bytes()).unwrap().control_public_key.is_none());
        let ok = format!(r#"{{"schema":1,"controlPublicKey":"{}"}}"#, crate::manager::tests::TEST_KEY);
        assert_eq!(parse(ok.as_bytes()).unwrap().control_public_key.as_deref(), Some(crate::manager::tests::TEST_KEY));
        assert!(parse(br#"{"schema":1,"controlPublicKey":"not a key"}"#).is_err());
    }

    #[test]
    fn the_token_never_prints() {
        let c = parse(FULL.as_bytes()).unwrap();
        let dbg = format!("{c:?}");
        assert!(!dbg.contains("tok-123"), "{dbg}");
    }

    #[cfg(unix)]
    #[test]
    fn a_group_or_world_readable_file_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("manager.json");
        std::fs::write(&p, FULL).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(load(&p).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load(&p).is_ok());
    }
}
