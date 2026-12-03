// SPDX-License-Identifier: MPL-2.0
//! Every refusal of `DeviceSigned`, and the paths that pass. Keys are throwaway `DeviceKey::generate()` keys; no file
//! outside a temp dir is touched.

use super::*;
use battalion_host::armory::devicekey::DeviceKey;
use battalion_services_api::command::AuditLine;
use std::sync::atomic::{AtomicU64, Ordering};

const INSTANCE: &str = "mgr-1111";
const HOUR: u64 = 3_600_000;
const T0: u64 = 1_800_000_000_000;

struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Rig {
    dir: tempfile::TempDir,
    clock: Arc<TestClock>,
    auth: DeviceSigned,
    admin: DeviceKey,
    n: AtomicU64,
}

fn plan_hash(tag: &str) -> String {
    plan_sha256(&json!({"plan": tag}))
}

impl Rig {
    /// A manager paired with one admin `pc` (pinned key).
    fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(AtomicU64::new(T0)));
        let auth = DeviceSigned::open(dir.path(), INSTANCE, Settings::default(), clock.clone()).unwrap();
        let admin = DeviceKey::generate().unwrap();
        auth.pin_admin(&admin.public_line(), "My PC", Some("pc")).unwrap();
        Rig { dir, clock, auth, admin, n: AtomicU64::new(0) }
    }

    fn unpaired() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(AtomicU64::new(T0)));
        let auth = DeviceSigned::open(dir.path(), INSTANCE, Settings::default(), clock.clone()).unwrap();
        Rig { dir, clock, auth, admin: DeviceKey::generate().unwrap(), n: AtomicU64::new(0) }
    }

    fn now(&self) -> u64 {
        self.clock.0.load(Ordering::SeqCst)
    }

    fn advance(&self, ms: u64) {
        self.clock.0.fetch_add(ms, Ordering::SeqCst);
    }

    fn nonce(&self) -> String {
        format!("nonce-{:016}", self.n.fetch_add(1, Ordering::SeqCst))
    }

    /// A signed request by `key` as device `dev`, signed for manager `instance`.
    #[allow(clippy::too_many_arguments)]
    fn signed_for(&self, instance: &str, key: &DeviceKey, dev: &str, op: Op, subject: &str, args: Value, plan: &str, at: u64) -> (CommandRequest, Proof) {
        let f = SignedFields { instance_id: instance.into(), device_id: dev.into(), rid: format!("rid-{}", self.n.load(Ordering::SeqCst)), op, subject: subject.into(), plan_sha256: plan.into(), at, nonce: self.nonce() };
        let sig = key.sign(f.message().unwrap().as_bytes(), message::DOMAIN);
        let proof = Proof::Signed { device_id: f.device_id.clone(), rid: f.rid.clone(), at, nonce: f.nonce.clone(), signature: sig };
        let req = CommandRequest { op: op.name().into(), subject: subject.into(), args, plan_sha256: Some(plan.into()), proof: proof.clone() };
        (req, proof)
    }

    fn signed(&self, key: &DeviceKey, dev: &str, op: Op, subject: &str, plan: &str) -> (CommandRequest, Proof) {
        self.signed_for(INSTANCE, key, dev, op, subject, Value::Null, plan, self.now())
    }

    /// A device-set request signed against the current set.
    fn device_op(&self, key: &DeviceKey, dev: &str, op: Op, subject: &str, args: Value) -> (CommandRequest, Proof) {
        let probe = CommandRequest { op: op.name().into(), subject: subject.into(), args: args.clone(), plan_sha256: None, proof: Proof::None };
        let plan = plan_sha256(&DeviceSigned::device_plan_value(&self.auth.device_set(), op, subject, &probe.args));
        self.signed_for(INSTANCE, key, dev, op, subject, args, &plan, self.now())
    }

    fn add(&self, id: &str, role: &str) -> DeviceKey {
        let k = DeviceKey::generate().unwrap();
        let (req, proof) = self.device_op(&self.admin, "pc", Op::DevicesAdd, id, json!({"id": id, "name": id, "role": role, "key": k.public_line()}));
        self.auth.apply_devices(&req, &proof).unwrap();
        k
    }

    fn session(&self, key: &DeviceKey, dev: &str) -> Result<String, Refusal> {
        let (at, nonce) = (self.now(), self.nonce());
        let sig = key.sign(message::session_message(INSTANCE, dev, at, &nonce).unwrap().as_bytes(), message::SESSION_DOMAIN);
        self.auth.session(&SessionArgs { device_id: dev.into(), at, nonce, signature: sig }).map(|s| s.token)
    }

    fn audit(&self) -> Vec<AuditLine> {
        self.auth.audit_tail(10_000).unwrap()
    }

    fn last_refusal(&self) -> Option<String> {
        self.audit().last().and_then(|l| l.refusal.clone())
    }
}

fn session_req(op: Op, token: &str) -> (CommandRequest, Proof) {
    let p = Proof::Session { token: token.into() };
    (CommandRequest { op: op.name().into(), subject: "starbase".into(), args: Value::Null, plan_sha256: None, proof: p.clone() }, p)
}

