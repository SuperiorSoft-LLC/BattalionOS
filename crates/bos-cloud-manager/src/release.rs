// SPDX-License-Identifier: MPL-2.0
//! Manager releases (slice C5): a `service.json` with `id: battalion-cloud-manager`, minisign-signed by the manager
//! release key pinned in `manager.json` `settings.managerReleaseKey`. The image is digest-pinned in the manifest.
//!
//! `manager.update` args: `{manifest: "<the exact service.json text>", minisig: "<its .minisig text>"}`. The plan a
//! device signs (`planSha256`) is the sha256 of the manifest text, so the device approves exactly that release.
//!
//! CM-SEC4 M2: a release older than the running manager is refused (`downgrade`) unless the args say
//! `"downgrade": true`. Then the plan is the sha256 of the canonical `{"downgrade": true, "manifestSha256": ...}`, so
//! the device's signature covers the downgrade itself and a signed upgrade can never be replayed as one.

use crate::takeover::Release;
use battalion_services_api::names::MANAGER_CONTAINER;
use battalion_app_api::Version;
use battalion_services_api::{canonical_json, sha256_hex, Refusal, ServiceManifest};
use battalion_services_auth::devices::signature_holds;
use serde::{Deserialize, Serialize};

/// `settings.managerReleaseKey`: the minisign public key line manager releases are signed with.
pub const RELEASE_KEY: &str = "managerReleaseKey";
/// A manager release's manifest id.
pub const MANAGER_ID: &str = MANAGER_CONTAINER;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateArgs {
    pub manifest: String,
    pub minisig: String,
    /// The person approves going back to an older release (CM-SEC4 M2).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub downgrade: bool,
}

impl UpdateArgs {
    /// The plan the device signs.
    pub fn plan_sha256(&self) -> String {
        let manifest = sha256_hex(self.manifest.as_bytes());
        if self.downgrade {
            sha256_hex(canonical_json(&serde_json::json!({"downgrade": true, "manifestSha256": manifest})).as_bytes())
        } else {
            manifest
        }
    }
}

/// Checks the signature first (nothing in an unsigned manifest is read), then the manifest, then that it is no older
/// than `running` (this manager's version) unless the args approve a downgrade.
pub fn verify(args: &UpdateArgs, release_key: Option<&str>, running: &str) -> Result<Release, Refusal> {
    let key = release_key.ok_or(Refusal::ManifestSignature)?;
    if !signature_holds(key, &args.manifest, &args.minisig) {
        return Err(Refusal::ManifestSignature);
    }
    let m = ServiceManifest::parse(&args.manifest).map_err(|_| Refusal::ManifestInvalid)?;
    if m.id != MANAGER_ID {
        return Err(Refusal::ManifestInvalid);
    }
    // A running version that does not parse is treated as newest: only an approved downgrade gets past it.
    let older = Version::parse(running).map_or(true, |r| m.semver() < r);
    if older && !args.downgrade {
        return Err(Refusal::Downgrade);
    }
    Ok(Release { version: m.version, reference: m.image.reference, digest: m.image.digest, manifest_sha256: args.plan_sha256() })
}

/// A manager release manifest for an image (the test tooling and the release pipeline write it the same way).
#[cfg(any(test, feature = "test-client"))]
pub fn manifest_json(version: &str, reference: &str, digest: &str, platform: &str) -> String {
    serde_json::json!({
        "schema": 1,
        "id": MANAGER_ID,
        "name": "BattalionOS Cloud Manager",
        "version": version,
        "publisher": "SuperiorSoft",
        "image": {"ref": reference, "digest": digest, "platforms": [platform]},
        "health": {"exec": ["/bos-cloud-manager", "hello"]}
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use battalion_host::armory::devicekey::DeviceKey;

    fn signed(m: &str, k: &DeviceKey) -> UpdateArgs {
        UpdateArgs { manifest: m.into(), minisig: k.sign_with(m.as_bytes(), "manager release", "signature from minisign secret key"), downgrade: false }
    }

    #[test]
    fn a_signed_release_verifies_and_anything_else_is_refused() {
        let k = DeviceKey::generate().unwrap();
        let other = DeviceKey::generate().unwrap();
        let digest = format!("sha256:{}", "a".repeat(64));
        let m = manifest_json("0.2.0", "bos-test-c5-v2", &digest, "linux/amd64");
        let r = verify(&signed(&m, &k), Some(&k.public_line()), "0.1.0").unwrap();
        assert_eq!((r.version.as_str(), r.digest.as_str(), r.reference.as_str()), ("0.2.0", digest.as_str(), "bos-test-c5-v2"));
        assert_eq!(r.manifest_sha256, sha256_hex(m.as_bytes()));
        // no key pinned, another key, a tampered manifest
        assert_eq!(verify(&signed(&m, &k), None, "0.1.0"), Err(Refusal::ManifestSignature));
        assert_eq!(verify(&signed(&m, &other), Some(&k.public_line()), "0.1.0"), Err(Refusal::ManifestSignature));
        let mut t = signed(&m, &k);
        t.manifest = t.manifest.replace(&"a".repeat(64), &"b".repeat(64));
        assert_eq!(verify(&t, Some(&k.public_line()), "0.1.0"), Err(Refusal::ManifestSignature));
        // signed, but not a manager release
        let svc = m.replace(MANAGER_ID, "starbase");
        assert_eq!(verify(&signed(&svc, &k), Some(&k.public_line()), "0.1.0"), Err(Refusal::ManifestInvalid));
        assert_eq!(verify(&signed("{}", &k), Some(&k.public_line()), "0.1.0"), Err(Refusal::ManifestInvalid));
    }
}
