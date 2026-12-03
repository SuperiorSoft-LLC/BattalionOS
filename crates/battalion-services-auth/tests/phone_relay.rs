// SPDX-License-Identifier: MPL-2.0
//! CM-B8: the paired phone approves a server change through the PC, end to end with no real phone, LAN or server.
//!
//! - The PC's REAL share server (`pcrepo`, loopback, port 0) pairs a phone home (a temp dir, its own OS device key).
//! - The "server" is a real `DeviceSigned` over a temp state dir, reached through a fake tunnel ([`Tunnel`]: what slice B4's
//!   SSH tunnel will carry). The PC is its pinned admin, signing with a throwaway key (never the owner's keystore).
//! - The PC adds the phone as a member (`devices.add`), offers an update; the phone half (what the phone's shell calls)
//!   fetches it over the pinned TLS, signs it with its own key; the PC relays it; `DeviceSigned` verifies the phone's
//!   signature and its audit names the phone as the signer. A member phone can not change the device set.

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcrepo::services::{self, ManagerRelay, PcSigner, ServicesOffer, KIND_SERVICES};
use battalion_host::armory::pcrepo::{PcRepo, Settings as PcSettings};
use battalion_host::armory::pcsource::{answer_pc_services, fetch_pc_notices, fetch_pc_services};
use battalion_host::armory::{Armory, DefaultFetcher, Settings};
use battalion_host::supervisor::{Settings as SupSettings, Supervisor};
use battalion_host::Paths;
use battalion_services_api::canonical::plan_sha256;
use battalion_services_api::command::{CommandRequest, Op, Proof, Role};
use battalion_services_api::Authorizer;
use battalion_services_auth::{DeviceSigned, Settings as AuthSettings, SystemClock};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

const INSTANCE: &str = "mgr-b8-test";
const TARGET: &str = "srv-test";

/// The manager behind the PC's tunnel. Device-set ops go to `DeviceSigned` itself; a service op gets a fixed engine plan
/// (`{op, service, args}`) and is authorized by `DeviceSigned` against that plan's hash, as the engine does before it acts.
struct Tunnel {
    auth: Arc<DeviceSigned>,
}

fn engine_plan(cmd: &CommandRequest) -> Value {
    json!({"op": cmd.op, "service": cmd.subject, "args": cmd.args})
}

fn is_devices(op: &str) -> bool {
    op.starts_with("devices.")
}

impl ManagerRelay for Tunnel {
    fn plan(&self, target: &str, cmd: &CommandRequest) -> Result<(Value, String), String> {
        assert_eq!(target, TARGET);
        if is_devices(&cmd.op) {
            return self.auth.plan_devices(cmd).map_err(|r| r.message().to_string());
        }
        let p = engine_plan(cmd);
        let h = plan_sha256(&p);
        Ok((p, h))
    }

    fn apply(&self, target: &str, cmd: &CommandRequest) -> Result<Value, String> {
        assert_eq!(target, TARGET);
        if is_devices(&cmd.op) {
            return self.auth.apply_devices(cmd, &cmd.proof).map(|s| json!({"version": s.version})).map_err(|r| r.message().to_string());
        }
        let fresh = plan_sha256(&engine_plan(cmd));
        self.auth.authorize(cmd, &cmd.proof, Some(&fresh)).map(|p| json!({"actor": p.actor()})).map_err(|r| r.message().to_string())
    }
}

fn side(root: &Path, name: &str) -> Paths {
    let paths = Paths::new(root.join(name));
    paths.ensure().unwrap();
    paths
}

/// The phone's Armory (only its pairing is used; no app runs, so the supervisor never starts a worker).
fn armory(paths: &Paths) -> Armory {
    let sup = Supervisor::with_worker_exe(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() }, std::env::current_exe().unwrap());
    Armory::with_parts(paths.clone(), sup, "1.0.0", Settings { http_timeout_ms: 10_000, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 10_000, allow_loopback_http: false }))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