// ------------------------------------------------------------------ signed commands: the seven checks

#[test]
fn a_good_signed_install_passes_and_is_audited_before_it_runs() {
    let r = Rig::new();
    let plan = plan_hash("install starbase");
    let (req, proof) = r.signed(&r.admin, "pc", Op::Install, "starbase", &plan);
    let p = r.auth.authorize(&req, &proof, Some(&plan)).unwrap();
    assert_eq!(p, Principal::Device { id: "pc".into(), role: Role::Admin });
    let last = r.audit().pop().unwrap();
    assert_eq!((last.op.as_str(), last.outcome.as_str(), last.actor.as_str()), ("install", AUTHORIZED, "pc"));
    assert_eq!(last.plan_sha256.as_deref(), Some(plan.as_str()));
}

#[test]
fn replay_is_refused_even_after_a_restart() {
    let r = Rig::new();
    let plan = plan_hash("x");
    let (req, proof) = r.signed(&r.admin, "pc", Op::Install, "starbase", &plan);
    r.auth.authorize(&req, &proof, Some(&plan)).unwrap();
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::Replayed));
    // The nonce is on disk: a restarted manager still refuses it.
    let again = DeviceSigned::open(r.dir.path(), INSTANCE, Settings::default(), r.clock.clone()).unwrap();
    assert_eq!(again.authorize(&req, &proof, Some(&plan)), Err(Refusal::Replayed));
    assert_eq!(r.last_refusal().as_deref(), Some("replayed"));
}

#[test]
fn a_malformed_nonce_is_refused() {
    let r = Rig::new();
    let plan = plan_hash("x");
    let (mut req, _) = r.signed(&r.admin, "pc", Op::Install, "starbase", &plan);
    if let Proof::Signed { nonce, .. } = &mut req.proof {
        *nonce = "short".into();
    }
    let proof = req.proof.clone();
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::Replayed));
}

#[test]
fn wrong_manager_is_refused() {
    let r = Rig::new();
    let plan = plan_hash("x");
    // Signed for another server. Given as the full text, the manager names the reason.
    let f = SignedFields { instance_id: "mgr-other".into(), device_id: "pc".into(), rid: "r1".into(), op: Op::Install, subject: "starbase".into(), plan_sha256: plan.clone(), at: r.now(), nonce: r.nonce() };
    let text = f.message().unwrap();
    let sig = r.admin.sign(text.as_bytes(), message::DOMAIN);
    assert_eq!(r.auth.authorize_message(&text, &sig, Some(&plan)).unwrap_err(), Refusal::WrongManager);
    // Through a request (the fields rebuilt for this manager) the same signature does not hold: refused all the same.
    let (req, proof) = r.signed_for("mgr-other", &r.admin, "pc", Op::Install, "starbase", Value::Null, &plan, r.now());
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::BadSignature));
}

#[test]
fn expired_and_future_commands_are_refused() {
    let r = Rig::new();
    let plan = plan_hash("x");
    let (req, proof) = r.signed_for(INSTANCE, &r.admin, "pc", Op::Install, "starbase", Value::Null, &plan, r.now() - HOUR - 1);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::Expired));
    let (req, proof) = r.signed_for(INSTANCE, &r.admin, "pc", Op::Install, "starbase", Value::Null, &plan, r.now() + HOUR + 1);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::Expired));
    // Exactly at the edge passes.
    let (req, proof) = r.signed_for(INSTANCE, &r.admin, "pc", Op::Install, "starbase", Value::Null, &plan, r.now() - HOUR);
    assert!(r.auth.authorize(&req, &proof, Some(&plan)).is_ok());
    // Signed now, applied after the hour: expired.
    let (req, proof) = r.signed(&r.admin, "pc", Op::Install, "starbase", &plan);
    r.advance(HOUR + 1);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::Expired));
}

#[test]
fn plan_changed_is_refused_and_a_missing_fresh_plan_fails_closed() {
    let r = Rig::new();
    let shown = plan_hash("starbase 1.0");
    let (req, proof) = r.signed(&r.admin, "pc", Op::Update, "starbase", &shown);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan_hash("starbase 1.1"))), Err(Refusal::PlanChanged));
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::PlanChanged));
    // Not consumed by the refusal: the same approval passes when the plan is back to what was shown.
    assert!(r.auth.authorize(&req, &proof, Some(&shown)).is_ok());
}

#[test]
fn unknown_device_bad_signature_and_tampered_fields_are_refused() {
    let r = Rig::new();
    let plan = plan_hash("x");
    let stranger = DeviceKey::generate().unwrap();
    let (req, proof) = r.signed(&stranger, "phone", Op::Install, "starbase", &plan);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::UnknownDevice));
    // A stranger's key under the admin's id.
    let (req, proof) = r.signed(&stranger, "pc", Op::Install, "starbase", &plan);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::BadSignature));
    // The admin signed starbase; the request says postgres.
    let (mut req, proof) = r.signed(&r.admin, "pc", Op::Install, "starbase", &plan);
    req.subject = "postgres".into();
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::BadSignature));
    // The admin signed install; the request says remove.
    let (mut req, proof) = r.signed(&r.admin, "pc", Op::Install, "starbase", &plan);
    req.op = "remove".into();
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::BadSignature));
}

