// SPDX-License-Identifier: MPL-2.0
//! CM-SEC1: the CLOUD-MANAGER 4.9 rows `DeviceSigned` enforces, as black-box tests through the public API with real
//! minisign signatures (throwaway `DeviceKey::generate()` keys, temp dirs only).
//!
//! - T3 (stolen phone): a member cannot touch the device set; a removed device loses its sessions and its signatures at once.
//! - T4 (compromised WebServices): without a control key the API can do nothing; with one, only the four `api.*` ops, and
//!   a control-key signature never authorizes a device op (or the reverse).
//! - T9 (replay): nonce, `instanceId`, `planSha256`; nonces survive a restart; one nonce space for every message kind;
//!   a signature of one domain never verifies as another.
//! - T10 (clock): outside the window is `expired`; `at` is inside the signature.
//! - Pairing (4.2): the code is spent by the first attempt, right or wrong.
//! - T14 / CM-SEC2: unauthenticated attempts are rate-limited per source, and the audit log gets one line per source and
//!   window once the budget is used, not one per request.

use battalion_host::armory::devicekey::DeviceKey;
use battalion_services_api::canonical::plan_sha256;
use battalion_services_api::command::{CommandRequest, Op, PairArgs, Proof, SessionArgs};
use battalion_services_api::message::{self, SignedFields};
use battalion_services_api::{Authorizer, Principal, Refusal};
use battalion_services_auth::{Clock, DeviceSigned, Settings};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MGR: &str = "mgr-1111";
const T0: u64 = 1_800_000_000_000;
const HOUR: u64 = 3_600_000;

struct C(AtomicU64);
impl Clock for C {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

static N: AtomicU64 = AtomicU64::new(0);
fn nonce() -> String {
    format!("cmsec1-nonce-{:012}", N.fetch_add(1, Ordering::SeqCst))
}

struct Rig {
    dir: tempfile::TempDir,
    clock: Arc<C>,
    auth: DeviceSigned,
    admin: DeviceKey,
}

impl Rig {
    fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(C(AtomicU64::new(T0)));
        let auth = DeviceSigned::open(dir.path(), MGR, Settings::default(), clock.clone()).unwrap();
        let admin = DeviceKey::generate().unwrap();
        auth.pin_admin(&admin.public_line(), "PC", Some("pc")).unwrap();
        Rig { dir, clock, auth, admin }
    }
    fn now(&self) -> u64 {
        self.clock.0.load(Ordering::SeqCst)
    }
    fn reopen(&self) -> DeviceSigned {
        DeviceSigned::open(self.dir.path(), MGR, Settings::default(), self.clock.clone()).unwrap()
    }
}

fn plan(tag: &str) -> String {
    plan_sha256(&json!({ "plan": tag }))
}

/// A signed request by `key` as `dev` for manager `mgr`.
#[allow(clippy::too_many_arguments)]
fn signed(mgr: &str, key: &DeviceKey, dev: &str, op: Op, subject: &str, args: Value, plan: &str, at: u64) -> (CommandRequest, Proof) {
    let f = SignedFields { instance_id: mgr.into(), device_id: dev.into(), rid: format!("rid-{}", N.load(Ordering::SeqCst)), op, subject: subject.into(), plan_sha256: plan.into(), at, nonce: nonce() };
    let sig = key.sign(f.message().unwrap().as_bytes(), message::DOMAIN);
    let proof = Proof::Signed { device_id: f.device_id.clone(), rid: f.rid.clone(), at, nonce: f.nonce.clone(), signature: sig };
    (CommandRequest { op: op.name().into(), subject: subject.into(), args, plan_sha256: Some(plan.into()), proof: proof.clone() }, proof)
}

fn install(r: &Rig, key: &DeviceKey, dev: &str, at: u64) -> (CommandRequest, Proof, String) {
    let p = plan("install starbase");
    let (c, pr) = signed(MGR, key, dev, Op::Install, "starbase", Value::Null, &p, at);
    let _ = r;
    (c, pr, p)
}

