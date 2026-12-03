// SPDX-License-Identifier: MPL-2.0
//! Manager releases (slice C5): a `service.json` with `id: battalion-cloud-manager`, minisign-signed by the manager
//! release key pinned in `manager.json` `settings.managerReleaseKey`. The image is digest-pinned in the manifest.
//!
//! `manager.update` args: `{manifest: "<the exact service.json text>", minisig: "<its .minisig text>"}`. The plan a
//! device signs (`planSha256`) is the sha256 of the manifest text, so the device approves exactly that release.

use crate::takeover::Release;
use battalion_services_api::names::MANAGER_CONTAINER;
use battalion_services_api::{sha256_hex, Refusal, ServiceManifest};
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
}

impl UpdateArgs {
    /// The plan the device signs.
    pub fn plan_sha256(&self) -> String {
        sha256_hex(self.manifest.as_bytes())
    }
}

/// Checks the signature first (nothing in an unsigned manifest is read), then the manifest.
pub fn verify(args: &UpdateArgs, release_key: Option<&str>) -> Result<Release, Refusal> {
    let key = release_key.ok_or(Refusal::ManifestSignature)?;
    if !signature_holds(key, &args.manifest, &args.minisig) {
        return Err(Refusal::ManifestSignature);
    }
    let m = ServiceManifest::parse(&args.manifest).map_err(|_| Refusal::ManifestInvalid)?;
    if m.id != MANAGER_ID {
        return Err(Refusal::ManifestInvalid);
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
        UpdateArgs { manifest: m.into(), minisig: k.sign_with(m.as_bytes(), "manager release", "signature from minisign secret key") }
    }

    #[test]
    fn a_signed_release_verifies_and_anything_else_is_refused() {
        let k = DeviceKey::generate().unwrap();
        let other = DeviceKey::generate().unwrap();
        let digest = format!("sha256:{}", "a".repeat(64));
        let m = manifest_json("0.2.0", "bos-test-c5-v2", &digest, "linux/amd64");
        let r = verify(&signed(&m, &k), Some(&k.public_line())).unwrap();
        assert_eq!((r.version.as_str(), r.digest.as_str(), r.reference.as_str()), ("0.2.0", digest.as_str(), "bos-test-c5-v2"));
        assert_eq!(r.manifest_sha256, sha256_hex(m.as_bytes()));
        // no key pinned, another key, a tampered manifest
        assert_eq!(verify(&signed(&m, &k), None), Err(Refusal::ManifestSignature));
        assert_eq!(verify(&signed(&m, &other), Some(&k.public_line())), Err(Refusal::ManifestSignature));
        let mut t = signed(&m, &k);
        t.manifest = t.manifest.replace(&"a".repeat(64), &"b".repeat(64));
        assert_eq!(verify(&t, Some(&k.public_line())), Err(Refusal::ManifestSignature));
        // signed, but not a manager release
        let svc = m.replace(MANAGER_ID, "starbase");
        assert_eq!(verify(&signed(&svc, &k), Some(&k.public_line())), Err(Refusal::ManifestInvalid));
        assert_eq!(verify(&signed("{}", &k), Some(&k.public_line())), Err(Refusal::ManifestInvalid));
    }
}