#[test]
fn checks_run_in_the_design_order() {
    let r = Rig::new();
    let member = r.add("phone", "member");
    // Not allowed (2) wins over a bad signature (3), expiry (5) and a plan change (7).
    let (req, proof) = r.signed_for(INSTANCE, &r.admin, "phone", Op::SettingsSet, "manager", Value::Null, &plan_hash("a"), 0);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan_hash("b"))), Err(Refusal::NotAllowed));
    // Bad signature (3) wins over expiry (5).
    let (req, proof) = r.signed_for(INSTANCE, &r.admin, "phone", Op::Install, "starbase", Value::Null, &plan_hash("a"), 0);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan_hash("a"))), Err(Refusal::BadSignature));
    // Expiry (5) wins over a plan change (7).
    let (req, proof) = r.signed_for(INSTANCE, &member, "phone", Op::Install, "starbase", Value::Null, &plan_hash("a"), 0);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan_hash("b"))), Err(Refusal::Expired));
}

#[test]
fn a_signed_op_without_a_signature_is_refused() {
    let r = Rig::new();
    let token = r.session(&r.admin, "pc").unwrap();
    let (mut req, proof) = session_req(Op::Install, &token);
    req.plan_sha256 = Some(plan_hash("x"));
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan_hash("x"))), Err(Refusal::SignatureRequired));
    assert_eq!(r.auth.authorize(&req, &Proof::None, Some(&plan_hash("x"))), Err(Refusal::SignatureRequired));
}

#[test]
fn internal_and_unknown_ops_are_refused() {
    let r = Rig::new();
    let req = CommandRequest { op: "health.rollback".into(), subject: "starbase".into(), args: Value::Null, plan_sha256: None, proof: Proof::None };
    assert_eq!(r.auth.authorize(&req, &Proof::None, None), Err(Refusal::InternalOp));
    let req = CommandRequest { op: "recover".into(), subject: String::new(), args: Value::Null, plan_sha256: None, proof: Proof::None };
    assert_eq!(r.auth.authorize(&req, &Proof::None, None), Err(Refusal::UnknownOp));
}

// ------------------------------------------------------------------ roles

#[test]
fn a_member_signs_installs_but_not_device_or_settings_changes() {
    let r = Rig::new();
    let phone = r.add("phone", "member");
    let plan = plan_hash("x");
    for op in [Op::Install, Op::Update, Op::Rollback, Op::Remove, Op::Configure, Op::BackupRestore, Op::Adopt] {
        let (req, proof) = r.signed(&phone, "phone", op, "starbase", &plan);
        assert!(r.auth.authorize(&req, &proof, Some(&plan)).is_ok(), "{op:?}");
    }
    for op in [Op::SettingsSet, Op::PairingOpen, Op::Release, Op::ManagerUpdate] {
        let (req, proof) = r.signed(&phone, "phone", op, "x", &plan);
        assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::NotAllowed), "{op:?}");
    }
    let k = DeviceKey::generate().unwrap();
    let (req, proof) = r.device_op(&phone, "phone", Op::DevicesAdd, "tab", json!({"id": "tab", "name": "Tab", "role": "admin", "key": k.public_line()}));
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::NotAllowed));
    assert!(r.auth.device_set().get("tab").is_none());
}

// ------------------------------------------------------------------ the device set

#[test]
fn an_untrusted_signer_cannot_change_the_device_set() {
    let r = Rig::new();
    let mallory = DeviceKey::generate().unwrap();
    let before = r.auth.device_set();
    // Unknown device.
    let (req, proof) = r.device_op(&mallory, "mallory", Op::DevicesAdd, "mallory", json!({"id": "mallory", "name": "M", "role": "admin", "key": mallory.public_line()}));
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::UnknownDevice));
    // Claiming to be the admin with another key.
    let (req, proof) = r.device_op(&mallory, "pc", Op::DevicesAdd, "mallory", json!({"id": "mallory", "name": "M", "role": "admin", "key": mallory.public_line()}));
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::BadSignature));
    // No signature at all.
    let (req, _) = r.device_op(&r.admin, "pc", Op::DevicesRemove, "pc", Value::Null);
    assert_eq!(r.auth.apply_devices(&req, &Proof::None), Err(Refusal::SignatureRequired));
    // The admin signed adding a member; the request was changed to admin on the way (args are covered by the plan).
    let k = DeviceKey::generate().unwrap();
    let (mut req, proof) = r.device_op(&r.admin, "pc", Op::DevicesAdd, "tab", json!({"id": "tab", "name": "Tab", "role": "member", "key": k.public_line()}));
    req.args["role"] = json!("admin");
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::PlanChanged));
    assert_eq!(r.auth.device_set(), before);
}

