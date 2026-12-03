// SPDX-License-Identifier: Apache-2.0
//! CM-A7b: `settings.set`, the signed command that changes one manager setting (`manager.json` `settings`, on the desktop
//! `os.json` `"services"`). Admin only (`Op::SettingsSet` is `SignedAdmin`) and audited.
//!
//! - Args: `{key, value}`. `value: null` removes the key, so the setting takes its default again.
//! - The plan a device signs (`planSha256`) is the sha256 of the canonical JSON of the args, so the device approves
//!   exactly that key and value.
//! - Only the keys of [`SETTABLE`] may be set, each checked by [`validate`]. Keys that pin trust another way (the
//!   control key, the device set) are never settable here.

use crate::canonical::{canonical_json, sha256_hex};
use crate::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// `managerReleaseKey`: the minisign public key line manager releases must be signed with (CM-C5).
pub const MANAGER_RELEASE_KEY: &str = "managerReleaseKey";
/// `edgeTls`: how the edge gets certificates, `auto` or `internal` (CM-B6).
pub const EDGE_TLS: &str = "edgeTls";
/// `domain`: the target's domain; a service whose `web.domain` is `auto` is routed at `<id>.<domain>` (CM-B6). Without it
/// a server routes nothing, and before CM-E2E-1 nothing could set it.
pub const DOMAIN: &str = "domain";
/// `backupImage`: the backup helper image, `<repository>@sha256:<hex>` (CM-BKP-1). Without it an update that needs a
/// snapshot is refused `no-snapshot`.
pub const BACKUP_IMAGE: &str = "backupImage";
/// `backupCosignKey`: the cosign public key (PEM) the backup helper image must be signed with.
pub const BACKUP_COSIGN_KEY: &str = "backupCosignKey";
/// `keepBackups`: snapshots kept per service (1 to 100, default 3).
pub const KEEP_BACKUPS: &str = "keepBackups";
/// The settings `settings.set` may change.
pub const SETTABLE: &[&str] = &[MANAGER_RELEASE_KEY, EDGE_TLS, DOMAIN, BACKUP_IMAGE, BACKUP_COSIGN_KEY, KEEP_BACKUPS];
/// The `subject` of a `settings.set` (the manager itself).
pub const SUBJECT: &str = "manager";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsSetArgs {
    pub key: String,
    #[serde(default)]
    pub value: Value,
}

impl SettingsSetArgs {
    /// The plan the device signs.
    pub fn plan_sha256(&self) -> String {
        sha256_hex(canonical_json(&json!({"key": self.key, "value": self.value})).as_bytes())
    }

    /// [`validate`] on these args.
    pub fn validate(&self) -> Result<Option<Value>, Refusal> {
        validate(&self.key, &self.value)
    }
}

