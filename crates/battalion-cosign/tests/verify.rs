//! Fixtures are real `cosign sign --key` output (see gen-fixtures.sh); throwaway keys, local registry:2.
use battalion_cosign::{sig_tag, verify_signature_manifest, VerifyError};

fn fx(n: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
fn s(n: &str) -> String {
    String::from_utf8(fx(n)).unwrap()
}
fn run(manifest: &[u8], payload: Vec<u8>, key: &str, digest: &str) -> Result<(), VerifyError> {
    verify_signature_manifest(manifest, |_| Some(payload.clone()), &s(key), digest)
}

#[test]
fn valid_signature_passes() {
    run(&fx("sig-manifest.json"), fx("payload.json"), "good.pub", &s("image-digest.txt")).unwrap();
}

#[test]
fn tampered_digest_is_refused() {
    let other = format!("sha256:{}", "0".repeat(64));
    assert!(matches!(run(&fx("sig-manifest.json"), fx("payload.json"), "good.pub", &other), Err(VerifyError::Rejected(_))));
}

#[test]
fn wrong_key_is_refused() {
    assert!(matches!(run(&fx("sig-manifest.json"), fx("payload.json"), "other.pub", &s("image-digest.txt")), Err(VerifyError::Rejected(_))));
}

#[test]
fn tampered_payload_is_refused() {
    let mut p = fx("payload.json");
    let i = p.iter().position(|b| *b == b'c').unwrap();
    p[i] = b'd';
    assert!(matches!(run(&fx("sig-manifest.json"), p, "good.pub", &s("image-digest.txt")), Err(VerifyError::Rejected(_))));
}

#[test]
fn tampered_payload_with_fixed_layer_digest_still_fails_signature() {
    // An attacker who also rewrites the manifest's layer digest gets past the hash check but not the signature.
    use sha2::{Digest, Sha256};
    let digest = s("image-digest.txt");
    let p = String::from_utf8(fx("payload.json")).unwrap().replace(&digest, &format!("sha256:{}", "1".repeat(64))).into_bytes();
    let h = format!("sha256:{:x}", Sha256::digest(&p));
    let mut m: serde_json::Value = serde_json::from_slice(&fx("sig-manifest.json")).unwrap();
    m["layers"][0]["digest"] = h.into();
    let r = run(&serde_json::to_vec(&m).unwrap(), p, "good.pub", &format!("sha256:{}", "1".repeat(64)));
    assert!(matches!(&r, Err(VerifyError::Rejected(w)) if w[0].contains("signature does not verify")), "{r:?}");
}

#[test]
fn unsigned_and_bad_inputs() {
    assert_eq!(run(br#"{"layers":[]}"#, vec![], "good.pub", &s("image-digest.txt")), Err(VerifyError::NoSignatures));
    assert!(matches!(run(&fx("sig-manifest.json"), fx("payload.json"), "good.pub", "latest"), Err(VerifyError::BadDigest(_))));
    let r = verify_signature_manifest(&fx("sig-manifest.json"), |_| None, "junk", &s("image-digest.txt"));
    assert!(matches!(r, Err(VerifyError::BadKey(_))));
}

#[test]
fn tag_convention() {
    assert_eq!(sig_tag(&format!("sha256:{}", "ab".repeat(32))).unwrap(), format!("sha256-{}.sig", "ab".repeat(32)));
}