fn device_op(r: &Rig, key: &DeviceKey, dev: &str, op: Op, subject: &str, args: Value) -> (CommandRequest, Proof) {
    let probe = CommandRequest { op: op.name().into(), subject: subject.into(), args: args.clone(), plan_sha256: None, proof: Proof::None };
    // A change the plan step refuses is still signed over the plan the apply rebuilds (the device-set plan layout), to
    // prove the apply refuses it on its own.
    let p = r.auth.plan_devices(&probe).map(|(_, p)| p).unwrap_or_else(|_| {
        let set = r.auth.device_set();
        plan_sha256(&json!({"op": op.name(), "subject": subject, "args": args, "deviceSetVersion": set.version, "setHash": set.set_hash}))
    });
    signed(MGR, key, dev, op, subject, args, &p, r.now())
}

fn add(r: &Rig, id: &str, role: &str) -> DeviceKey {
    let k = DeviceKey::generate().unwrap();
    let (c, p) = device_op(r, &r.admin, "pc", Op::DevicesAdd, id, json!({"id": id, "name": id, "role": role, "key": k.public_line()}));
    r.auth.apply_devices(&c, &p).unwrap();
    k
}

fn session(r: &Rig, key: &DeviceKey, dev: &str) -> Result<String, Refusal> {
    let (at, n) = (r.now(), nonce());
    let sig = key.sign(message::session_message(MGR, dev, at, &n).unwrap().as_bytes(), message::SESSION_DOMAIN);
    r.auth.session(&SessionArgs { device_id: dev.into(), at, nonce: n, signature: sig }).map(|a| a.token)
}

fn by_session(r: &Rig, op: Op, token: &str) -> Result<Principal, Refusal> {
    let c = CommandRequest { op: op.name().into(), subject: "starbase".into(), args: Value::Null, plan_sha256: None, proof: Proof::Session { token: token.into() } };
    r.auth.authorize(&c, &c.proof, None)
}

// ---------------------------------------------------------------- T9 replay

#[test]
fn t9_a_signed_command_runs_once() {
    let r = Rig::new();
    let (c, p, h) = install(&r, &r.admin, "pc", r.now());
    assert!(r.auth.authorize(&c, &p, Some(&h)).is_ok());
    assert_eq!(r.auth.authorize(&c, &p, Some(&h)), Err(Refusal::Replayed));
}

#[test]
fn t9_nonces_survive_a_restart() {
    let r = Rig::new();
    let (c, p, h) = install(&r, &r.admin, "pc", r.now());
    r.auth.authorize(&c, &p, Some(&h)).unwrap();
    assert_eq!(r.reopen().authorize(&c, &p, Some(&h)), Err(Refusal::Replayed));
}

#[test]
fn t9_one_nonce_space_for_every_message_kind() {
    let r = Rig::new();
    // A session challenge's nonce, reused in a signed command, is a replay.
    let n = nonce();
    let at = r.now();
    let sig = r.admin.sign(message::session_message(MGR, "pc", at, &n).unwrap().as_bytes(), message::SESSION_DOMAIN);
    r.auth.session(&SessionArgs { device_id: "pc".into(), at, nonce: n.clone(), signature: sig }).unwrap();
    let h = plan("x");
    let f = SignedFields { instance_id: MGR.into(), device_id: "pc".into(), rid: "r".into(), op: Op::Install, subject: "starbase".into(), plan_sha256: h.clone(), at, nonce: n.clone() };
    let sig = r.admin.sign(f.message().unwrap().as_bytes(), message::DOMAIN);
    let p = Proof::Signed { device_id: "pc".into(), rid: "r".into(), at, nonce: n, signature: sig };
    let c = CommandRequest { op: "install".into(), subject: "starbase".into(), args: Value::Null, plan_sha256: Some(h.clone()), proof: p.clone() };
    assert_eq!(r.auth.authorize(&c, &p, Some(&h)), Err(Refusal::Replayed));
}

#[test]
fn t9_a_signature_for_another_manager_never_works_here() {
    let r = Rig::new();
    let h = plan("install starbase");
    let (c, p) = signed("mgr-other", &r.admin, "pc", Op::Install, "starbase", Value::Null, &h, r.now());
    // `authorize` rebuilds the text for THIS manager, so the signature cannot hold.
    assert_eq!(r.auth.authorize(&c, &p, Some(&h)), Err(Refusal::BadSignature));
    // The full-text path can tell which check failed.
    let f = SignedFields::from_request("mgr-other", &c).unwrap();
    let Proof::Signed { signature, .. } = &p else { unreachable!() };
    assert_eq!(r.auth.authorize_message(&f.message().unwrap(), signature, Some(&h)).map(|_| ()), Err(Refusal::WrongManager));
}