/// A minisign public key line, by its shape: 42 bytes (`Ed` + key id + key) in base64 is 56 characters starting `RW`.
pub fn looks_like_minisign_key(line: &str) -> bool {
    let l = line.trim();
    l.len() == 56 && l.starts_with("RW") && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

/// `<repository>@sha256:<64 lowercase hex>`, no whitespace.
pub fn looks_like_pinned_image(s: &str) -> bool {
    s.split_once("@sha256:").is_some_and(|(repo, hex)| {
        !repo.is_empty() && !repo.contains(char::is_whitespace) && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Check one setting. `Ok(None)`: remove the key (default). `Ok(Some(v))`: store `v` (normalised). An unknown key or a
/// wrong value is `bad-request`.
pub fn validate(key: &str, value: &Value) -> Result<Option<Value>, Refusal> {
    if !SETTABLE.contains(&key) {
        return Err(Refusal::BadRequest);
    }
    if value.is_null() {
        return Ok(None);
    }
    if key == KEEP_BACKUPS {
        return match value.as_u64() {
            Some(n @ 1..=100) => Ok(Some(json!(n))),
            _ => Err(Refusal::BadRequest),
        };
    }
    let text = value.as_str().map(str::trim).ok_or(Refusal::BadRequest)?;
    match key {
        MANAGER_RELEASE_KEY if looks_like_minisign_key(text) => Ok(Some(json!(text))),
        EDGE_TLS if text == "auto" || text == "internal" => Ok(Some(json!(text))),
        DOMAIN if crate::manifest::valid_domain(&text.to_ascii_lowercase()) => Ok(Some(json!(text.to_ascii_lowercase()))),
        BACKUP_IMAGE if looks_like_pinned_image(text) => Ok(Some(json!(text))),
        BACKUP_COSIGN_KEY if text.starts_with("-----BEGIN PUBLIC KEY-----") && text.ends_with("-----END PUBLIC KEY-----") && text.len() < 4096 => Ok(Some(json!(text))),
        _ => Err(Refusal::BadRequest),
    }
}

/// Apply a validated setting to a settings map.
pub fn apply(settings: &mut serde_json::Map<String, Value>, key: &str, value: Option<Value>) {
    match value {
        Some(v) => {
            settings.insert(key.to_string(), v);
        }
        None => {
            settings.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "RWQBAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fICEiIyQlJico";

    #[test]
    fn only_known_keys_with_good_values() {
        assert_eq!(validate(EDGE_TLS, &json!("internal")).unwrap(), Some(json!("internal")));
        assert_eq!(validate(EDGE_TLS, &json!("public")), Err(Refusal::BadRequest));
        assert_eq!(validate(MANAGER_RELEASE_KEY, &json!(format!(" {KEY} "))).unwrap(), Some(json!(KEY)), "trimmed");
        assert_eq!(validate(MANAGER_RELEASE_KEY, &json!("RWQnope")), Err(Refusal::BadRequest));
        assert_eq!(validate(MANAGER_RELEASE_KEY, &json!(5)), Err(Refusal::BadRequest));
        assert_eq!(validate(EDGE_TLS, &Value::Null).unwrap(), None, "null clears");
        assert_eq!(validate("controlPublicKey", &json!(KEY)), Err(Refusal::BadRequest), "the control key is never settable");
        // CM-E2E-1: a server's domain, a DNS name only (it ends up in the Caddyfile).
        assert_eq!(validate(DOMAIN, &json!(" Sim.BOS-E2E.test ")).unwrap(), Some(json!("sim.bos-e2e.test")));
        for bad in ["localhost", "a b.test", "x.test
{", "*.test", ""] {
            assert_eq!(validate(DOMAIN, &json!(bad)), Err(Refusal::BadRequest), "{bad:?}");
        }
        assert_eq!(validate(DOMAIN, &Value::Null).unwrap(), None);
        // CM-BKP-1: the backup helper, digest-pinned and signed; retention as a number.
        let img = format!("127.0.0.1:18980/bos/backup@sha256:{}", "0".repeat(64));
        assert_eq!(validate(BACKUP_IMAGE, &json!(img)).unwrap(), Some(json!(img)));
        assert_eq!(validate(BACKUP_IMAGE, &json!("bos/backup:latest")), Err(Refusal::BadRequest));
        let pem = "-----BEGIN PUBLIC KEY-----
MFkw
-----END PUBLIC KEY-----";
        assert_eq!(validate(BACKUP_COSIGN_KEY, &json!(format!("{pem}
"))).unwrap(), Some(json!(pem)));
        assert_eq!(validate(BACKUP_COSIGN_KEY, &json!("key")), Err(Refusal::BadRequest));
        assert_eq!(validate(KEEP_BACKUPS, &json!(3)).unwrap(), Some(json!(3)));
        for bad in [json!(0), json!(101), json!("3"), json!(-1)] {
            assert_eq!(validate(KEEP_BACKUPS, &bad), Err(Refusal::BadRequest), "{bad}");
        }
    }

    #[test]
    fn the_plan_names_key_and_value() {
        let a = SettingsSetArgs { key: EDGE_TLS.into(), value: json!("auto") };
        let b = SettingsSetArgs { key: EDGE_TLS.into(), value: json!("internal") };
        assert_ne!(a.plan_sha256(), b.plan_sha256());
        assert_eq!(a.plan_sha256(), SettingsSetArgs { key: EDGE_TLS.into(), value: json!("auto") }.plan_sha256());
        let mut m = serde_json::Map::new();
        apply(&mut m, EDGE_TLS, Some(json!("internal")));
        assert_eq!(m[EDGE_TLS], "internal");
        apply(&mut m, EDGE_TLS, None);
        assert!(m.is_empty());
    }
}
