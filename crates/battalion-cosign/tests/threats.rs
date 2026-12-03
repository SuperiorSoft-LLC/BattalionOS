// SPDX-License-Identifier: MPL-2.0
//! CM-SEC1: CLOUD-MANAGER 4.9 row T5 (compromised registry or ghcr account, network attacker on the pull) beyond the
//! fixture tests in `tests/verify.rs`: a signer made here (a fixed throwaway P-256 key) signs payloads an attacker could
//! obtain legitimately, and the verifier must still refuse them for the image being checked.

use base64::{engine::general_purpose::STANDARD, Engine};
use battalion_cosign::{verify_signature_manifest, VerifyError, PAYLOAD_TYPE, SIG_ANNOTATION};
use p256::ecdsa::{signature::Signer, Signature, SigningKey};
use p256::pkcs8::{EncodePublicKey, LineEnding};
use sha2::{Digest, Sha256};

fn key() -> SigningKey {
    SigningKey::from_slice(&[7u8; 32]).unwrap()
}

fn pem(k: &SigningKey) -> String {
    k.verifying_key().to_public_key_pem(LineEnding::LF).unwrap()
}

fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

fn payload(kind: &str, image_digest: &str) -> Vec<u8> {
    serde_json::json!({"critical": {"identity": {"docker-reference": "ghcr.io/x/web"}, "image": {"docker-manifest-digest": image_digest}, "type": kind}, "optional": null})
        .to_string()
        .into_bytes()
}

/// A signature manifest with one simple-signing layer per (payload, signer) pair; returns it and the blob store.
fn manifest(layers: &[(Vec<u8>, &SigningKey)]) -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
    let mut ls = Vec::new();
    let mut blobs = Vec::new();
    for (p, k) in layers {
        let d = format!("sha256:{:x}", Sha256::digest(p));
        let sig: Signature = k.sign(p);
        ls.push(serde_json::json!({"mediaType": PAYLOAD_TYPE, "digest": d, "size": p.len(), "annotations": {SIG_ANNOTATION: STANDARD.encode(sig.to_der().as_bytes())}}));
        blobs.push((d, p.clone()));
    }
    (serde_json::to_vec(&serde_json::json!({"schemaVersion": 2, "layers": ls})).unwrap(), blobs)
}

fn verify(m: &[u8], blobs: &[(String, Vec<u8>)], pubkey: &str, image: &str) -> Result<(), VerifyError> {
    verify_signature_manifest(m, |d| blobs.iter().find(|(k, _)| k == d).map(|(_, b)| b.clone()), pubkey, image)
}

const KIND: &str = "cosign container image signature";

#[test]
fn t5_baseline_the_publishers_signature_passes() {
    let k = key();
    let (m, b) = manifest(&[(payload(KIND, &digest('a')), &k)]);
    verify(&m, &b, &pem(&k), &digest('a')).unwrap();
}

#[test]
fn t5_a_real_signature_for_another_image_is_refused() {
    // The registry attacker serves image B's (genuine) signature under image A's tag.
    let k = key();
    let (m, b) = manifest(&[(payload(KIND, &digest('b')), &k)]);
    assert!(matches!(verify(&m, &b, &pem(&k), &digest('a')), Err(VerifyError::Rejected(_))));
}

#[test]
fn t5_a_signed_payload_of_another_kind_is_refused() {
    let k = key();
    let (m, b) = manifest(&[(payload("cosign attestation", &digest('a')), &k)]);
    assert!(matches!(verify(&m, &b, &pem(&k), &digest('a')), Err(VerifyError::Rejected(_))));
}

#[test]
fn t5_a_signature_by_any_other_key_is_refused() {
    let k = key();
    let attacker = SigningKey::from_slice(&[9u8; 32]).unwrap();
    let (m, b) = manifest(&[(payload(KIND, &digest('a')), &attacker)]);
    assert!(matches!(verify(&m, &b, &pem(&k), &digest('a')), Err(VerifyError::Rejected(_))));
}

#[test]
fn t5_one_good_layer_among_bad_ones_is_enough_and_bad_ones_never_are() {
    let k = key();
    let attacker = SigningKey::from_slice(&[9u8; 32]).unwrap();
    let (m, b) = manifest(&[(payload(KIND, &digest('a')), &attacker), (payload(KIND, &digest('b')), &k)]);
    match verify(&m, &b, &pem(&k), &digest('a')) {
        Err(VerifyError::Rejected(why)) => assert_eq!(why.len(), 2),
        r => panic!("{r:?}"),
    }
    let (m, b) = manifest(&[(payload(KIND, &digest('b')), &attacker), (payload(KIND, &digest('a')), &k)]);
    verify(&m, &b, &pem(&k), &digest('a')).unwrap();
}

#[test]
fn t5_layers_of_another_media_type_are_not_signatures() {
    let k = key();
    let (m, b) = manifest(&[(payload(KIND, &digest('a')), &k)]);
    let mut v: serde_json::Value = serde_json::from_slice(&m).unwrap();
    v["layers"][0]["mediaType"] = "application/octet-stream".into();
    assert_eq!(verify(&serde_json::to_vec(&v).unwrap(), &b, &pem(&k), &digest('a')), Err(VerifyError::NoSignatures));
}

#[test]
fn t5_a_blob_that_is_not_the_layer_is_refused_before_the_signature() {
    let k = key();
    let (m, _) = manifest(&[(payload(KIND, &digest('a')), &k)]);
    let v: serde_json::Value = serde_json::from_slice(&m).unwrap();
    let d = v["layers"][0]["digest"].as_str().unwrap().to_string();
    let swapped = vec![(d, payload(KIND, &digest('a')).into_iter().chain(*b" ").collect())];
    match verify(&m, &swapped, &pem(&k), &digest('a')) {
        Err(VerifyError::Rejected(why)) => assert!(why[0].contains("layer digest"), "{why:?}"),
        r => panic!("{r:?}"),
    }
}

#[test]
fn t5_a_digest_has_one_spelling() {
    // Upper-case hex names the same bytes but is not the spelling the payload signs; it fails closed.
    let k = key();
    let (m, b) = manifest(&[(payload(KIND, &format!("sha256:{}", "ab".repeat(32))), &k)]);
    assert!(verify(&m, &b, &pem(&k), &format!("sha256:{}", "AB".repeat(32))).is_err());
    assert!(matches!(verify(&m, &b, &pem(&k), "sha512:ab"), Err(VerifyError::BadDigest(_))));
}