#[test]
fn t9_what_the_device_saw_is_what_runs() {
    let r = Rig::new();
    let (c, p, _) = install(&r, &r.admin, "pc", r.now());
    assert_eq!(r.auth.authorize(&c, &p, Some(&plan("install starbase with another image"))), Err(Refusal::PlanChanged));
    assert_eq!(r.auth.authorize(&c, &p, None), Err(Refusal::PlanChanged), "no fresh plan fails closed");
    // Editing the request's plan hash (or subject, or op) breaks the signature instead.
    let (mut c2, p2, h) = install(&r, &r.admin, "pc", r.now());
    c2.subject = "postgres".into();
    assert_eq!(r.auth.authorize(&c2, &p2, Some(&h)), Err(Refusal::BadSignature));
    let (mut c3, p3, _) = install(&r, &r.admin, "pc", r.now());
    let other = plan("other");
    c3.plan_sha256 = Some(other.clone());
    assert_eq!(r.auth.authorize(&c3, &p3, Some(&other)), Err(Refusal::BadSignature));
    let (mut c4, p4, h4) = install(&r, &r.admin, "pc", r.now());
    c4.op = "remove".into();
    assert_eq!(r.auth.authorize(&c4, &p4, Some(&h4)), Err(Refusal::BadSignature));
}

#[test]
fn t9_signature_domains_never_cross() {
    let r = Rig::new();
    let at = r.now();
    let n = nonce();
    let h = plan("install starbase");
    let f = SignedFields { instance_id: MGR.into(), device_id: "pc".into(), rid: "r".into(), op: Op::Install, subject: "starbase".into(), plan_sha256: h.clone(), at, nonce: n.clone() };
    // The same key signs a session text (and a pair text, and an api text); none of those signatures is a command.
    let wrong = [
        r.admin.sign(message::session_message(MGR, "pc", at, &n).unwrap().as_bytes(), message::SESSION_DOMAIN),
        r.admin.sign(message::pair_message(MGR, "ABCD-EFGH-JKMN-PQRS", "pc", at, &n).unwrap().as_bytes(), message::PAIR_DOMAIN),
        r.admin.sign(message::api_message(MGR, "r", Op::ApiStop, "starbase", at, &n).unwrap().as_bytes(), message::API_DOMAIN),
        r.admin.sign(message::rotate_message(MGR, "pc", &h, at).unwrap().as_bytes(), message::ROTATE_DOMAIN),
        // The command's own fields without the domain line, and with the domain only in the trusted comment.
        r.admin.sign(f.message().unwrap().trim_start_matches("battalionos-services-v1\n").as_bytes(), message::DOMAIN),
    ];
    for sig in wrong {
        let p = Proof::Signed { device_id: "pc".into(), rid: "r".into(), at, nonce: n.clone(), signature: sig };
        let c = CommandRequest { op: "install".into(), subject: "starbase".into(), args: Value::Null, plan_sha256: Some(h.clone()), proof: p.clone() };
        assert_eq!(r.auth.authorize(&c, &p, Some(&h)), Err(Refusal::BadSignature));
    }
    // And a command signature is not a session.
    let cmd_sig = r.admin.sign(f.message().unwrap().as_bytes(), message::DOMAIN);
    assert_eq!(r.auth.session(&SessionArgs { device_id: "pc".into(), at, nonce: n, signature: cmd_sig }).map(|_| ()), Err(Refusal::BadSignature));
}

#[test]
fn t9_a_device_cannot_sign_as_another() {
    let r = Rig::new();
    let _m = add(&r, "phone", "member");
    let mallory = DeviceKey::generate().unwrap();
    let (c, p, h) = install(&r, &mallory, "phone", r.now());
    assert_eq!(r.auth.authorize(&c, &p, Some(&h)), Err(Refusal::BadSignature));
    let (c, p, h) = install(&r, &mallory, "nobody", r.now());
    assert_eq!(r.auth.authorize(&c, &p, Some(&h)), Err(Refusal::UnknownDevice));
}

// ---------------------------------------------------------------- T10 clock

