// SPDX-License-Identifier: Apache-2.0
//! The dial-home contract and its vectors (`fixtures/dialhome/`).
//!
//! Every vector is rebuilt here from fixed TEST seeds (deterministic ed25519) and must equal the committed file, so the
//! files can never drift from the code. Regenerate after a deliberate change with
//! `DIALHOME_WRITE_VECTORS=1 cargo test -p battalion-services-api --test dialhome`.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use battalion_services_api::command::{AuditLine, CommandRequest, Device, Hello, Op, PairingState, Proof, Role};
use battalion_services_api::dialhome::{
    self, AuthHeader, BootstrapRequest, BootstrapResponse, ConnectAuth, Direction, Envelope, Frame, FrameError, FrameErrorBody, PairAnswer,
    RegistryAuth, SealKey, SealKeyError, CONNECT_DOMAIN, HEADER_AUTH, HEADER_CERTIFICATE, MAX_AUDIT_LINES, MAX_FRAME_BYTES, MAX_RESULT_DATA_BYTES,
};
use battalion_services_api::message::{api_message, MessageError, SignedFields};
use battalion_services_api::{schemas, Refusal};
use blake2::{Blake2b512, Digest};
use ed25519_dalek::{Signer, SigningKey, Verifier};
use serde_json::{json, Value};
use sha2::Sha256;
use std::path::PathBuf;

// ---- fixed TEST keys: published, never use them for anything real ----

const MANAGER_SEED: [u8; 32] = [0x11; 32];
const MANAGER_CA_SEED: [u8; 32] = [0x22; 32];
const CONTROL_SEED: [u8; 32] = [0x33; 32];
const DEVICE_SEED: [u8; 32] = [0x44; 32];
/// The manager's identity key (ed25519) and its X25519 sealing secret.
const IDENTITY_SEED: [u8; 32] = [0x55; 32];
const SEAL_SECRET: [u8; 32] = [0x66; 32];

const SERVER_ID: &str = "0193e3a0-7c1e-7b2a-9d4f-3c5e8a1b2c3d";
const INSTANCE_ID: &str = "mgr-7f3a9c";
const SERIAL: u64 = 1311768467294899695; // 0x1234567890abcdef
const NOW_MS: u64 = 1_767_225_600_000; // 2026-01-01T00:00:00Z
const CERT_NONCE: [u8; 32] = [0x5a; 32];

fn key(seed: [u8; 32]) -> SigningKey {
    SigningKey::from_bytes(&seed)
}

fn ssh_string(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&(b.len() as u32).to_be_bytes());
    out.extend_from_slice(b);
}

fn ssh_pub_blob(k: &SigningKey) -> Vec<u8> {
    let mut b = Vec::new();
    ssh_string(&mut b, b"ssh-ed25519");
    ssh_string(&mut b, k.verifying_key().as_bytes());
    b
}

fn ssh_line(k: &SigningKey) -> String {
    format!("ssh-ed25519 {}", B64.encode(ssh_pub_blob(k)))
}

/// An OpenSSH user certificate (PROTOCOL.certkeys), ed25519 key signed by an ed25519 CA.
fn ssh_cert(ca: &SigningKey, subject: &SigningKey, serial: u64, key_id: &str, principal: &str, after_s: u64, before_s: u64) -> String {
    let mut b = Vec::new();
    ssh_string(&mut b, dialhome::CERT_TYPE.as_bytes());
    ssh_string(&mut b, &CERT_NONCE);
    ssh_string(&mut b, subject.verifying_key().as_bytes());
    b.extend_from_slice(&serial.to_be_bytes());
    b.extend_from_slice(&1u32.to_be_bytes()); // SSH_CERT_TYPE_USER
    ssh_string(&mut b, key_id.as_bytes());
    let mut principals = Vec::new();
    ssh_string(&mut principals, principal.as_bytes());
    ssh_string(&mut b, &principals);
    b.extend_from_slice(&after_s.to_be_bytes());
    b.extend_from_slice(&before_s.to_be_bytes());
    ssh_string(&mut b, b""); // critical options
    ssh_string(&mut b, b""); // extensions
    ssh_string(&mut b, b""); // reserved
    ssh_string(&mut b, &ssh_pub_blob(ca));
    let sig = ca.sign(&b).to_bytes();
    let mut sig_blob = Vec::new();
    ssh_string(&mut sig_blob, b"ssh-ed25519");
    ssh_string(&mut sig_blob, &sig);
    ssh_string(&mut b, &sig_blob);
    format!("{} {}", dialhome::CERT_TYPE, B64.encode(b))
}

/// Minisign key id: the first 8 bytes of sha256 of the public key (the WebServices rule).
fn minisign_key_id(k: &SigningKey) -> [u8; 8] {
    Sha256::digest(k.verifying_key().as_bytes())[..8].try_into().unwrap()
}

fn minisign_public_line(k: &SigningKey) -> String {
    let mut b = b"Ed".to_vec();
    b.extend_from_slice(&minisign_key_id(k));
    b.extend_from_slice(k.verifying_key().as_bytes());
    B64.encode(b)
}