#[test]
fn add_role_remove_bump_the_version_and_chain_the_hash() {
    let r = Rig::new();
    let v0 = r.auth.device_set();
    r.add("phone", "member");
    let v1 = r.auth.device_set();
    assert_eq!(v1.version, v0.version + 1);
    assert_eq!(v1.prev_set_hash, v0.set_hash);
    assert_eq!(v1.get("phone").unwrap().added_by.as_deref(), Some("pc"));
    let (req, proof) = r.device_op(&r.admin, "pc", Op::DevicesRole, "phone", json!({"role": "admin"}));
    assert_eq!(r.auth.apply_devices(&req, &proof).unwrap().get("phone").unwrap().role, Role::Admin);
    let (req, proof) = r.device_op(&r.admin, "pc", Op::DevicesRemove, "phone", Value::Null);
    let v3 = r.auth.apply_devices(&req, &proof).unwrap();
    assert!(v3.get("phone").is_none());
    assert_eq!(v3.version, v0.version + 3);
    // The file on disk reloads with its hash intact.
    assert_eq!(DeviceSet::load(r.dir.path()).unwrap(), v3);
}

#[test]
fn a_change_signed_against_an_older_set_is_plan_changed() {
    let r = Rig::new();
    let k = DeviceKey::generate().unwrap();
    let (req, proof) = r.device_op(&r.admin, "pc", Op::DevicesAdd, "tab", json!({"id": "tab", "name": "Tab", "role": "member", "key": k.public_line()}));
    r.add("phone", "member");
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::PlanChanged));
}

#[test]
fn the_last_admin_cannot_be_removed_or_demoted() {
    let r = Rig::new();
    let (req, proof) = r.device_op(&r.admin, "pc", Op::DevicesRemove, "pc", Value::Null);
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::LastAdmin));
    let (req, proof) = r.device_op(&r.admin, "pc", Op::DevicesRole, "pc", json!({"role": "member"}));
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::LastAdmin));
    assert_eq!(r.last_refusal().as_deref(), Some("last-admin"));
    // With a second admin, one of them may go.
    r.add("laptop", "admin");
    let (req, proof) = r.device_op(&r.admin, "pc", Op::DevicesRole, "pc", json!({"role": "member"}));
    assert!(r.auth.apply_devices(&req, &proof).is_ok());
}

#[test]
fn removing_a_device_drops_its_sessions_and_its_pending_signatures() {
    let r = Rig::new();
    let phone = r.add("phone", "member");
    let token = r.session(&phone, "phone").unwrap();
    let plan = plan_hash("x");
    let (pending, pending_proof) = r.signed(&phone, "phone", Op::Install, "starbase", &plan);
    let (req, proof) = r.device_op(&r.admin, "pc", Op::DevicesRemove, "phone", Value::Null);
    r.auth.apply_devices(&req, &proof).unwrap();
    let (s, sp) = session_req(Op::Status, &token);
    assert_eq!(r.auth.authorize(&s, &sp, None), Err(Refusal::NoSession));
    assert_eq!(r.auth.authorize(&pending, &pending_proof, Some(&plan)), Err(Refusal::UnknownDevice));
}

#[test]
fn rotate_needs_the_old_key_and_the_new_keys_agreement() {
    let r = Rig::new();
    let phone = r.add("phone", "member");
    let new = DeviceKey::generate().unwrap();
    let old_fp = key_fingerprint(&phone.public_line());
    let at = r.now();
    let agree = new.sign(message::rotate_message(INSTANCE, "phone", &old_fp, at).unwrap().as_bytes(), message::ROTATE_DOMAIN);
    let args = json!({"id": "phone", "newKey": new.public_line(), "newKeySignature": agree});
    // The admin may not rotate someone else's key: rotate is signed by the old key.
    let (req, proof) = r.device_op(&r.admin, "pc", Op::DevicesRotate, "phone", args.clone());
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::NotAllowed));
    // A new-key signature by the wrong key.
    let bad = DeviceKey::generate().unwrap().sign(message::rotate_message(INSTANCE, "phone", &old_fp, at).unwrap().as_bytes(), message::ROTATE_DOMAIN);
    let (req, proof) = r.device_op(&phone, "phone", Op::DevicesRotate, "phone", json!({"id": "phone", "newKey": new.public_line(), "newKeySignature": bad}));
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::BadSignature));
    // The phone itself, with the new key agreeing: passes. The old key stops working.
    let (req, proof) = r.device_op(&phone, "phone", Op::DevicesRotate, "phone", args);
    assert_eq!(r.auth.apply_devices(&req, &proof).unwrap().get("phone").unwrap().key, new.public_line());
    let plan = plan_hash("x");
    let (req, proof) = r.signed(&phone, "phone", Op::Install, "starbase", &plan);
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)), Err(Refusal::BadSignature));
    let (req, proof) = r.signed(&new, "phone", Op::Install, "starbase", &plan);
    assert!(r.auth.authorize(&req, &proof, Some(&plan)).is_ok());
}