#[test]
fn t10_outside_the_window_is_expired_and_at_is_signed() {
    let r = Rig::new();
    for at in [r.now() + HOUR + 1, r.now() - HOUR - 1] {
        let (c, p, h) = install(&r, &r.admin, "pc", at);
        assert_eq!(r.auth.authorize(&c, &p, Some(&h)), Err(Refusal::Expired));
    }
    // Moving a stale request's `at` into the window breaks its signature.
    let (c, p, h) = install(&r, &r.admin, "pc", r.now() - 2 * HOUR);
    let Proof::Signed { device_id, rid, nonce, signature, .. } = p else { unreachable!() };
    let moved = Proof::Signed { device_id, rid, at: r.now(), nonce, signature };
    let c = CommandRequest { proof: moved.clone(), ..c };
    assert_eq!(r.auth.authorize(&c, &moved, Some(&h)), Err(Refusal::BadSignature));
}

// ---------------------------------------------------------------- T3 stolen phone

#[test]
fn t3_a_member_cannot_change_the_device_set() {
    let r = Rig::new();
    let phone = add(&r, "phone", "member");
    let k = DeviceKey::generate().unwrap();
    let (c, p) = device_op(&r, &phone, "phone", Op::DevicesAdd, "evil", json!({"id": "evil", "name": "evil", "role": "admin", "key": k.public_line()}));
    assert_eq!(r.auth.apply_devices(&c, &p).map(|_| ()), Err(Refusal::NotAllowed));
    let (c, p) = device_op(&r, &phone, "phone", Op::DevicesRole, "phone", json!({"role": "admin"}));
    assert_eq!(r.auth.apply_devices(&c, &p).map(|_| ()), Err(Refusal::NotAllowed), "no self-promotion");
    let (c, p) = device_op(&r, &phone, "phone", Op::DevicesRemove, "pc", Value::Null);
    assert_eq!(r.auth.apply_devices(&c, &p).map(|_| ()), Err(Refusal::NotAllowed));
    // Nor rotate another device's key.
    let (c, p) = device_op(&r, &phone, "phone", Op::DevicesRotate, "pc", json!({"id": "pc", "newKey": k.public_line(), "newKeySignature": ""}));
    assert_eq!(r.auth.apply_devices(&c, &p).map(|_| ()), Err(Refusal::NotAllowed));
}

#[test]
fn t3_a_removed_device_loses_its_session_and_its_signatures_at_once() {
    let r = Rig::new();
    let phone = add(&r, "phone", "member");
    let token = session(&r, &phone, "phone").unwrap();
    assert!(by_session(&r, Op::Status, &token).is_ok());
    // A command it signed before the removal but did not send yet.
    let (pending, pending_proof, h) = install(&r, &phone, "phone", r.now());
    let (c, p) = device_op(&r, &r.admin, "pc", Op::DevicesRemove, "phone", Value::Null);
    r.auth.apply_devices(&c, &p).unwrap();
    assert_eq!(by_session(&r, Op::Status, &token), Err(Refusal::NoSession));
    assert_eq!(r.auth.authorize(&pending, &pending_proof, Some(&h)), Err(Refusal::UnknownDevice));
    assert_eq!(session(&r, &phone, "phone"), Err(Refusal::UnknownDevice));
}

#[test]
fn t3_the_last_admin_stays() {
    let r = Rig::new();
    let probe = CommandRequest { op: "devices.remove".into(), subject: "pc".into(), args: Value::Null, plan_sha256: None, proof: Proof::None };
    assert_eq!(r.auth.plan_devices(&probe).map(|_| ()), Err(Refusal::LastAdmin), "refused already at plan");
    let (c, p) = device_op(&r, &r.admin, "pc", Op::DevicesRemove, "pc", Value::Null);
    assert_eq!(r.auth.apply_devices(&c, &p).map(|_| ()), Err(Refusal::LastAdmin));
    let (c, p) = device_op(&r, &r.admin, "pc", Op::DevicesRole, "pc", json!({"role": "member"}));
    assert_eq!(r.auth.apply_devices(&c, &p).map(|_| ()), Err(Refusal::LastAdmin));
}