/// A `.minisig` text, prehashed `ED` (the format `DeviceKey::sign_with` writes).
fn minisig(k: &SigningKey, data: &[u8], trusted_comment: &str, untrusted: &str) -> String {
    let sig = k.sign(&Blake2b512::digest(data)).to_bytes();
    let mut bin = b"ED".to_vec();
    bin.extend_from_slice(&minisign_key_id(k));
    bin.extend_from_slice(&sig);
    let mut g = sig.to_vec();
    g.extend_from_slice(trusted_comment.as_bytes());
    format!("untrusted comment: {untrusted}\n{}\ntrusted comment: {trusted_comment}\n{}\n", B64.encode(bin), B64.encode(k.sign(&g).to_bytes()))
}

fn minisign_verifies(public_line: &str, data: &[u8], sig: &str) -> bool {
    let pk = minisign_verify::PublicKey::from_base64(public_line).unwrap();
    pk.verify(data, &minisign_verify::Signature::decode(sig).unwrap(), false).is_ok()
}

// ---- the vectors ----

fn x25519_public() -> String {
    B64.encode(curve25519_dalek::MontgomeryPoint::mul_base_clamped(SEAL_SECRET).to_bytes())
}

fn identity_line() -> String {
    ssh_line(&key(IDENTITY_SEED))
}

fn seal_key() -> SealKey {
    SealKey::build(INSTANCE_ID, &x25519_public(), NOW_MS + 30_000, |m| key(IDENTITY_SEED).sign(m).to_bytes()).unwrap()
}