#[test]
fn a_hand_edited_device_set_is_refused_at_start() {
    let r = Rig::new();
    let path = r.dir.path().join(devices::DEVICES_FILE);
    let mut set: DeviceSet = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    set.devices[0].key = DeviceKey::generate().unwrap().public_line();
    std::fs::write(&path, serde_json::to_string(&set).unwrap()).unwrap();
    assert!(DeviceSigned::open(r.dir.path(), INSTANCE, Settings::default(), r.clock.clone()).is_err());
}

// ------------------------------------------------------------------ sessions

#[test]
fn sessions_allow_reads_and_low_risk_writes_until_they_expire() {
    let r = Rig::new();
    let phone = r.add("phone", "member");
    let token = r.session(&phone, "phone").unwrap();
    for op in [Op::Status, Op::ServicesList, Op::Start, Op::Stop, Op::Restart, Op::BackupRun, Op::DevicesList] {
        let (req, proof) = session_req(op, &token);
        assert!(r.auth.authorize(&req, &proof, None).is_ok(), "{op:?}");
    }
    let (req, proof) = session_req(Op::Status, "not-a-token");
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::NoSession));
    let (req, proof) = session_req(Op::Status, &token);
    assert_eq!(r.auth.authorize(&req, &Proof::None, None), Err(Refusal::NoSession));
    r.advance(Settings::default().session_ms);
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::NoSession));
}

#[test]
fn sessions_die_on_restart() {
    let r = Rig::new();
    let token = r.session(&r.admin, "pc").unwrap();
    let again = DeviceSigned::open(r.dir.path(), INSTANCE, Settings::default(), r.clock.clone()).unwrap();
    let (req, proof) = session_req(Op::Status, &token);
    assert_eq!(again.authorize(&req, &proof, None), Err(Refusal::NoSession));
}

#[test]
fn session_challenges_are_checked() {
    let r = Rig::new();
    let stranger = DeviceKey::generate().unwrap();
    assert_eq!(r.session(&stranger, "nobody"), Err(Refusal::UnknownDevice));
    assert_eq!(r.session(&stranger, "pc"), Err(Refusal::BadSignature));
    // Replay of a session challenge.
    let (at, nonce) = (r.now(), r.nonce());
    let sig = r.admin.sign(message::session_message(INSTANCE, "pc", at, &nonce).unwrap().as_bytes(), message::SESSION_DOMAIN);
    let a = SessionArgs { device_id: "pc".into(), at, nonce, signature: sig };
    assert!(r.auth.session(&a).is_ok());
    assert_eq!(r.auth.session(&a), Err(Refusal::Replayed));
    // A challenge signed for another manager.
    let (at, nonce) = (r.now(), r.nonce());
    let sig = r.admin.sign(message::session_message("mgr-other", "pc", at, &nonce).unwrap().as_bytes(), message::SESSION_DOMAIN);
    assert_eq!(r.auth.session(&SessionArgs { device_id: "pc".into(), at, nonce, signature: sig }), Err(Refusal::BadSignature));
    // Too old.
    let (at, nonce) = (r.now() - HOUR - 1, r.nonce());
    let sig = r.admin.sign(message::session_message(INSTANCE, "pc", at, &nonce).unwrap().as_bytes(), message::SESSION_DOMAIN);
    assert_eq!(r.auth.session(&SessionArgs { device_id: "pc".into(), at, nonce, signature: sig }), Err(Refusal::Expired));
}

#[test]
fn a_device_keeps_a_bounded_number_of_sessions() {
    let r = Rig::new();
    let first = r.session(&r.admin, "pc").unwrap();
    for _ in 0..Settings::default().max_sessions_per_device {
        r.advance(1);
        r.session(&r.admin, "pc").unwrap();
    }
    let (req, proof) = session_req(Op::Status, &first);
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::NoSession));
}

// ------------------------------------------------------------------ pairing

fn pair_args(r: &Rig, key: &DeviceKey, code: &str, dev: &str) -> PairArgs {
    let (at, nonce) = (r.now(), r.nonce());
    let signed_code = normalize_pair_code(code).unwrap_or_else(|| code.to_string());
    let sig = message::pair_message(INSTANCE, &signed_code, dev, at, &nonce).map(|m| key.sign(m.as_bytes(), message::PAIR_DOMAIN)).unwrap_or_default();
    PairArgs { code: code.into(), device_id: dev.into(), name: "My PC".into(), key: key.public_line(), at, nonce, signature: sig }
}

#[test]
fn pairing_by_code_makes_the_first_admin_once() {
    let r = Rig::unpaired();
    assert_eq!(r.auth.pairing_state(), PairingState::Unpaired);
    let code = r.auth.open_pair_code(false).unwrap().unwrap();
    assert!(message::valid_pair_code(&code));
    // Only the hash is stored.
    assert!(!std::fs::read_to_string(r.dir.path().join(PAIRING_FILE)).unwrap().contains(&code));
    // Typed in lower case with spaces: normalised.
    let typed = code.to_lowercase().replace('-', " ");
    let d = r.auth.pair(&pair_args(&r, &r.admin, &typed, "pc")).unwrap();
    assert_eq!(d.role, Role::Admin);
    assert_eq!(r.auth.pairing_state(), PairingState::Paired);
    assert!(!r.dir.path().join(PAIRING_FILE).exists());
    let other = DeviceKey::generate().unwrap();
    assert_eq!(r.auth.pair(&pair_args(&r, &other, &code, "phone")), Err(Refusal::AlreadyPaired));
    assert_eq!(r.auth.open_pair_code(true).unwrap(), None);
}