fn offer(rid: &str, op: &str, subject: &str, args: Value) -> ServicesOffer {
    let cmd = CommandRequest { op: op.into(), subject: subject.into(), args: args.clone(), plan_sha256: None, proof: Proof::None };
    let plan = engine_plan(&cmd);
    ServicesOffer { rid: rid.into(), target: TARGET.into(), target_name: "Test server".into(), instance_id: INSTANCE.into(), op: op.into(), subject: subject.into(), args, plan_sha256: plan_sha256(&plan), plan, title: format!("{op} {subject}"), lines: vec!["Downtime: none".into()], at: now() }
}

#[test]
fn a_phone_signed_update_verifies_in_device_signed_and_the_audit_names_the_phone() {
    let root = tempfile::tempdir().unwrap();
    let (pc, phone) = (side(root.path(), "pc"), side(root.path(), "phone"));

    // The server: a manager whose pinned admin is the PC (a throwaway key).
    let pc_key = DeviceKey::generate().unwrap();
    let auth = Arc::new(DeviceSigned::open(&root.path().join("state"), INSTANCE, AuthSettings::default(), Arc::new(SystemClock)).unwrap());
    auth.pin_admin(&pc_key.public_line(), "My PC", Some("pc-admin")).unwrap();
    let tunnel = Tunnel { auth: auth.clone() };
    let sign = |m: &str| pc_key.sign(m.as_bytes(), "battalionos-services-v1");
    let signer = PcSigner { device_id: "pc-admin", sign: &sign };

    // The PC shares with a paired phone (loopback only).
    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..PcSettings::default() });
    share.set_sharing(true, false).unwrap();
    share.set_notices(true).unwrap();
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();
    let phone_id = share.devices()[0].id.clone();

    // Not a member yet: nothing is offered.
    assert_eq!(share.offer_services(offer("r-early", "update", "starbase", json!({"version": "1.5.0"}))).unwrap(), 0);
    assert!(fetch_pc_services(&phone).enabled.is_empty());

    // devices.add for the paired phone, as a member, signed by the PC.
    let m = share.add_phone_to_server(&tunnel, &signer, &phone_id, TARGET, "Test server", INSTANCE, Role::Member).unwrap();
    let set = auth.device_set();
    let dev = set.get(&m.manager_device_id).expect("the phone is in the manager's device set");
    assert_eq!((dev.role, dev.added_by.as_deref()), (Role::Member, Some("pc-admin")));
    assert_eq!(dev.key, DeviceKey::load_or_create(&phone).unwrap().public_line(), "the phone's own key, not the PC's");

    // The PC offers an update: the phone gets a pc.services notice and the plan.
    assert_eq!(share.offer_services(offer("r-upd-1", "update", "starbase", json!({"version": "1.5.0"}))).unwrap(), 1);
    assert!(fetch_pc_notices(&phone).iter().any(|n| n.notice.kind == KIND_SERVICES && n.notice.route.as_deref() == Some("services:r-upd-1")));
    let got = fetch_pc_services(&phone);
    assert_eq!(got.enabled, vec![src.id.clone()]);
    let req = got.requests.into_iter().find(|r| r.request.offer.rid == "r-upd-1").unwrap();
    assert_eq!((req.request.device_id.as_str(), req.request.role), (m.manager_device_id.as_str(), Role::Member));

    // The phone approves (signs with its own key); the PC relays; the manager verifies the phone's signature.
    assert!(answer_pc_services(&phone, &src.id, &req.request, true).unwrap());
    assert!(fetch_pc_services(&phone).requests.is_empty(), "first come: the offer left the pending list");
    let out = share.relay_services_answers(&tunnel);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].1.as_ref().unwrap()["actor"], json!(m.manager_device_id));
    let line = auth.audit_tail(10).unwrap().into_iter().rev().find(|l| l.op == "update").expect("an update line");
    assert_eq!((line.actor.as_str(), line.outcome.as_str(), line.rid.as_deref()), (m.manager_device_id.as_str(), "authorized", Some("r-upd-1")));
    let pc_audit: Vec<String> = share.services_audit(10).into_iter().map(|e| e.outcome).collect();
    assert_eq!(&pc_audit[..3], ["relayed", "accepted", "offered"]);

    // Relaying the same signed command again: the manager refuses the replay.
    let replay = out[0].0.command.clone();
    assert!(tunnel.apply(TARGET, &replay).unwrap_err().contains("already"), "nonce replay refused");

    // A decline relays nothing and the manager sees nothing.
    share.offer_services(offer("r-upd-2", "update", "starbase", json!({"version": "1.6.0"}))).unwrap();
    let req2 = fetch_pc_services(&phone).requests.into_iter().next().unwrap();
    assert!(!answer_pc_services(&phone, &src.id, &req2.request, false).unwrap());
    assert!(share.relay_services_answers(&tunnel).is_empty());
    assert!(auth.audit_tail(50).unwrap().iter().all(|l| l.rid.as_deref() != Some("r-upd-2")));
}

