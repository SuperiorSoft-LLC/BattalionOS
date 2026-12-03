// SPDX-License-Identifier: MPL-2.0
//! CM-B6: the engine's [`SignatureVerifier`] over `battalion-cosign` (key-based cosign, slice C2).
//!
//! The signature of `<repository>@sha256:<hex>` is read from the same repository's `sha256-<hex>.sig` tag over the
//! registry v2 API. A loopback registry (`localhost`, `127.0.0.1`, `[::1]`) is reached over plain HTTP, as Docker
//! itself does; every other registry over HTTPS, with an anonymous pull token when it asks for one. Any failure
//! (unsigned, wrong key, tampered payload, a registry that cannot be read) is `image-signature`: the engine never
//! claims a signature it did not check.

use crate::executor::SignatureVerifier;
use battalion_services_api::runtime::ImageRef;
use battalion_services_api::Refusal;

/// Verifies images against the cosign key their manifest names.
#[derive(Debug, Default, Clone)]
pub struct CosignVerifier;

/// `repository` -> (registry base URL, repository path in that registry).
pub fn registry_of(repository: &str) -> (String, String) {
    let (first, rest) = repository.split_once('/').unwrap_or(("", repository));
    let is_registry = first.contains('.') || first.contains(':') || first == "localhost";
    if !is_registry {
        // Docker Hub: `postgres` is `library/postgres`.
        let path = if repository.contains('/') { repository.to_string() } else { format!("library/{repository}") };
        return ("https://registry-1.docker.io".into(), path);
    }
    let host = first.rsplit_once(':').filter(|(_, p)| p.bytes().all(|b| b.is_ascii_digit())).map(|(h, _)| h).unwrap_or(first);
    let scheme = if matches!(host, "localhost" | "127.0.0.1" | "[::1]") { "http" } else { "https" };
    (format!("{scheme}://{first}"), rest.to_string())
}

impl SignatureVerifier for CosignVerifier {
    fn verify(&self, image: &ImageRef, cosign_key_pem: &str) -> Result<(), Refusal> {
        let (base, repo) = registry_of(&image.repository);
        battalion_cosign::verify_image_at(&base, &repo, &image.digest, cosign_key_pem).map_err(|_| Refusal::ImageSignature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registries_and_schemes() {
        assert_eq!(registry_of("ghcr.io/superiorsoft-llc/mirror/caddy"), ("https://ghcr.io".into(), "superiorsoft-llc/mirror/caddy".into()));
        assert_eq!(registry_of("localhost:5123/bos-test-b6/web"), ("http://localhost:5123".into(), "bos-test-b6/web".into()));
        assert_eq!(registry_of("127.0.0.1:5000/a"), ("http://127.0.0.1:5000".into(), "a".into()));
        assert_eq!(registry_of("registry.example.test:5000/a/b"), ("https://registry.example.test:5000".into(), "a/b".into()));
        assert_eq!(registry_of("postgres"), ("https://registry-1.docker.io".into(), "library/postgres".into()));
        assert_eq!(registry_of("someone/app"), ("https://registry-1.docker.io".into(), "someone/app".into()));
    }

    #[test]
    fn an_unreachable_registry_is_a_refusal() {
        // Port 9 on loopback: nothing listens, the connection is refused at once.
        let img = ImageRef { repository: "127.0.0.1:9/x".into(), digest: format!("sha256:{}", "a".repeat(64)) };
        assert_eq!(CosignVerifier.verify(&img, "-----BEGIN PUBLIC KEY-----\n-----END PUBLIC KEY-----\n"), Err(Refusal::ImageSignature));
    }
}