#[test]
fn a_wrong_code_spends_it_and_a_restart_does_not_mint_a_new_one() {
    let r = Rig::unpaired();
    let code = r.auth.open_pair_code(false).unwrap().unwrap();
    let wrong = if code.starts_with('0') { code.replacen('0', "1", 1) } else { format!("0{}", &code[1..]) };
    assert_eq!(r.auth.pair(&pair_args(&r, &r.admin, &wrong, "pc")), Err(Refusal::BadPairCode));
    // The right code is now spent too.
    assert_eq!(r.auth.pair(&pair_args(&r, &r.admin, &code, "pc")), Err(Refusal::BadPairCode));
    assert_eq!(r.auth.open_pair_code(false).unwrap(), None);
    // Only --new-pair-code renews it.
    let fresh = r.auth.open_pair_code(true).unwrap().unwrap();
    assert!(r.auth.pair(&pair_args(&r, &r.admin, &fresh, "pc")).is_ok());
}

#[test]
fn an_expired_code_and_a_bad_pair_signature_are_refused() {
    let r = Rig::unpaired();
    let code = r.auth.open_pair_code(false).unwrap().unwrap();
    r.advance(Settings::default().pair_code_ttl_ms + 1);
    assert_eq!(r.auth.pair(&pair_args(&r, &r.admin, &code, "pc")), Err(Refusal::PairCodeExpired));
    let code = r.auth.open_pair_code(true).unwrap().unwrap();
    let mut a = pair_args(&r, &r.admin, &code, "pc");
    a.key = DeviceKey::generate().unwrap().public_line();
    assert_eq!(r.auth.pair(&a), Err(Refusal::BadSignature));
    assert_eq!(r.auth.pairing_state(), PairingState::Unpaired);
}

#[test]
fn a_pinned_admin_needs_no_code_and_is_idempotent() {
    let r = Rig::unpaired();
    let line = r.admin.public_line();
    let d = r.auth.pin_admin(&line, "My PC", None).unwrap();
    assert!(d.id.starts_with("dev-"));
    assert_eq!(r.auth.pin_admin(&line, "My PC", None).unwrap(), d);
    assert_eq!(r.auth.open_pair_code(false).unwrap(), None);
    assert_eq!(r.auth.pin_admin(&DeviceKey::generate().unwrap().public_line(), "Other", None), Err(Refusal::AlreadyPaired));
    assert_eq!(r.auth.pin_admin("not a key", "x", None), Err(Refusal::BadRequest));
}

// ------------------------------------------------------------------ the API principal

#[test]
fn the_api_list_is_exactly_stop_suspend_resume_destroy() {
    let api: Vec<Op> = Op::ALL.iter().copied().filter(|o| o.is_api()).collect();
    assert_eq!(api, API_OPS.to_vec());
}

fn api_req(r: &Rig, key: &DeviceKey, op: &str, subject: &str, at: u64) -> (CommandRequest, Proof) {
    let nonce = r.nonce();
    let sig = Op::parse(op).and_then(|o| message::api_message(INSTANCE, "rid-api", o, subject, at, &nonce).ok()).map(|m| key.sign(m.as_bytes(), message::API_DOMAIN)).unwrap_or_default();
    let proof = Proof::Api { rid: "rid-api".into(), at, nonce, signature: sig };
    (CommandRequest { op: op.into(), subject: subject.into(), args: Value::Null, plan_sha256: None, proof: proof.clone() }, proof)
}

#[test]
fn the_api_may_stop_suspend_resume_destroy_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock(AtomicU64::new(T0)));
    let control = DeviceKey::generate().unwrap();
    let auth = DeviceSigned::open(dir.path(), INSTANCE, Settings::default(), clock.clone()).unwrap().with_api_key(&control.public_line()).unwrap();
    let r = Rig { dir, clock, auth, admin: DeviceKey::generate().unwrap(), n: AtomicU64::new(0) };
    for op in API_OPS {
        let (req, proof) = api_req(&r, &control, op.name(), "all", r.now());
        assert_eq!(r.auth.authorize(&req, &proof, None), Ok(Principal::Api), "{op:?}");
    }
    // The API trying to install, change devices or settings, or start: refused, whatever it signs.
    for op in ["install", "update", "remove", "configure", "devices.add", "settings.set", "manager.update", "start", "status"] {
        let (req, proof) = api_req(&r, &control, op, "starbase", r.now());
        assert_eq!(r.auth.authorize(&req, &proof, Some(&plan_hash("x"))), Err(Refusal::NotAllowed), "{op}");
    }
    let (req, proof) = api_req(&r, &control, "devices.add", "x", r.now());
    assert_eq!(r.auth.apply_devices(&req, &proof), Err(Refusal::NotAllowed));
    // Replay, a foreign key and an old message.
    let (req, proof) = api_req(&r, &control, "api.stop", "all", r.now());
    r.auth.authorize(&req, &proof, None).unwrap();
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::Replayed));
    let (req, proof) = api_req(&r, &DeviceKey::generate().unwrap(), "api.destroy", "all", r.now());
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::BadSignature));
    let (req, proof) = api_req(&r, &control, "api.destroy", "all", r.now() - HOUR - 1);
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::Expired));
}