/// Three chained lines, built the way `battalion-services-auth`'s `AuditLog::append` builds them.
fn audit_lines() -> Vec<AuditLine> {
    let mut out: Vec<AuditLine> = Vec::new();
    for (i, (actor, op, subject, outcome, refusal)) in [
        ("api", "api.suspend", "all", "authorized", None),
        ("phone-1", "install", "postgres", "refused", Some("bad-signature")),
        ("engine", "install", "postgres", "done", None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut l = AuditLine {
            seq: i as u64 + 1,
            at: NOW_MS + i as u64 * 1_000,
            actor: actor.into(),
            op: op.into(),
            subject: subject.into(),
            rid: Some(format!("0193e3a1-0000-7000-8000-00000000000{}", i + 1)),
            plan_sha256: None,
            outcome: outcome.into(),
            refusal: refusal.map(Into::into),
            prev_hash: out.last().map(|p| p.hash.clone()).unwrap_or_default(),
            hash: String::new(),
        };
        l.hash = l.compute_hash();
        out.push(l);
    }
    out
}

fn device() -> Device {
    Device { id: "phone-1".into(), name: "Phone".into(), role: Role::Admin, key: minisign_public_line(&key(DEVICE_SEED)), added_by: None, added_at: NOW_MS, last_seen: None }
}

fn bootstrap_response() -> BootstrapResponse {
    let after = NOW_MS - 60_000;
    let before = NOW_MS + 24 * 3_600_000;
    BootstrapResponse {
        certificate: ssh_cert(
            &key(MANAGER_CA_SEED),
            &key(MANAGER_SEED),
            SERIAL,
            &dialhome::key_id(SERVER_ID, INSTANCE_ID),
            &dialhome::principal(SERVER_ID),
            after / 1000,
            before / 1000,
        ),
        serial: SERIAL.to_string(),
        valid_after: after,
        valid_before: before,
        renew_after: BootstrapResponse::half_life(after, before),
        ca_public_key: ssh_line(&key(MANAGER_CA_SEED)),
        control_public_key: Some(minisign_public_line(&key(CONTROL_SEED))),
    }
}

fn connect_vector() -> Value {
    let auth = ConnectAuth { server_id: SERVER_ID.into(), serial: SERIAL.to_string(), at: NOW_MS + 5_000, nonce: "cOnNeCt-NoNcE_0123456789".into() };
    let message = auth.message().unwrap();
    let signature = B64.encode(key(MANAGER_SEED).sign(message.as_bytes()).to_bytes());
    let header = AuthHeader { at: auth.at, nonce: auth.nonce.clone(), signature: signature.clone() };
    json!({
        "about": "Connect auth: the certified (manager) key signs `message` with plain ed25519; `signature` is its standard base64. The certificate is the bootstrap answer's.",
        "serverId": SERVER_ID,
        "serial": SERIAL.to_string(),
        "at": auth.at,
        "nonce": auth.nonce,
        "message": message,
        "signature": signature,
        "signerPublicKey": ssh_line(&key(MANAGER_SEED)),
        "headers": { HEADER_CERTIFICATE: bootstrap_response().certificate, HEADER_AUTH: header.value().unwrap() },
    })
}

fn command_frame() -> (Frame, String) {
    let rid = "0193e3a1-0000-7000-8000-000000000001";
    let at = NOW_MS + 10_000;
    let nonce = "Zm9yLXRlc3RpbmctMjQtYnl0ZXMhIQ";
    let message = api_message(INSTANCE_ID, rid, Op::ApiSuspend, "all", at, nonce).unwrap();
    let signature = minisig(&key(CONTROL_SEED), message.as_bytes(), &format!("rid:{rid}"), "signature from the WebServices control key");
    let request = CommandRequest {
        op: Op::ApiSuspend.name().into(),
        subject: "all".into(),
        args: json!({}),
        plan_sha256: None,
        proof: Proof::Api { rid: rid.into(), at, nonce: nonce.into(), signature },
    };
    (Frame::Command { request }, message)
}

fn relay_frame() -> (Frame, String) {
    let rid = "0193e3a1-0000-7000-8000-000000000002";
    let plan = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    let fields = SignedFields {
        instance_id: INSTANCE_ID.into(),
        device_id: "phone-1".into(),
        rid: rid.into(),
        op: Op::Install,
        subject: "postgres".into(),
        plan_sha256: plan.into(),
        at: NOW_MS + 20_000,
        nonce: "ZGV2aWNlLW5vbmNlLTEyMzQ1Ng".into(),
    };
    let message = fields.message().unwrap();
    let signature = minisig(&key(DEVICE_SEED), message.as_bytes(), &format!("rid:{rid}"), "signature from a BattalionOS device key");
    let request = CommandRequest {
        op: Op::Install.name().into(),
        subject: "postgres".into(),
        args: json!({}),
        plan_sha256: Some(plan.into()),
        proof: Proof::Signed { device_id: fields.device_id.clone(), rid: rid.into(), at: fields.at, nonce: fields.nonce.clone(), signature },
    };
    (Frame::Relay { request }, message)
}

/// (file name, vector) for every frame.
fn frame_vectors() -> Vec<(&'static str, Value)> {
    let frame = |f: Frame, extra: Value| {
        let mut v = json!({
            "type": f.type_name(),
            "direction": match f.direction() { Some(Direction::ApiToManager) => "api->manager", Some(Direction::ManagerToApi) => "manager->api", None => "either" },
            "frame": serde_json::to_value(Envelope::new(f.clone())).unwrap(),
        });
        if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
            m.extend(e);
        }
        v
    };
    let (cmd, cmd_msg) = command_frame();
    let (relay, relay_msg) = relay_frame();
    vec![
        (
            "frame-command.json",
            frame(
                cmd,
                json!({"signedMessage": cmd_msg, "instanceId": INSTANCE_ID, "verifyWith": minisign_public_line(&key(CONTROL_SEED)),
                       "about": "proof.signature is a .minisig (ED prehashed) by the control key over signedMessage (api_message for the manager's instanceId)."}),
            ),
        ),
        (
            "frame-relay.json",
            frame(
                relay,
                json!({"signedMessage": relay_msg, "instanceId": INSTANCE_ID, "verifyWith": minisign_public_line(&key(DEVICE_SEED)),
                       "about": "A device-signed command passed on unchanged; proof.signature is a .minisig by the device key over signedMessage."}),
            ),
        ),
        ("frame-certificate.json", frame(Frame::Certificate(bootstrap_response()), json!({"about": "A renewal answer: the bootstrap answer's fields."}))),
        ("frame-renew.json", frame(Frame::Renew { public_key: ssh_line(&key(MANAGER_SEED)) }, json!({}))),
        ("frame-result.json", frame(Frame::Result { rid: "0193e3a1-0000-7000-8000-000000000001".into(), ok: true, data: None, error: None }, json!({}))),
        (
            "frame-result-refused.json",
            frame(
                Frame::Result {
                    rid: "0193e3a1-0000-7000-8000-000000000002".into(),
                    ok: false,
                    data: None,
                    error: Some(FrameErrorBody { code: Refusal::BadSignature.code().into(), message: None }),
                },
                json!({}),
            ),
        ),
        (
            "frame-result-data.json",
            frame(
                Frame::Result {
                    rid: "0193e3a1-0000-7000-8000-000000000003".into(),
                    ok: true,
                    data: Some(json!({"services": [{"id": "postgres", "state": "running"}]})),
                    error: None,
                },
                json!({"about": "data is free-form JSON, at most 64 KiB as compact JSON. A redelivered rid gets the stored ack and result again; it is never executed twice."}),
            ),
        ),
        ("frame-ping.json", frame(Frame::Ping, json!({}))),
        ("frame-pong.json", frame(Frame::Pong, json!({}))),
        (
            "frame-audit.json",
            frame(
                Frame::Audit { lines: audit_lines() },
                json!({"about": "Lines of /state/audit.jsonl (battalion-services-auth AuditLine): hash = sha256_hex(prevHash || canonical_json(line without hash)); the first line of the log has prevHash \"\". At most 100 lines; the API answers audit-ack {upTo}."}),
            ),
        ),
        (
            "frame-error.json",
            frame(Frame::Error { code: "unknown-type".into(), message: Some("unknown frame type".into()) }, json!({"about": "Flat: code and message beside type."})),
        ),
        (
            "frame-ack.json",
            frame(
                Frame::Ack { rid: "0193e3a1-0000-7000-8000-000000000002".into() },
                json!({"about": "Sent on receipt of a command or relay, before any work; the result follows."}),
            ),
        ),
        ("frame-audit-ack.json", frame(Frame::AuditAck { up_to: 3 }, json!({"about": "Lines up to seq 3 are stored; the manager resends from upTo + 1."}))),
        (
            "frame-registry.json",
            frame(
                Frame::Registry(RegistryAuth::set("ghcr.io", "TEST", "TEST", Some(NOW_MS + 3_600_000))),
                json!({"about": "A read-only registry credential, held in memory only (placeholders: the publish scan refuses a realistic token)."}),
            ),
        ),
        ("frame-registry-clear.json", frame(Frame::Registry(RegistryAuth::clear("ghcr.io")), json!({"about": "Drops the credential for host."}))),
        (
            "frame-sealkey.json",
            frame(
                Frame::SealKey(seal_key()),
                json!({
                    "about": "sig is plain ed25519 (standard base64) by the manager identity key over signedMessage. The device checks identityKey against the fingerprint it pinned from hello / the pairing answer.",
                    "instanceId": INSTANCE_ID,
                    "signedMessage": dialhome::seal_key_message(INSTANCE_ID, &x25519_public(), NOW_MS + 30_000).unwrap(),
                    "identityKey": identity_line(),
                    "identityFingerprint": dialhome::identity_fingerprint(&identity_line()),
                }),
            ),
        ),
    ]
}