#[test]
fn a_member_phone_can_not_change_the_device_set() {
    let root = tempfile::tempdir().unwrap();
    let (pc, phone) = (side(root.path(), "pc"), side(root.path(), "phone"));
    let pc_key = DeviceKey::generate().unwrap();
    let auth = Arc::new(DeviceSigned::open(&root.path().join("state"), INSTANCE, AuthSettings::default(), Arc::new(SystemClock)).unwrap());
    auth.pin_admin(&pc_key.public_line(), "My PC", Some("pc-admin")).unwrap();
    let tunnel = Tunnel { auth: auth.clone() };
    let sign = |m: &str| pc_key.sign(m.as_bytes(), "battalionos-services-v1");
    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..PcSettings::default() });
    share.set_sharing(true, false).unwrap();
    armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();
    let phone_id = share.devices()[0].id.clone();
    let m = share.add_phone_to_server(&tunnel, &PcSigner { device_id: "pc-admin", sign: &sign }, &phone_id, TARGET, "Test server", INSTANCE, Role::Member).unwrap();
    let version = auth.device_set_version();

    // The PC never offers a device-set change to a member phone.
    let intruder = DeviceKey::generate().unwrap();
    let add = offer("r-add", "devices.add", "intruder", json!({"id": "intruder", "name": "Intruder", "role": "admin", "key": intruder.public_line()}));
    assert_eq!(share.offer_services(add).unwrap(), 0);
    assert!(fetch_pc_services(&phone).requests.is_empty());

    // Even signed by the phone's own key and sent straight to the manager, each device-set op is refused not-allowed.
    let phone_key = DeviceKey::load_or_create(&phone).unwrap();
    let cases = [
        (Op::DevicesAdd, "intruder", json!({"id": "intruder", "name": "Intruder", "role": "admin", "key": intruder.public_line()})),
        (Op::DevicesRole, m.manager_device_id.as_str(), json!({"role": "admin"})),
        // (Removing the PC, the last admin, is refused at plan time: last-admin.)
        (Op::DevicesRemove, m.manager_device_id.as_str(), json!({})),
    ];
    for (i, (op, subject, args)) in cases.into_iter().enumerate() {
        let mut cmd = CommandRequest { op: op.name().into(), subject: subject.into(), args, plan_sha256: None, proof: Proof::None };
        let (_, plan) = tunnel.plan(TARGET, &cmd).unwrap();
        let psign = |msg: &str| phone_key.sign(msg.as_bytes(), services::SIGN_COMMENT);
        services::sign_command(&mut cmd, INSTANCE, &m.manager_device_id, &format!("r-dev-{i}"), &plan, now(), &format!("nonce-member-{i:010}"), &psign).unwrap();
        let err = auth.apply_devices(&cmd, &cmd.proof).unwrap_err();
        assert_eq!(err.code(), "not-allowed", "{}", op.name());
    }
    assert_eq!(auth.device_set_version(), version, "the device set did not change");
    assert!(auth.device_set().get("intruder").is_none());
    let refused = auth.audit_tail(20).unwrap().into_iter().filter(|l| l.actor == m.manager_device_id && l.refusal.as_deref() == Some("not-allowed")).count();
    assert_eq!(refused, 3, "each refusal is audited with the phone as actor");
}