#[test]
fn t3_two_changes_signed_against_one_set_apply_once() {
    let r = Rig::new();
    let a = DeviceKey::generate().unwrap();
    let b = DeviceKey::generate().unwrap();
    let (c1, p1) = device_op(&r, &r.admin, "pc", Op::DevicesAdd, "a", json!({"id": "a", "name": "a", "role": "member", "key": a.public_line()}));
    let (c2, p2) = device_op(&r, &r.admin, "pc", Op::DevicesAdd, "b", json!({"id": "b", "name": "b", "role": "member", "key": b.public_line()}));
    r.auth.apply_devices(&c1, &p1).unwrap();
    assert_eq!(r.auth.apply_devices(&c2, &p2).map(|_| ()), Err(Refusal::PlanChanged));
}

#[test]
fn t3_session_tokens_are_not_guessable_and_not_signatures() {
    let r = Rig::new();
    let token = session(&r, &r.admin, "pc").unwrap();
    assert_eq!(token.len(), 64, "256 random bits, hex");
    assert_eq!(by_session(&r, Op::Status, &"0".repeat(64)), Err(Refusal::NoSession));
    let mut flipped = token.clone().into_bytes();
    flipped[0] = if flipped[0] == b'a' { b'b' } else { b'a' };
    assert_eq!(by_session(&r, Op::Status, std::str::from_utf8(&flipped).unwrap()), Err(Refusal::NoSession));
    // A session never authorizes a signed op.
    assert_eq!(by_session(&r, Op::Install, &token), Err(Refusal::SignatureRequired));
    // Sessions expire.
    r.clock.0.fetch_add(Settings::default().session_ms, Ordering::SeqCst);
    assert_eq!(by_session(&r, Op::Status, &token), Err(Refusal::NoSession));
}

// ---------------------------------------------------------------- T4 WebServices

fn api_req(mgr: &str, key: &DeviceKey, op: Op, at: u64) -> CommandRequest {
    let (rid, n) = ("api-r1".to_string(), nonce());
    let sig = key.sign(message::api_message(mgr, &rid, op, "all", at, &n).unwrap().as_bytes(), message::API_DOMAIN);
    CommandRequest { op: op.name().into(), subject: "all".into(), args: Value::Null, plan_sha256: None, proof: Proof::Api { rid, at, nonce: n, signature: sig } }
}

#[test]
fn t4_without_a_control_key_the_api_can_do_nothing() {
    let r = Rig::new();
    let ws = DeviceKey::generate().unwrap();
    for op in [Op::ApiStop, Op::ApiSuspend, Op::ApiResume, Op::ApiDestroy] {
        let c = api_req(MGR, &ws, op, r.now());
        assert_eq!(r.auth.authorize(&c, &c.proof, None), Err(Refusal::NotAllowed), "{op:?}");
    }
}

#[test]
fn t4_the_control_key_does_the_four_api_ops_only() {
    let r = Rig::new();
    let ws = DeviceKey::generate().unwrap();
    let auth = r.reopen().with_api_key(&ws.public_line()).unwrap();
    let c = api_req(MGR, &ws, Op::ApiStop, r.now());
    assert_eq!(auth.authorize(&c, &c.proof, None), Ok(Principal::Api));
    assert_eq!(auth.authorize(&c, &c.proof, None), Err(Refusal::Replayed));
    // Another manager's api signature.
    let c = api_req("mgr-other", &ws, Op::ApiStop, r.now());
    assert_eq!(auth.authorize(&c, &c.proof, None), Err(Refusal::BadSignature));
    // An install / devices.add / settings.set carried by an api proof is refused, whatever it signs.
    for op in [Op::Install, Op::DevicesAdd, Op::ManagerUpdate, Op::SettingsSet, Op::Status] {
        let (rid, n, at) = ("api-r2".to_string(), nonce(), r.now());
        let c = CommandRequest { op: op.name().into(), subject: "all".into(), args: Value::Null, plan_sha256: Some(plan("x")), proof: Proof::Api { rid, at, nonce: n, signature: ws.sign(b"anything", message::API_DOMAIN) } };
        assert_eq!(auth.authorize(&c, &c.proof, Some(&plan("x"))), Err(Refusal::NotAllowed), "{op:?}");
    }
    // A device key cannot use the api ops, even an admin's.
    let c = api_req(MGR, &r.admin, Op::ApiDestroy, r.now());
    assert_eq!(auth.authorize(&c, &c.proof, None), Err(Refusal::BadSignature));
    // And the control key is not a device.
    let (c, p, h) = install(&r, &ws, "api", r.now());
    assert_eq!(auth.authorize(&c, &p, Some(&h)), Err(Refusal::UnknownDevice));
}