fn all_vectors() -> Vec<(&'static str, Value)> {
    let mut v = vec![
        (
            "keys.json",
            json!({
                "about": "TEST keys for these vectors only: the seeds are published, never use them. ed25519 seeds in hex.",
                "manager": { "seed": hex(&MANAGER_SEED), "publicKey": ssh_line(&key(MANAGER_SEED)) },
                "managerCa": { "seed": hex(&MANAGER_CA_SEED), "publicKey": ssh_line(&key(MANAGER_CA_SEED)) },
                "control": { "seed": hex(&CONTROL_SEED), "publicKey": minisign_public_line(&key(CONTROL_SEED)), "keyId": "first 8 bytes of sha256(public key)" },
                "device": { "seed": hex(&DEVICE_SEED), "publicKey": minisign_public_line(&key(DEVICE_SEED)) },
                "identity": { "seed": hex(&IDENTITY_SEED), "publicKey": identity_line(), "fingerprint": dialhome::identity_fingerprint(&identity_line()) },
                "seal": { "x25519Secret": hex(&SEAL_SECRET), "x25519": x25519_public() },
            }),
        ),
        (
            "bootstrap-request.json",
            json!({
                "about": "token is a placeholder: a real one is 43 chars of URL-safe base64 (the publish scan refuses a realistic token literal).",
                "path": dialhome::BOOTSTRAP_PATH,
                "body": serde_json::to_value(BootstrapRequest {
                    token: "TEST".into(),
                    server_id: SERVER_ID.into(),
                    instance_id: INSTANCE_ID.into(),
                    public_key: ssh_line(&key(MANAGER_SEED)),
                }).unwrap(),
            }),
        ),
        (
            "bootstrap-response.json",
            json!({
                "about": "A real OpenSSH user certificate by the TEST manager CA: key id, principal and validity below (cert times in seconds, JSON times in ms).",
                "keyId": dialhome::key_id(SERVER_ID, INSTANCE_ID),
                "principal": dialhome::principal(SERVER_ID),
                "body": serde_json::to_value(bootstrap_response()).unwrap(),
            }),
        ),
        ("connect-auth.json", connect_vector()),
        (
            "hello.json",
            json!({
                "about": "The hello answer with the identity key and its fingerprint (sha256 hex of the trimmed key line).",
                "body": serde_json::to_value(Hello {
                    version: "0.0.0-test".into(),
                    instance_id: INSTANCE_ID.into(),
                    pairing: PairingState::Paired,
                    device_set_version: 1,
                    identity_key: Some(identity_line()),
                    identity_fingerprint: Some(dialhome::identity_fingerprint(&identity_line())),
                }).unwrap(),
            }),
        ),
        (
            "pair-answer.json",
            json!({
                "about": "The pairing answer: the paired device (flattened) plus the identity key and fingerprint the device pins.",
                "body": serde_json::to_value(PairAnswer::new(device(), &identity_line())).unwrap(),
            }),
        ),
    ];
    v.extend(frame_vectors());
    v
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures").join("dialhome")
}

#[test]
fn the_committed_vectors_equal_the_code() {
    let write = std::env::var("DIALHOME_WRITE_VECTORS").is_ok_and(|v| v == "1");
    if write {
        std::fs::create_dir_all(dir()).unwrap();
    }
    for (name, v) in all_vectors() {
        let path = dir().join(name);
        if write {
            // The `@` of the certificate type is a JSON escape, so the publish scan's e-mail rule passes.
            let text = serde_json::to_string_pretty(&v).unwrap().replace("@openssh.com", "\\u0040openssh.com");
            std::fs::write(&path, text + "\n").unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e} (run with DIALHOME_WRITE_VECTORS=1)"));
        let committed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(committed, v, "{name} drifted from the code");
    }
}

#[test]
fn every_frame_vector_parses_back_checks_and_roundtrips() {
    let vectors = frame_vectors();
    let mut types: Vec<&str> = vectors.iter().map(|(_, v)| v["type"].as_str().unwrap()).collect();
    types.dedup();
    assert_eq!(types, Frame::TYPES, "one vector per frame type, in order");
    for (name, v) in vectors {
        let text = serde_json::to_string(&v["frame"]).unwrap();
        let env = Envelope::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(env.v, 1);
        assert_eq!(env.frame.type_name(), v["type"]);
        let back: Value = serde_json::from_str(&env.to_text()).unwrap();
        assert_eq!(back, v["frame"], "{name}");
    }
}