#[test]
fn without_a_control_key_the_api_can_do_nothing_and_devices_cannot_use_api_ops() {
    let r = Rig::new();
    let k = DeviceKey::generate().unwrap();
    let (req, proof) = api_req(&r, &k, "api.stop", "all", r.now());
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::NotAllowed));
    let token = r.session(&r.admin, "pc").unwrap();
    let (mut req, proof) = session_req(Op::ApiDestroy, &token);
    req.subject = "all".into();
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::NotAllowed));
}

// ------------------------------------------------------------------ recovery and the audit chain

#[test]
fn recover_clears_the_set_and_opens_a_fresh_code() {
    let r = Rig::new();
    r.add("phone", "member");
    let token = r.session(&r.admin, "pc").unwrap();
    let code = DeviceSigned::recover(r.dir.path(), &Settings::default(), r.clock.as_ref()).unwrap();
    r.auth.reload().unwrap();
    assert_eq!(r.auth.pairing_state(), PairingState::Unpaired);
    let (req, proof) = session_req(Op::Status, &token);
    assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::NoSession));
    let line = r.audit().into_iter().find(|l| l.op == "recover").unwrap();
    assert_eq!(line.actor, HOST_SHELL);
    let fresh = DeviceKey::generate().unwrap();
    assert_eq!(r.auth.pair(&pair_args(&r, &fresh, &code, "new-pc")).unwrap().role, Role::Admin);
    assert_eq!(audit::verify(r.dir.path()), Ok(r.audit().len() as u64));
}

#[test]
fn recover_works_on_a_hand_edited_set() {
    let r = Rig::new();
    let path = r.dir.path().join(devices::DEVICES_FILE);
    let text = std::fs::read_to_string(&path).unwrap().replace("My PC", "Edited");
    std::fs::write(&path, text).unwrap();
    assert!(DeviceSigned::recover(r.dir.path(), &Settings::default(), r.clock.as_ref()).is_ok());
    assert!(DeviceSigned::open(r.dir.path(), INSTANCE, Settings::default(), r.clock.clone()).is_ok());
}

#[test]
fn the_audit_chain_holds_and_any_edit_breaks_it() {
    let r = Rig::new();
    let plan = plan_hash("x");
    let (req, proof) = r.signed(&r.admin, "pc", Op::Install, "starbase", &plan);
    r.auth.authorize(&req, &proof, Some(&plan)).unwrap();
    let _ = r.auth.authorize(&req, &proof, Some(&plan));
    let n = audit::verify(r.dir.path()).unwrap();
    assert!(n >= 3);
    let path = r.dir.path().join(audit::AUDIT_FILE);
    let text = std::fs::read_to_string(&path).unwrap();
    // Edit one line.
    std::fs::write(&path, text.replacen("\"install\"", "\"remove\"", 1)).unwrap();
    assert!(matches!(audit::verify(r.dir.path()), Err(audit::ChainError::Broken(_))));
    // Delete one line.
    let lines: Vec<&str> = text.lines().collect();
    let cut: String = lines.iter().enumerate().filter(|(i, _)| *i != 1).map(|(_, l)| format!("{l}\n")).collect();
    std::fs::write(&path, cut).unwrap();
    assert_eq!(audit::verify(r.dir.path()), Err(audit::ChainError::Broken(2)));
}

#[test]
fn refusals_are_audited_without_echoing_hostile_text() {
    let r = Rig::new();
    let plan = plan_hash("x");
    let (mut req, mut proof) = r.signed(&r.admin, "pc", Op::Install, "starbase", &plan);
    if let Proof::Signed { device_id, .. } = &mut proof {
        *device_id = "evil\n{\"forged\":true}".into();
    }
    req.subject = "a\nb".into();
    req.proof = proof.clone();
    assert!(r.auth.authorize(&req, &proof, Some(&plan)).is_err());
    let last = r.audit().pop().unwrap();
    assert_eq!((last.actor.as_str(), last.subject.as_str(), last.outcome.as_str()), ("unknown", "", REFUSED));
    assert_eq!(audit::verify(r.dir.path()), Ok(r.audit().len() as u64));
}

// ------------------------------------------------------------------ CM-K1: the vault signs, DeviceSigned verifies