// ---------------------------------------------------------------- pairing

fn pair_args(code: &str, key: &DeviceKey, dev: &str, at: u64) -> PairArgs {
    let n = nonce();
    let sig = key.sign(message::pair_message(MGR, code, dev, at, &n).unwrap().as_bytes(), message::PAIR_DOMAIN);
    PairArgs { code: code.into(), device_id: dev.into(), name: dev.into(), key: key.public_line(), at, nonce: n, signature: sig }
}

#[test]
fn pairing_code_is_spent_by_the_first_attempt_right_or_wrong() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(C(AtomicU64::new(T0)));
    let auth = DeviceSigned::open(dir.path(), MGR, Settings::default(), clock.clone()).unwrap();
    let code = auth.open_pair_code(false).unwrap().unwrap();
    assert!(auth.open_pair_code(false).unwrap().is_none(), "no second code without --new-pair-code");
    let k = DeviceKey::generate().unwrap();
    assert_eq!(auth.pair(&pair_args("0000-0000-0000-0000", &k, "pc", T0)).map(|_| ()), Err(Refusal::BadPairCode));
    assert_eq!(auth.pair(&pair_args(&code, &k, "pc", T0)).map(|_| ()), Err(Refusal::BadPairCode), "the right code after a wrong one");
    // A fresh code (host shell) and a proof of key possession over the code.
    let code = auth.open_pair_code(true).unwrap().unwrap();
    let mallory = DeviceKey::generate().unwrap();
    let mut a = pair_args(&code, &k, "pc", T0);
    a.key = mallory.public_line();
    assert_eq!(auth.pair(&a).map(|_| ()), Err(Refusal::BadSignature), "the key in the request must be the key that signed");
    let code = auth.open_pair_code(true).unwrap().unwrap();
    assert!(auth.pair(&pair_args(&code, &k, "pc", T0)).is_ok());
    assert_eq!(auth.pair(&pair_args(&code, &mallory, "evil", T0)).map(|_| ()), Err(Refusal::AlreadyPaired));
    assert!(auth.open_pair_code(true).unwrap().is_none(), "no code once paired");
}

#[test]
fn t14_pair_attempts_are_rate_limited_per_source_and_the_log_is_not_flooded() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(C(AtomicU64::new(T0)));
    let s = Settings { unauth_attempts: 3, ..Settings::default() };
    let auth = DeviceSigned::open(dir.path(), MGR, s.clone(), clock.clone()).unwrap();
    auth.open_pair_code(false).unwrap().unwrap();
    let k = DeviceKey::generate().unwrap();
    let lines = || auth.audit_tail(10_000).unwrap().len();
    for _ in 0..3 {
        assert_eq!(auth.pair_from("ssh:eve", &pair_args("0000-0000-0000-0000", &k, "pc", T0)).map(|_| ()), Err(Refusal::BadPairCode));
    }
    let before = lines();
    for _ in 0..500 {
        assert_eq!(auth.pair_from("ssh:eve", &pair_args("0000-0000-0000-0000", &k, "pc", T0)).map(|_| ()), Err(Refusal::RateLimited));
    }
    assert_eq!(lines(), before + 1, "one rate-limited line for the window, not 500");
    let last = auth.audit_tail(1).unwrap().pop().unwrap();
    assert_eq!(last.refusal.as_deref(), Some("rate-limited"));
    // Another source still gets its own budget (the code itself stays spent: the design's rule).
    assert_eq!(auth.pair_from("ssh:bob", &pair_args("0000-0000-0000-0000", &k, "pc", T0)).map(|_| ()), Err(Refusal::BadPairCode));
    // The window passes: eve may try again.
    clock.0.fetch_add(s.unauth_window_ms, Ordering::SeqCst);
    assert_eq!(auth.pair_from("ssh:eve", &pair_args("0000-0000-0000-0000", &k, "pc", clock.now_ms())).map(|_| ()), Err(Refusal::BadPairCode));
}