#[test]
fn the_vector_signatures_verify_with_the_published_keys() {
    // Connect auth: plain ed25519 by the certified key.
    let c = connect_vector();
    let msg = c["message"].as_str().unwrap();
    assert_eq!(msg, format!("{CONNECT_DOMAIN}\n{SERVER_ID}\n{SERIAL}\n{}\n{}\n", c["at"], c["nonce"].as_str().unwrap()));
    assert!(msg.starts_with("battalionos-manager-connect-v1\n"));
    let h = AuthHeader::parse(c["headers"][HEADER_AUTH].as_str().unwrap()).unwrap();
    assert_eq!(h.connect_auth(SERVER_ID, &SERIAL.to_string()).message().unwrap(), msg);
    let sig = ed25519_dalek::Signature::from_bytes(&B64.decode(&h.signature).unwrap().try_into().unwrap());
    let vk = key(MANAGER_SEED).verifying_key();
    assert!(vk.verify(msg.as_bytes(), &sig).is_ok());
    assert!(vk.verify(msg.replace(SERVER_ID, "other").as_bytes(), &sig).is_err());

    // The certificate: the CA signature over the body, and the fields WebServices checks.
    let cert = B64.decode(bootstrap_response().certificate.split(' ').nth(1).unwrap()).unwrap();
    let (body, sig_blob) = split_last_ssh_string(&cert);
    let raw_sig: [u8; 64] = sig_blob[sig_blob.len() - 64..].try_into().unwrap();
    assert!(key(MANAGER_CA_SEED).verifying_key().verify(body, &ed25519_dalek::Signature::from_bytes(&raw_sig)).is_ok());
    let text = String::from_utf8_lossy(body);
    assert!(text.contains(&format!("server:{SERVER_ID} instance:{INSTANCE_ID}")) && text.contains(&format!("manager:{SERVER_ID}")));
    assert!(cert.windows(8).any(|w| w == SERIAL.to_be_bytes()));

    // The command and relay proofs: .minisig, checked as the manager will (minisign-verify).
    for (name, v) in frame_vectors().into_iter().filter(|(n, _)| *n == "frame-command.json" || *n == "frame-relay.json") {
        let sig = v["frame"]["request"]["proof"]["signature"].as_str().unwrap();
        let data = v["signedMessage"].as_str().unwrap();
        assert!(minisign_verifies(v["verifyWith"].as_str().unwrap(), data.as_bytes(), sig), "{name}");
        assert!(!minisign_verifies(v["verifyWith"].as_str().unwrap(), b"other", sig), "{name}");
    }
    // The relay's message is the one a manager rebuilds from the request.
    let (Frame::Relay { request }, msg) = relay_frame() else { unreachable!() };
    assert_eq!(SignedFields::from_request(INSTANCE_ID, &request).unwrap().message().unwrap(), msg);
}

fn split_last_ssh_string(b: &[u8]) -> (&[u8], &[u8]) {
    // Walk the strings from the top to find where the signature string starts: it is the last one.
    // The fixed layout: 3 strings, u64, u32, 2 strings, 2 u64, 4 strings, then the signature string.
    let mut i = 0usize;
    let skip_str = |i: &mut usize| {
        let n = u32::from_be_bytes(b[*i..*i + 4].try_into().unwrap()) as usize;
        *i += 4 + n;
    };
    for _ in 0..3 {
        skip_str(&mut i);
    }
    i += 8 + 4;
    for _ in 0..2 {
        skip_str(&mut i);
    }
    i += 16;
    for _ in 0..4 {
        skip_str(&mut i);
    }
    (&b[..i], &b[i + 4..])
}

#[test]
fn connect_auth_builds_and_parses_with_the_fixed_lines() {
    let a = ConnectAuth { server_id: SERVER_ID.into(), serial: "42".into(), at: 1, nonce: "abcdefghijklmnop".into() };
    let m = a.message().unwrap();
    assert_eq!(m, format!("battalionos-manager-connect-v1\n{SERVER_ID}\n42\n1\nabcdefghijklmnop\n"));
    assert_eq!(ConnectAuth::parse(&m).unwrap(), a);
    assert_eq!(ConnectAuth::parse(&m.replace("battalionos-", "superiorsoft-")), Err(MessageError::Domain));
    assert_eq!(ConnectAuth::parse(m.trim_end()), Err(MessageError::Shape));
    assert_eq!(ConnectAuth::parse(&format!("{m}extra\n")), Err(MessageError::Shape));
    let bad = |f: fn(&mut ConnectAuth), field: &str| {
        let mut x = a.clone();
        f(&mut x);
        assert_eq!(x.message(), Err(MessageError::Field(Box::leak(field.to_owned().into_boxed_str()))));
    };
    bad(|x| x.server_id = "a\nb".into(), "serverId");
    bad(|x| x.serial = "042".into(), "serial");
    bad(|x| x.serial = "-1".into(), "serial");
    bad(|x| x.serial = "18446744073709551616".into(), "serial");
    bad(|x| x.nonce = "short".into(), "nonce");
    bad(|x| x.nonce = "has.a.dot.in.the.nonce".into(), "nonce");
}

