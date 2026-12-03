//! CM-C2: key-based cosign signature verifier.
//!
//! cosign stores a signature for image digest `sha256:<hex>` in the same repository under the tag
//! `sha256-<hex>.sig`. That tag's manifest has one layer per signature. The layer blob is the
//! "simple signing" JSON payload; the base64 DER ECDSA P-256 signature over those exact bytes sits in the
//! layer annotation `dev.cosignproject.cosign/signature`.
//!
//! [`verify_signature_manifest`] is pure (the blob store is a closure); [`verify_image`] fetches from a
//! plain-HTTP registry v2 (the local `registry:2` of the tests).

use base64::{engine::general_purpose::STANDARD, Engine};
use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const SIG_ANNOTATION: &str = "dev.cosignproject.cosign/signature";
pub const PAYLOAD_TYPE: &str = "application/vnd.dev.cosign.simplesigning.v1+json";
const PAYLOAD_KIND: &str = "cosign container image signature";

#[derive(Debug, PartialEq, Eq)]
pub enum VerifyError {
    BadKey(String),
    BadDigest(String),
    BadManifest(String),
    /// No signature layer exists (unsigned image).
    NoSignatures,
    /// Signatures exist but none verified; one reason per layer.
    Rejected(Vec<String>),
    Fetch(String),
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for VerifyError {}

/// `sha256:<hex>` -> `sha256-<hex>.sig`.
pub fn sig_tag(digest: &str) -> Result<String, VerifyError> {
    let hex = digest.strip_prefix("sha256:").filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    hex.map(|h| format!("sha256-{}.sig", h.to_ascii_lowercase())).ok_or_else(|| VerifyError::BadDigest(digest.into()))
}

fn sha256_ref(bytes: &[u8]) -> String {
    format!("sha256:{}", Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// Checks one layer: blob hash, signature over the blob, and that the payload names `image_digest`.
fn check_layer(layer: &Value, blob: &[u8], key: &VerifyingKey, image_digest: &str) -> Result<(), String> {
    let want = layer["digest"].as_str().ok_or("layer has no digest")?;
    if sha256_ref(blob) != want {
        return Err("payload blob does not match its layer digest".into());
    }
    let sig_b64 = layer["annotations"][SIG_ANNOTATION].as_str().ok_or("layer has no signature annotation")?;
    let der = STANDARD.decode(sig_b64).map_err(|e| format!("signature is not base64: {e}"))?;
    let sig = Signature::from_der(&der).map_err(|e| format!("signature is not DER ECDSA: {e}"))?;
    key.verify(blob, &sig).map_err(|_| "signature does not verify against the key".to_string())?;
    let payload: Value = serde_json::from_slice(blob).map_err(|e| format!("payload is not JSON: {e}"))?;
    if payload["critical"]["type"] != PAYLOAD_KIND {
        return Err("payload type is not a cosign image signature".into());
    }
    if payload["critical"]["image"]["docker-manifest-digest"] != image_digest {
        return Err("payload signs a different image digest".into());
    }
    Ok(())
}

/// Verifies a `.sig` manifest. `blob(digest)` returns the bytes of a layer blob. Ok when at least one
/// signature layer verifies against `pubkey_pem` (a PEM `PUBLIC KEY`, as `cosign.pub`) for `image_digest`.
pub fn verify_signature_manifest(
    manifest: &[u8],
    blob: impl Fn(&str) -> Option<Vec<u8>>,
    pubkey_pem: &str,
    image_digest: &str,
) -> Result<(), VerifyError> {
    sig_tag(image_digest)?;
    let key = VerifyingKey::from_public_key_pem(pubkey_pem).map_err(|e| VerifyError::BadKey(e.to_string()))?;
    let m: Value = serde_json::from_slice(manifest).map_err(|e| VerifyError::BadManifest(e.to_string()))?;
    let layers: Vec<&Value> = m["layers"].as_array().ok_or_else(|| VerifyError::BadManifest("no layers".into()))?
        .iter().filter(|l| l["mediaType"] == PAYLOAD_TYPE).collect();
    if layers.is_empty() {
        return Err(VerifyError::NoSignatures);
    }
    let mut why = Vec::new();
    for l in layers {
        let r = match l["digest"].as_str().and_then(&blob) {
            Some(b) => check_layer(l, &b, &key, image_digest),
            None => Err("payload blob missing".into()),
        };
        match r {
            Ok(()) => return Ok(()),
            Err(e) => why.push(e),
        }
    }
    Err(VerifyError::Rejected(why))
}

/// Fetches `<repo>:sha256-<hex>.sig` from the plain-HTTP registry at `registry` (`host:port`) and verifies it.
pub fn verify_image(registry: &str, repo: &str, image_digest: &str, pubkey_pem: &str) -> Result<(), VerifyError> {
    verify_image_at(&format!("http://{registry}"), repo, image_digest, pubkey_pem)
}

/// The `key="value"` pairs of a `WWW-Authenticate: Bearer ...` header.
fn bearer_params(header: &str) -> Option<Vec<(String, String)>> {
    let rest = header.trim().strip_prefix("Bearer ").or_else(|| header.trim().strip_prefix("bearer "))?;
    let mut out = Vec::new();
    let mut s = rest;
    while let Some(eq) = s.find('=') {
        let k = s[..eq].trim().trim_start_matches(',').trim().to_string();
        let v = s[eq + 1..].trim_start();
        let (val, tail) = match v.strip_prefix('"') {
            Some(q) => {
                let end = q.find('"')?;
                (q[..end].to_string(), &q[end + 1..])
            }
            None => {
                let end = v.find(',').unwrap_or(v.len());
                (v[..end].to_string(), &v[end..])
            }
        };
        out.push((k, val));
        s = tail;
    }
    Some(out)
}

/// The anonymous pull token a registry's `401` challenge points at (ghcr.io, Docker Hub). `None`: no usable challenge.
fn anonymous_token(challenge: &str) -> Result<Option<String>, VerifyError> {
    let Some(params) = bearer_params(challenge) else { return Ok(None) };
    let get = |k: &str| params.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let Some(realm) = get("realm").filter(|r| r.starts_with("https://")) else { return Ok(None) };
    let mut req = ureq::get(&realm);
    for k in ["service", "scope"] {
        if let Some(v) = get(k) {
            req = req.query(k, &v);
        }
    }
    let text = req.call().map_err(|e| VerifyError::Fetch(format!("token: {e}")))?.into_string().map_err(|e| VerifyError::Fetch(format!("token: {e}")))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| VerifyError::Fetch(format!("token: {e}")))?;
    Ok(v["token"].as_str().or(v["access_token"].as_str()).map(str::to_string))
}

/// Fetches `<repo>:sha256-<hex>.sig` from the registry v2 API at `base` (`https://ghcr.io`, or `http://127.0.0.1:5000`
/// for a loopback test registry) and verifies it. A `401` with a Bearer challenge is answered with an anonymous pull
/// token (public images only; a private registry's credentials are not handled here).
pub fn verify_image_at(base: &str, repo: &str, image_digest: &str, pubkey_pem: &str) -> Result<(), VerifyError> {
    let tag = sig_tag(image_digest)?;
    let token: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    let get = |url: String, accept: &str| -> Result<Vec<u8>, VerifyError> {
        let call = |tok: Option<&str>| {
            let mut r = ureq::get(&url).set("Accept", accept);
            if let Some(t) = tok {
                r = r.set("Authorization", &format!("Bearer {t}"));
            }
            r.call()
        };
        let first = call(token.borrow().as_deref());
        let resp = match first {
            Err(ureq::Error::Status(401, r)) if token.borrow().is_none() => {
                let t = r.header("www-authenticate").map(anonymous_token).transpose()?.flatten().ok_or_else(|| VerifyError::Fetch("registry asks for credentials".into()))?;
                *token.borrow_mut() = Some(t.clone());
                call(Some(&t))
            }
            other => other,
        };
        let resp = resp.map_err(|e| match e {
            ureq::Error::Status(404, _) => VerifyError::NoSignatures,
            e => VerifyError::Fetch(e.to_string()),
        })?;
        let mut v = Vec::new();
        std::io::Read::read_to_end(&mut resp.into_reader(), &mut v).map_err(|e| VerifyError::Fetch(e.to_string()))?;
        Ok(v)
    };
    let base = base.trim_end_matches('/');
    let manifest = get(
        format!("{base}/v2/{repo}/manifests/{tag}"),
        "application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json",
    )?;
    let blob = |d: &str| get(format!("{base}/v2/{repo}/blobs/{d}"), "*/*").ok();
    verify_signature_manifest(&manifest, blob, pubkey_pem, image_digest)
}

#[cfg(test)]
mod tests {
    use super::bearer_params;

    #[test]
    fn bearer_challenge_parses() {
        let p = bearer_params(r#"Bearer realm="https://ghcr.io/token",service="ghcr.io",scope="repository:a/b:pull""#).unwrap();
        assert_eq!(p, [("realm".into(), "https://ghcr.io/token".into()), ("service".into(), "ghcr.io".into()), ("scope".into(), "repository:a/b:pull".into())]);
        assert!(bearer_params("Basic realm=\"x\"").is_none());
    }
}