#[test]
fn t14_a_rate_limited_pair_attempt_does_not_spend_the_code() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(C(AtomicU64::new(T0)));
    let auth = DeviceSigned::open(dir.path(), MGR, Settings { unauth_attempts: 1, ..Settings::default() }, clock.clone()).unwrap();
    auth.open_pair_code(false).unwrap().unwrap();
    let k = DeviceKey::generate().unwrap();
    // eve's first attempt spends the code (design 4.2) and her budget. The owner opens a fresh code on the host;
    // eve, over budget, can no longer spend it.
    assert_eq!(auth.pair_from("ssh:eve", &pair_args("0000-0000-0000-0000", &k, "pc", T0)).map(|_| ()), Err(Refusal::BadPairCode));
    let code = auth.open_pair_code(true).unwrap().unwrap();
    assert_eq!(auth.pair_from("ssh:eve", &pair_args("0000-0000-0000-0000", &k, "pc", T0)).map(|_| ()), Err(Refusal::RateLimited));
    assert!(auth.pair_from("ssh:owner", &pair_args(&code, &k, "pc", T0)).is_ok(), "the code survived eve's limited attempt");
}

#[test]
fn t14_unknown_devices_are_rate_limited_per_source() {
    let r = Rig::new();
    let stranger = DeviceKey::generate().unwrap();
    let budget = Settings::default().unauth_attempts;
    let try_session = |src: &str| {
        let (at, n) = (r.now(), nonce());
        let sig = stranger.sign(message::session_message(MGR, "ghost", at, &n).unwrap().as_bytes(), message::SESSION_DOMAIN);
        r.auth.session_from(src, &SessionArgs { device_id: "ghost".into(), at, nonce: n, signature: sig }).map(|_| ())
    };
    for _ in 0..budget {
        assert_eq!(try_session("ssh:eve"), Err(Refusal::UnknownDevice));
    }
    let before = r.auth.audit_tail(10_000).unwrap().len();
    for _ in 0..200 {
        assert_eq!(try_session("ssh:eve"), Err(Refusal::RateLimited));
    }
    assert_eq!(r.auth.audit_tail(10_000).unwrap().len(), before + 1);
    // Signed commands from that source are limited too; a paired device on another source is not.
    let (cmd, proof, p) = install(&r, &r.admin, "pc", r.now());
    assert_eq!(r.auth.authorize_from("ssh:eve", &cmd, &proof, Some(&p)).map(|_| ()), Err(Refusal::RateLimited));
    assert!(r.auth.authorize_from("ssh:owner", &cmd, &proof, Some(&p)).is_ok(), "the limited try did not spend the nonce");
}

#[test]
fn pairing_code_expires() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(C(AtomicU64::new(T0)));
    let auth = DeviceSigned::open(dir.path(), MGR, Settings::default(), clock.clone()).unwrap();
    let code = auth.open_pair_code(false).unwrap().unwrap();
    clock.0.fetch_add(Settings::default().pair_code_ttl_ms + 1, Ordering::SeqCst);
    let k = DeviceKey::generate().unwrap();
    assert_eq!(auth.pair(&pair_args(&code, &k, "pc", clock.now_ms())).map(|_| ()), Err(Refusal::PairCodeExpired));
}

#[test]
fn the_pairing_file_keeps_only_the_codes_hash() {
    let dir = tempfile::tempdir().unwrap();
    let auth = DeviceSigned::open(dir.path(), MGR, Settings::default(), Arc::new(C(AtomicU64::new(T0)))).unwrap();
    let code = auth.open_pair_code(false).unwrap().unwrap();
    let on_disk = std::fs::read_to_string(dir.path().join("pairing.json")).unwrap();
    assert!(!on_disk.contains(&code) && !on_disk.contains(&code.replace('-', "")), "{on_disk}");
}

#[test]
fn a_hand_edited_device_set_does_not_start() {
    let r = Rig::new();
    let mallory = DeviceKey::generate().unwrap();
    let path = r.dir.path().join("devices.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut v: Value = serde_json::from_str(&text).unwrap();
    v["devices"][0]["key"] = json!(mallory.public_line());
    std::fs::write(&path, v.to_string()).unwrap();
    assert!(DeviceSigned::open(r.dir.path(), MGR, Settings::default(), r.clock.clone()).is_err());
}