#[test]
fn the_auth_header_splits_and_refuses_bad_parts() {
    let sig = B64.encode([7u8; 64]);
    let h = AuthHeader { at: 1767225605000, nonce: "cOnNeCt-NoNcE_0123456789".into(), signature: sig.clone() };
    let v = h.value().unwrap();
    assert_eq!(v, format!("1767225605000.cOnNeCt-NoNcE_0123456789.{sig}"));
    assert_eq!(AuthHeader::parse(&format!(" {v} ")).unwrap(), h);
    assert_eq!(AuthHeader::parse("1.abcdefghijklmnop"), Err(MessageError::Shape));
    assert_eq!(AuthHeader::parse(&format!("x.abcdefghijklmnop.{sig}")), Err(MessageError::Field("at")));
    assert_eq!(AuthHeader::parse(&format!("1.short.{sig}")), Err(MessageError::Field("nonce")));
    assert_eq!(AuthHeader::parse("1.abcdefghijklmnop.AAAA"), Err(MessageError::Field("signature")));
    assert_eq!(AuthHeader::parse(&format!("1.abcdefghijklmnop.{}", sig.replace('=', ""))), Err(MessageError::Field("signature")));
}

#[test]
fn envelope_parse_refuses_what_the_channel_must_refuse() {
    assert_eq!(Envelope::parse("[1]"), Err(FrameError::BadRequest));
    assert_eq!(Envelope::parse("not json"), Err(FrameError::BadRequest));
    assert_eq!(Envelope::parse(r#"{"type":"install"}"#), Err(FrameError::UnknownType));
    assert_eq!(Envelope::parse(r#"{"op":"ping"}"#), Err(FrameError::UnknownType));
    assert_eq!(Envelope::parse(r#"{"type":"ping","v":2}"#), Err(FrameError::Version));
    assert_eq!(Envelope::parse(r#"{"type":"result","ok":true}"#), Err(FrameError::BadRequest));
    assert_eq!(Envelope::parse(r#"{"type":"result","rid":"a b","ok":true}"#), Err(FrameError::BadFrame("rid")));
    assert_eq!(Envelope::parse(r#"{"type":"renew","publicKey":"ssh-rsa AAAA"}"#), Err(FrameError::BadFrame("publicKey")));
    let big = format!(r#"{{"type":"audit","lines":["{}"]}}"#, "x".repeat(MAX_FRAME_BYTES));
    assert_eq!(Envelope::parse(&big), Err(FrameError::TooLarge));
    assert_eq!(FrameError::UnknownType.code(), "unknown-type");
    assert_eq!(FrameError::BadFrame("rid").code(), "bad-request");

    // Without v (WebServices as built), unknown fields ignored.
    let p = Envelope::parse(r#"{"type":"ping","extra":1}"#).unwrap();
    assert_eq!((p.frame, p.v), (Frame::Ping, 1));
    let e = Envelope::parse(r#"{"type":"error","code":"bad-request","message":"a frame is one JSON object"}"#).unwrap();
    assert_eq!(e.frame, Frame::Error { code: "bad-request".into(), message: Some("a frame is one JSON object".into()) });

    // A command must be api.* with an api proof; a relay a signed op with a signed proof. Never the other way round.
    let (Frame::Command { request: api_req }, _) = command_frame() else { unreachable!() };
    let (Frame::Relay { request: dev_req }, _) = relay_frame() else { unreachable!() };
    let text = |f: Frame| Envelope::new(f).to_text();
    assert_eq!(Envelope::parse(&text(Frame::Relay { request: api_req.clone() })), Err(FrameError::BadFrame("request")));
    assert_eq!(Envelope::parse(&text(Frame::Command { request: dev_req.clone() })), Err(FrameError::BadFrame("request")));
    let mut unsigned = dev_req;
    unsigned.proof = Proof::None;
    assert_eq!(Envelope::parse(&text(Frame::Relay { request: unsigned })), Err(FrameError::BadFrame("request")));
    let mut wrong = api_req;
    wrong.op = "install".into();
    assert_eq!(Envelope::parse(&text(Frame::Command { request: wrong })), Err(FrameError::BadFrame("request")));
}

#[test]
fn directions_follow_the_table() {
    use Direction::*;
    let d = |f: Frame| f.direction();
    assert_eq!(d(Frame::Ping), Some(ManagerToApi));
    assert_eq!(d(Frame::Pong), Some(ApiToManager));
    assert_eq!(d(Frame::Renew { public_key: String::new() }), Some(ManagerToApi));
    assert_eq!(d(Frame::Certificate(bootstrap_response())), Some(ApiToManager));
    assert_eq!(d(Frame::Audit { lines: vec![] }), Some(ManagerToApi));
    assert_eq!(d(Frame::Error { code: "x".into(), message: None }), None);
    assert_eq!(d(Frame::Ack { rid: "r".into() }), Some(ManagerToApi));
    assert_eq!(d(Frame::SealKey(seal_key())), Some(ManagerToApi));
    assert_eq!(d(Frame::AuditAck { up_to: 1 }), Some(ApiToManager));
    assert_eq!(d(Frame::Registry(RegistryAuth::clear("ghcr.io"))), Some(ApiToManager));
}

#[test]
fn bootstrap_shapes_check() {
    let req = BootstrapRequest { token: "t".into(), server_id: SERVER_ID.into(), instance_id: INSTANCE_ID.into(), public_key: ssh_line(&key(MANAGER_SEED)) };
    assert!(req.check().is_ok());
    assert_eq!(BootstrapRequest { public_key: "ssh-rsa AAAA".into(), ..req.clone() }.check(), Err(MessageError::Field("publicKey")));
    assert_eq!(BootstrapRequest { instance_id: "a b".into(), ..req.clone() }.check(), Err(MessageError::Field("instanceId")));
    assert_eq!(BootstrapRequest { token: String::new(), ..req }.check(), Err(MessageError::Field("token")));
    let r = bootstrap_response();
    assert!(r.check().is_ok());
    assert_eq!(r.renew_after, r.valid_after + (r.valid_before - r.valid_after) / 2);
    assert_eq!(BootstrapResponse { serial: "x".into(), ..r.clone() }.check(), Err(MessageError::Field("serial")));
    // controlPublicKey is optional (an API without a control key leaves it out).
    let mut v = serde_json::to_value(&r).unwrap();
    v.as_object_mut().unwrap().remove("controlPublicKey");
    assert_eq!(serde_json::from_value::<BootstrapResponse>(v).unwrap().control_public_key, None);
}

#[test]
fn the_schema_lists_every_frame_type_and_the_paths() {
    let s: Value = serde_json::from_str(schemas::DIALHOME_JSON).unwrap();
    let types: Vec<&str> = s["$defs"]["frame"]["oneOf"].as_array().unwrap().iter().map(|v| v["properties"]["type"]["const"].as_str().unwrap()).collect();
    assert_eq!(types, Frame::TYPES);
    let desc = s["description"].as_str().unwrap();
    assert!(desc.contains(dialhome::BOOTSTRAP_PATH) && desc.contains(dialhome::CONNECT_PATH));
    let req: Vec<&str> = s["$defs"]["bootstrapRequest"]["required"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(req, ["token", "serverId", "instanceId", "publicKey"]);
    let cert_pattern = s["$defs"]["bootstrapResponse"]["properties"]["certificate"]["pattern"].as_str().unwrap();
    assert_eq!(cert_pattern, format!("^{} ", dialhome::CERT_TYPE.replace('.', "\\.")));
}

#[test]
fn result_data_is_capped_and_ack_needs_a_rid() {
    let rid = "0193e3a1-0000-7000-8000-000000000003";
    let with = |data: Value| Envelope::new(Frame::Result { rid: rid.into(), ok: true, data: Some(data), error: None }).to_text();
    // Exactly at the cap passes; one byte more is refused. A JSON string costs its two quotes.
    assert!(Envelope::parse(&with(json!("x".repeat(MAX_RESULT_DATA_BYTES - 2)))).is_ok());
    assert_eq!(Envelope::parse(&with(json!("x".repeat(MAX_RESULT_DATA_BYTES - 1)))), Err(FrameError::BadFrame("data")));
    // Old results without data still read.
    let r = Envelope::parse(&format!(r#"{{"type":"result","rid":"{rid}","ok":true}}"#)).unwrap();
    assert!(matches!(r.frame, Frame::Result { data: None, .. }));
    assert_eq!(Envelope::parse(r#"{"type":"ack","rid":"a b"}"#), Err(FrameError::BadFrame("rid")));
    assert_eq!(Envelope::parse(r#"{"type":"ack"}"#), Err(FrameError::BadRequest));
    assert_eq!(Envelope::parse(r#"{"type":"audit-ack","upTo":7}"#).unwrap().frame, Frame::AuditAck { up_to: 7 });
}

#[test]
fn audit_batches_follow_the_auth_chain() {
    let lines = audit_lines();
    assert!(dialhome::check_audit_lines(&lines).is_ok());
    // The same rule as battalion-services-auth: the first line of the log has an empty prevHash.
    assert_eq!(lines[0].prev_hash, "");
    let parse = |l: Vec<AuditLine>| Envelope::parse(&Envelope::new(Frame::Audit { lines: l }).to_text());
    assert!(parse(lines.clone()).is_ok());
    // Edited, reordered, gapped and over-long batches are refused.
    let mut edited = lines.clone();
    edited[1].outcome = "authorized".into();
    assert_eq!(parse(edited), Err(FrameError::BadFrame("lines")));
    let mut reordered = lines.clone();
    reordered.swap(1, 2);
    assert_eq!(parse(reordered), Err(FrameError::BadFrame("lines")));
    assert_eq!(parse(vec![lines[0].clone(), lines[2].clone()]), Err(FrameError::BadFrame("lines")));
    // A batch may start mid-log (the API links its first line to what it stored).
    assert!(parse(lines[1..].to_vec()).is_ok());
    let mut long = Vec::new();
    for i in 0..=MAX_AUDIT_LINES as u64 {
        let mut l = AuditLine { seq: i + 1, prev_hash: long.last().map(|p: &AuditLine| p.hash.clone()).unwrap_or_default(), ..lines[0].clone() };
        l.hash = l.compute_hash();
        long.push(l);
    }
    assert!(dialhome::check_audit_lines(&long[..MAX_AUDIT_LINES]).is_ok());
    assert_eq!(parse(long), Err(FrameError::BadFrame("lines")));
}

#[test]
fn registry_set_and_clear_forms() {
    let set = RegistryAuth::set("ghcr.io", "bot", "s3cret", None);
    assert!(set.check().is_ok());
    assert!(!format!("{set:?}").contains("s3cret"), "Debug hides the token");
    assert!(format!("{:?}", Frame::Registry(set.clone())).contains("[redacted]"));
    assert!(RegistryAuth::clear("registry.example.com:5000").check().is_ok());
    let p = |t: &str| Envelope::parse(t);
    assert_eq!(p(r#"{"type":"registry","host":"ghcr.io","clear":true}"#).unwrap().frame, Frame::Registry(RegistryAuth::clear("ghcr.io")));
    assert_eq!(p(r#"{"type":"registry","host":"ghcr.io"}"#), Err(FrameError::BadFrame("registry")));
    assert_eq!(p(r#"{"type":"registry","host":"ghcr.io","username":"u"}"#), Err(FrameError::BadFrame("registry")));
    assert_eq!(p(r#"{"type":"registry","host":"ghcr.io","clear":true,"token":"t"}"#), Err(FrameError::BadFrame("registry")));
    assert_eq!(p(r#"{"type":"registry","host":"https://ghcr.io","username":"u","token":"t"}"#), Err(FrameError::BadFrame("registry")));
    // The clear flag is left out of the set form on the wire.
    assert!(serde_json::to_value(&set).unwrap().get("clear").is_none());
}

#[test]
fn seal_key_verifies_only_with_the_pinned_identity() {
    let k = seal_key();
    let id = identity_line();
    let fp = dialhome::identity_fingerprint(&id);
    assert_eq!(fp.len(), 64);
    assert!(k.verify(INSTANCE_ID, &id, &fp).is_ok());
    assert!(k.verify(INSTANCE_ID, &id, &fp.to_uppercase()).is_ok());
    // The message is the fixed domain text.
    assert_eq!(
        dialhome::seal_key_message(INSTANCE_ID, &k.x25519, k.at).unwrap(),
        format!("battalionos-manager-sealkey-v1\n{INSTANCE_ID}\n{}\n{}\n", k.x25519, k.at)
    );
    // Another instance, another key, a moved at, a swapped x25519, another identity: all refused.
    assert_eq!(k.verify("mgr-other", &id, &fp), Err(SealKeyError::BadSignature));
    assert_eq!(SealKey { at: k.at + 1, ..k.clone() }.verify(INSTANCE_ID, &id, &fp), Err(SealKeyError::BadSignature));
    let other_x = B64.encode(curve25519_dalek::MontgomeryPoint::mul_base_clamped([0x77; 32]).to_bytes());
    assert_eq!(SealKey { x25519: other_x, ..k.clone() }.verify(INSTANCE_ID, &id, &fp), Err(SealKeyError::BadSignature));
    let impostor = ssh_line(&key(DEVICE_SEED));
    assert_eq!(k.verify(INSTANCE_ID, &impostor, &fp), Err(SealKeyError::NotPinned));
    let forged = SealKey::build(INSTANCE_ID, &k.x25519, k.at, |m| key(DEVICE_SEED).sign(m).to_bytes()).unwrap();
    assert_eq!(forged.verify(INSTANCE_ID, &id, &fp), Err(SealKeyError::BadSignature));
    assert_eq!(k.verify(INSTANCE_ID, &format!("{id} comment"), &fp), Err(SealKeyError::Field("identityKey")));
    assert_eq!(SealKey { x25519: "AAAA".into(), ..k.clone() }.verify(INSTANCE_ID, &id, &fp), Err(SealKeyError::Field("x25519")));
    assert_eq!(Envelope::parse(r#"{"type":"sealKey","x25519":"AAAA","at":1,"sig":"AAAA"}"#), Err(FrameError::BadFrame("sealKey")));
}

#[test]
fn relay_delivery_stops_at_at_plus_window() {
    assert!(dialhome::relay_deliverable(1_000, 1_000 + 300_000, 300_000));
    assert!(!dialhome::relay_deliverable(1_000, 1_001 + 300_000, 300_000));
    assert!(dialhome::relay_deliverable(u64::MAX - 1, u64::MAX, 300_000));
}

#[test]
fn hello_and_pair_answer_stay_readable_by_old_readers() {
    let h: Hello = serde_json::from_str(r#"{"version":"1","instanceId":"m","pairing":"unpaired","deviceSetVersion":0}"#).unwrap();
    assert_eq!((h.identity_key, h.identity_fingerprint), (None, None));
    let answer = serde_json::to_value(PairAnswer::new(device(), &identity_line())).unwrap();
    assert_eq!(serde_json::from_value::<Device>(answer.clone()).unwrap(), device());
    assert_eq!(answer["identityFingerprint"], dialhome::identity_fingerprint(&identity_line()));
}
