//! CM-C2: key-based cosign signature verifier.
//!
//! cosign stores a signature for image digest `sha256:<hex>` in the same repository under the tag
//! `sha256-<hex>.sig`. That tag's manifest has one layer per signature. The layer blob is the
//! "simple signing" JSON payload; the base64 DER ECDSA P-256 signature over those exact bytes sits in the
//! layer annotation `dev.cosignproject.cosign/signature`.
//!
//! [`verify_signature_manifest`] is pure (the blob store is a closure); [`verify_image`] fetches from a registry v2
//! over https (plain http only for a loopback registry, the local `registry:2` of the tests), with bounded reads.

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

/// The bounds of [`verify_image_with`]. Each is a setting of the caller; the defaults are the cheap choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchLimits {
    /// The largest `.sig` manifest read.
    pub max_manifest_bytes: u64,
    /// The largest signature payload blob read (a simple-signing payload is well under 1 KiB).
    pub max_blob_bytes: u64,
    /// How many signature layers are tried (each costs a blob fetch).
    pub max_layers: usize,
    /// How long one request may take.
    pub timeout_ms: u64,
}

impl Default for FetchLimits {
    fn default() -> Self {
        FetchLimits { max_manifest_bytes: 4 << 20, max_blob_bytes: 64 << 10, max_layers: 16, timeout_ms: 30_000 }
    }
}

/// A registry `host[:port]`: a DNS name or IPv4 (`[A-Za-z0-9.-]`, no leading/trailing `.`/`-`), or `[ipv6]`; the port
/// is 1 to 5 digits. No scheme, userinfo, path, query or whitespace.
pub fn valid_registry(r: &str) -> bool {
    if r.is_empty() || r.len() > 255 {
        return false;
    }
    let (host, port) = if let Some(rest) = r.strip_prefix('[') {
        let Some((h, after)) = rest.split_once(']') else { return false };
        if h.is_empty() || !h.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return false;
        }
        match after {
            "" => (h, None),
            p => match p.strip_prefix(':') {
                Some(p) => (h, Some(p)),
                None => return false,
            },
        }
    } else {
        match r.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (r, None),
        }
    };
    let host_ok = r.starts_with('[')
        || (!host.is_empty()
            && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            && !host.starts_with(['.', '-'])
            && !host.ends_with(['.', '-'])
            && !host.contains(".."));
    let port_ok = port.is_none_or(|p| (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()));
    host_ok && port_ok
}

/// A repository path: `/`-separated components of the distribution grammar
/// `[a-z0-9]+((\.|_|__|-+)[a-z0-9]+)*`, at most 255 bytes. No `..`, empty component, upper case, `%`, `?` or `#`.
pub fn valid_repo(repo: &str) -> bool {
    fn component(c: &str) -> bool {
        let b = c.as_bytes();
        if b.is_empty() || !b[0].is_ascii_lowercase() && !b[0].is_ascii_digit() {
            return false;
        }
        if !(b[b.len() - 1].is_ascii_lowercase() || b[b.len() - 1].is_ascii_digit()) {
            return false;
        }
        if !b.iter().all(|&x| x.is_ascii_lowercase() || x.is_ascii_digit() || matches!(x, b'.' | b'_' | b'-')) {
            return false;
        }
        // Separators: one `.`, one or two `_`, any run of `-`; never mixed or doubled dots.
        !c.contains("..") && !c.contains("___") && !c.contains("._") && !c.contains("_.") && !c.contains(".-") && !c.contains("-.") && !c.contains("_-") && !c.contains("-_")
    }
    !repo.is_empty() && repo.len() <= 255 && repo.split('/').all(component)
}

fn loopback_host(registry: &str) -> bool {
    let host = if let Some(rest) = registry.strip_prefix('[') { rest.split(']').next().unwrap_or("") } else { registry.split(':').next().unwrap_or("") };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// The base url of `repo` on `registry`: `https://` always, except plain `http://` for a loopback registry (the local
/// `registry:2` of the tests). Both are validated first, so nothing the caller passed can reshape the url.
pub fn registry_base(registry: &str, repo: &str) -> Result<String, VerifyError> {
    if !valid_registry(registry) {
        return Err(VerifyError::Fetch(format!("'{registry}' is not a registry host[:port]")));
    }
    if !valid_repo(repo) {
        return Err(VerifyError::Fetch(format!("'{repo}' is not a repository name")));
    }
    let scheme = if loopback_host(registry) { "http" } else { "https" };
    Ok(format!("{scheme}://{registry}/v2/{repo}"))
}

/// [`verify_image_with`] with the default [`FetchLimits`].
pub fn verify_image(registry: &str, repo: &str, image_digest: &str, pubkey_pem: &str) -> Result<(), VerifyError> {
    verify_image_with(registry, repo, image_digest, pubkey_pem, &FetchLimits::default())
}

/// Fetches `<repo>:sha256-<hex>.sig` from `registry` (`host[:port]`; https, or http on loopback) and verifies it.
/// CM-SEC2: every read is bounded, the registry and repo are validated before they go into a url, and a layer digest
/// from the (untrusted) manifest is fetched only when it is a well-formed `sha256:<hex>`.
pub fn verify_image_with(registry: &str, repo: &str, image_digest: &str, pubkey_pem: &str, limits: &FetchLimits) -> Result<(), VerifyError> {
    let tag = sig_tag(image_digest)?;
    let base = registry_base(registry, repo)?;
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_millis(limits.timeout_ms)).build();
    let get = |url: String, accept: &str, max: u64| -> Result<Vec<u8>, VerifyError> {
        let resp = agent.get(&url).set("Accept", accept).call().map_err(|e| match e {
            ureq::Error::Status(404, _) => VerifyError::NoSignatures,
            e => VerifyError::Fetch(e.to_string()),
        })?;
        let mut v = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(resp.into_reader(), max + 1), &mut v).map_err(|e| VerifyError::Fetch(e.to_string()))?;
        if v.len() as u64 > max {
            return Err(VerifyError::Fetch(format!("{url}: over {max} bytes")));
        }
        Ok(v)
    };
    let manifest = get(
        format!("{base}/manifests/{tag}"),
        "application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json",
        limits.max_manifest_bytes,
    )?;
    let fetched = std::cell::Cell::new(0usize);
    let blob = |d: &str| {
        if sig_tag(d).is_err() || fetched.get() >= limits.max_layers {
            return None;
        }
        fetched.set(fetched.get() + 1);
        get(format!("{base}/blobs/{d}"), "*/*", limits.max_blob_bytes).ok()
    };
    verify_signature_manifest(&manifest, blob, pubkey_pem, image_digest)
}