fn k1_vault(dir: &std::path::Path) -> battalion_host::keyvault::KeyVault {
    use battalion_host::keyvault::{KeyVault, VaultSettings};
    // A sandboxed BattalionOS folder; a cheap KDF (these tests prove the wiring, not the cost).
    let s = VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() };
    let v = KeyVault::open_with(&battalion_host::Paths::new(dir), &s);
    v.create("k1-test-passphrase").unwrap();
    v
}

#[test]
fn k1_a_vault_signed_command_and_session_pass_device_signed() {
    let r = Rig::unpaired();
    let home = tempfile::tempdir().unwrap();
    let vault = k1_vault(home.path());
    let signer = vault.services_signer();
    r.auth.pin_admin(&signer.public_line().unwrap(), "Vault PC", Some("pc")).unwrap();

    let plan = plan_hash("install starbase");
    let f = SignedFields { instance_id: INSTANCE.into(), device_id: "pc".into(), rid: "rid-k1".into(), op: Op::Install, subject: "starbase".into(), plan_sha256: plan.clone(), at: r.now(), nonce: r.nonce() };
    let sig = signer.sign_command(&f).unwrap();
    let proof = Proof::Signed { device_id: "pc".into(), rid: f.rid.clone(), at: f.at, nonce: f.nonce.clone(), signature: sig };
    let req = CommandRequest { op: Op::Install.name().into(), subject: "starbase".into(), args: Value::Null, plan_sha256: Some(plan.clone()), proof: proof.clone() };
    assert_eq!(r.auth.authorize(&req, &proof, Some(&plan)).unwrap(), Principal::Device { id: "pc".into(), role: Role::Admin });

    // A session challenge signed by the vault opens a session.
    let (at, nonce) = (r.now(), r.nonce());
    let sig = signer.sign_session(INSTANCE, "pc", at, &nonce).unwrap();
    assert!(r.auth.session(&SessionArgs { device_id: "pc".into(), at, nonce, signature: sig }).is_ok());

    // The same vault signing for another manager is refused there (wrong-manager is part of the message).
    let other = SignedFields { instance_id: "mgr-2222".into(), nonce: r.nonce(), ..f };
    let sig = signer.sign_command(&other).unwrap();
    let proof = Proof::Signed { device_id: "pc".into(), rid: other.rid.clone(), at: other.at, nonce: other.nonce.clone(), signature: sig };
    let req = CommandRequest { proof: proof.clone(), ..req };
    assert!(r.auth.authorize(&req, &proof, Some(&plan)).is_err());
}

#[test]
fn k1_a_locked_vault_signs_nothing() {
    let home = tempfile::tempdir().unwrap();
    let vault = k1_vault(home.path());
    vault.lock();
    let f = SignedFields { instance_id: INSTANCE.into(), device_id: "pc".into(), rid: "rid-k1".into(), op: Op::Install, subject: "starbase".into(), plan_sha256: plan_hash("x"), at: T0, nonce: "nonce-0000000000000001".into() };
    let e = vault.services_signer().sign_command(&f).unwrap_err();
    assert_eq!(e, battalion_host::keyvault::VaultError::Locked);
    assert!(e.to_string().starts_with("locked"));
}

// ------------------------------------------------------------------ CM-SEC4: the per-session rate limit

#[test]
fn a_session_over_its_call_budget_is_rate_limited_with_one_audit_line_per_window() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock(AtomicU64::new(T0)));
    let settings = Settings { session_calls: 3, session_window_ms: 1_000, ..Settings::default() };
    let auth = DeviceSigned::open(dir.path(), INSTANCE, settings, clock.clone()).unwrap();
    let admin = DeviceKey::generate().unwrap();
    auth.pin_admin(&admin.public_line(), "My PC", Some("pc")).unwrap();
    let r = Rig { dir, clock, auth, admin, n: AtomicU64::new(0) };
    let phone = r.add("phone", "member");
    let token = r.session(&phone, "phone").unwrap();
    let other = r.session(&phone, "phone").unwrap();
    let (req, proof) = session_req(Op::Status, &token);
    for _ in 0..3 {
        assert!(r.auth.authorize(&req, &proof, None).is_ok());
    }
    let before = r.audit().len();
    for _ in 0..50 {
        assert_eq!(r.auth.authorize(&req, &proof, None), Err(Refusal::RateLimited));
    }
    let lines: Vec<AuditLine> = r.audit()[before..].to_vec();
    assert_eq!(lines.len(), 1, "one line per window, not one per request: {lines:?}");
    assert_eq!((lines[0].actor.as_str(), lines[0].refusal.as_deref()), ("phone", Some("rate-limited")));
    // Per session: another session of the same device still has its budget; the unauthenticated budget is untouched.
    let (req2, proof2) = session_req(Op::Status, &other);
    assert!(r.auth.authorize(&req2, &proof2, None).is_ok());
    let k = DeviceKey::generate().unwrap();
    assert!(r.auth.pair(&pair_args(&r, &k, "000000", "x")).is_err_and(|e| e != Refusal::RateLimited));
    // A new window.
    r.advance(1_000);
    assert!(r.auth.authorize(&req, &proof, None).is_ok());
}
