// SPDX-License-Identifier: MPL-2.0
//! CM-B8: the paired phone approves server changes through this PC (design `CLOUD-MANAGER.md` sections 4.3-4.4, slice B8).
//!
//! ```text
//! <home>/pc-repo/services.json         {"schema":1, "members":{"<phone>":[member..]}, "pending":[offer..], "nonces":{..}}
//! <home>/pc-repo/services-audit.jsonl  one line per offer, answer, refusal and relay outcome
//! GET  /v1/services                    -> {"enabled": bool, "hasKey": bool, "requests": [request..]}  (this phone's)
//! POST /v1/services/answer             -> {"state":"accepted"} | {"error": ".."}                       a [`ServicesAnswer`]
//! ```
//!
//! The flow, reusing REMOTE-APPROVE-1 (`approvals.rs`) and PUSH-1 notices:
//!
//! 1. **Membership.** [`super::PcRepo::add_phone_to_server`]: the PC (an admin of the server's manager) signs
//!    `devices.add {id, name, role, key}` for a paired phone with its OWN services key. The key added is the phone's
//!    REMOTE-APPROVE `approveKey` (its OS device key, which never leaves the phone). The role is `member` unless the person
//!    picks `admin`. The PC records the membership here.
//! 2. **Offer.** [`super::PcRepo::offer_services`]: a plan the Services app would show on the PC (op, subject, args, the
//!    plan and its `planSha256`) is offered to every member phone of that server whose role allows the op, with a
//!    `pc.services` notice whose route `services:<rid>` opens the phone's plan sheet. A member is never offered a
//!    `devices.*` change.
//! 3. **Answer.** The phone re-hashes the plan it shows, then signs the `battalionos-services-v1` message
//!    ([`SignedFields`]) with its own key, as ITS device id on that manager. The PC checks it ([`verify`]) the same way the
//!    manager will (so a bad answer gets a quick, plain refusal), takes the offer off the pending list (first come wins) and
//!    queues the signed command.
//! 4. **Relay.** [`super::PcRepo::relay_services_answers`] sends each queued command, byte for byte as the phone signed it,
//!    through a [`ManagerRelay`]: the PC's tunnel to the server (slice B4; until then a trait the host or a test fills). The
//!    manager's `DeviceSigned` verifies the PHONE's signature and writes the phone as the signer in its audit. The PC can not
//!    forge or alter the phone's approval: it holds no key of the phone's.
//!
//! A decline is not signed (it changes nothing on the server): it only closes the offer, and is audited here.

use battalion_services_api::canonical::plan_sha256;
use battalion_services_api::command::{CommandRequest, Op, Proof, Role};
use battalion_services_api::ids::{valid_subject, valid_token};
use battalion_services_api::message::{MessageError, SignedFields};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const SERVICES_FILE: &str = "services.json";
pub const AUDIT_FILE: &str = "services-audit.jsonl";
/// The notice kinds (the phone shows the first, and dismisses the shown one on the second).
pub const KIND_SERVICES: &str = "pc.services";
pub const KIND_SERVICES_CLOSED: &str = "pc.servicesClosed";
/// The trusted comment of the phone's minisign signature (any comment verifies; this one names what was signed).
pub const SIGN_COMMENT: &str = battalion_services_api::message::DOMAIN;
pub const APPROVE: &str = "approve";
pub const DECLINE: &str = "decline";

/// A phone's membership on one server's manager.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    /// The server (the Services app's target id).
    pub target: String,
    pub target_name: String,
    /// The manager's `instanceId` (every signature names it).
    pub instance_id: String,
    /// The phone's device id in that manager's device set.
    pub manager_device_id: String,
    pub role: Role,
    pub added_at: u64,
}

/// A plan the PC offers to its member phones: what the Services app's plan sheet shows on the PC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServicesOffer {
    /// The request id (also the manager's audit key). A token.
    pub rid: String,
    pub target: String,
    pub target_name: String,
    pub instance_id: String,
    /// The wire name of a signed op (`update`, `install`, ...).
    pub op: String,
    pub subject: String,
    #[serde(default)]
    pub args: Value,
    /// The plan as the manager answered it; the phone re-hashes it before it signs.
    pub plan: Value,
    pub plan_sha256: String,
    /// The sheet's title and lines ("Update Starbase 1.4.0 → 1.5.0", "Downtime: none", ...).
    pub title: String,
    #[serde(default)]
    pub lines: Vec<String>,
    /// When it was offered (ms since the epoch).
    pub at: u64,
}

/// One offer as a phone gets it: the offer plus that phone's id and role on the server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServicesRequest {
    #[serde(flatten)]
    pub offer: ServicesOffer,
    /// The phone's device id on that manager (what it signs as).
    pub device_id: String,
    pub role: Role,
}

/// The phone's answer. `signature` is the minisign signature (`.minisig` text) of [`signed_fields`]`.message()` by the
/// phone's key; empty for a decline.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServicesAnswer {
    pub rid: String,
    /// `approve` or `decline`.
    pub decision: String,
    /// When the phone signed it (ms since the epoch).
    pub at: u64,
    pub nonce: String,
    #[serde(default)]
    pub signature: String,
}

/// The exact fields the phone signs for `req` (and the manager rebuilds from the relayed command).
pub fn signed_fields(req: &ServicesRequest, at: u64, nonce: &str) -> Result<SignedFields, MessageError> {
    let f = SignedFields {
        instance_id: req.offer.instance_id.clone(),
        device_id: req.device_id.clone(),
        rid: req.offer.rid.clone(),
        op: Op::parse(&req.offer.op).ok_or(MessageError::Field("op"))?,
        subject: req.offer.subject.clone(),
        plan_sha256: req.offer.plan_sha256.clone(),
        at,
        nonce: nonce.into(),
    };
    f.check()?;
    Ok(f)
}

/// The command the PC relays for an approved request: the offer's op, subject, args and plan hash, with the phone's
/// signature as the proof.
pub fn relayed_command(req: &ServicesRequest, a: &ServicesAnswer) -> CommandRequest {
    CommandRequest {
        op: req.offer.op.clone(),
        subject: req.offer.subject.clone(),
        args: req.offer.args.clone(),
        plan_sha256: Some(req.offer.plan_sha256.clone()),
        proof: Proof::Signed { device_id: req.device_id.clone(), rid: req.offer.rid.clone(), at: a.at, nonce: a.nonce.clone(), signature: a.signature.clone() },
    }
}

/// The phone's device id on a manager, from its PC pairing id.
pub fn manager_device_id(phone: &str) -> String {
    format!("phone-{phone}")
}

/// The `devices.add` the PC signs to let a paired phone manage a server (unsigned; see [`sign_command`]).
pub fn phone_add_command(manager_device_id: &str, name: &str, role: Role, phone_key: &str) -> CommandRequest {
    CommandRequest {
        op: Op::DevicesAdd.name().into(),
        subject: manager_device_id.into(),
        args: json!({"id": manager_device_id, "name": name, "role": role, "key": phone_key.trim()}),
        plan_sha256: None,
        proof: Proof::None,
    }
}

/// Signs `cmd` as `device_id` (a command this PC sends with its own services key): sets `planSha256` and the
/// [`Proof::Signed`]. `sign` gets the exact message text and answers the minisign signature (the keystore's `sign`).
pub fn sign_command(cmd: &mut CommandRequest, instance_id: &str, device_id: &str, rid: &str, plan_sha256: &str, at: u64, nonce: &str, sign: &dyn Fn(&str) -> String) -> Result<(), MessageError> {
    let f = SignedFields {
        instance_id: instance_id.into(),
        device_id: device_id.into(),
        rid: rid.into(),
        op: Op::parse(&cmd.op).ok_or(MessageError::Field("op"))?,
        subject: cmd.subject.clone(),
        plan_sha256: plan_sha256.into(),
        at,
        nonce: nonce.into(),
    };
    let msg = f.message()?;
    cmd.plan_sha256 = Some(plan_sha256.into());
    cmd.proof = Proof::Signed { device_id: device_id.into(), rid: rid.into(), at, nonce: nonce.into(), signature: sign(&msg) };
    Ok(())
}

/// What the PC needs to sign as itself on a manager: its device id there and the keystore's `sign`.
pub struct PcSigner<'a> {
    pub device_id: &'a str,
    pub sign: &'a dyn Fn(&str) -> String,
}

/// The PC's way to a server's manager: its SSH tunnel (slice B4). Until B4 the host or a test fills it. Each call answers
/// the manager's result, or its refusal as a plain sentence.
pub trait ManagerRelay: Send + Sync {
    /// `plan` for `cmd` on `target`: the plan and its `planSha256`.
    fn plan(&self, target: &str, cmd: &CommandRequest) -> Result<(Value, String), String>;
    /// Sends the signed `cmd` to `target`'s manager as it is.
    fn apply(&self, target: &str, cmd: &CommandRequest) -> Result<Value, String>;
}

/// Why an answer was refused on the PC. Each has one fixed sentence; nothing else goes back to the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The phone is not a member of that server (never added, or removed, or the phone was revoked).
    NotMember,
    /// The phone's role on that server does not allow the op (a member never changes the device set).
    NotAllowed,
    /// The phone never registered its key.
    NoKey,
    BadDecision,
    BadSignature,
    /// The request is not pending: answered already (on the PC or another phone), or unknown.
    NotPending,
    /// The offer's plan does not hash to its `planSha256`.
    PlanMismatch,
    Expired,
    Replayed,
}

impl Refusal {
    pub fn message(&self) -> &'static str {
        match self {
            Refusal::NotMember => "this phone may not manage that server: let it manage the server from the Services app on the PC",
            Refusal::NotAllowed => "this phone's role on that server does not allow this change (a member cannot change who manages the server)",
            Refusal::NoKey => "this phone has not registered its key with the PC; open BattalionOS on the phone and try again",
            Refusal::BadDecision => "the answer is neither approve nor decline",
            Refusal::BadSignature => "the answer's signature does not match this phone's key; nothing was sent to the server",
            Refusal::NotPending => "this request was already answered, on the PC or another phone",
            Refusal::PlanMismatch => "the plan does not match its hash; nothing was sent to the server",
            Refusal::Expired => "the answer is too old or from the future (check the phone's clock); answer again",
            Refusal::Replayed => "this answer was already used; answer again",
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            Refusal::NotPending => 409,
            Refusal::BadDecision => 400,
            _ => 403,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NotMember => "not-member",
            Refusal::NotAllowed => "not-allowed",
            Refusal::NoKey => "no-key",
            Refusal::BadDecision => "bad-decision",
            Refusal::BadSignature => "bad-signature",
            Refusal::NotPending => "not-pending",
            Refusal::PlanMismatch => "plan-mismatch",
            Refusal::Expired => "expired",
            Refusal::Replayed => "replayed",
        }
    }
}

fn signature_holds(key: &str, message: &str, signature: &str) -> bool {
    let Ok(pk) = minisign_verify::PublicKey::from_base64(key.trim()) else { return false };
    let Ok(sig) = minisign_verify::Signature::decode(signature) else { return false };
    pk.verify(message.as_bytes(), &sig, false).is_ok()
}

/// Whether `role` may sign `op` on a manager (the manager checks again; this keeps the PC from offering what it would refuse).
pub fn role_allows(role: Role, op: &str) -> bool {
    Op::parse(op).is_some_and(|o| o.is_signed() && role.allows(o))
}

/// Every check before the PC relays an answer of a phone. `member` is the phone's membership on the offer's server (`None`
/// when it has none); `key` its registered key; `pending` the offer the answer names; `seen` whether the nonce was used.
/// Pure. On approve answers the request to relay; on decline `None`.
#[allow(clippy::too_many_arguments)]
pub fn verify(member: Option<&Member>, key: Option<&str>, pending: Option<&ServicesOffer>, a: &ServicesAnswer, seen: bool, now: u64, window_ms: u64) -> Result<Option<ServicesRequest>, Refusal> {
    let pending = pending.ok_or(Refusal::NotPending)?;
    let member = member.filter(|m| m.target == pending.target && m.instance_id == pending.instance_id).ok_or(Refusal::NotMember)?;
    if a.decision != APPROVE && a.decision != DECLINE {
        return Err(Refusal::BadDecision);
    }
    if !role_allows(member.role, &pending.op) {
        return Err(Refusal::NotAllowed);
    }
    let req = ServicesRequest { offer: pending.clone(), device_id: member.manager_device_id.clone(), role: member.role };
    if a.decision == DECLINE {
        return Ok(None);
    }
    let key = key.ok_or(Refusal::NoKey)?;
    let msg = signed_fields(&req, a.at, &a.nonce).map_err(|e| if e == MessageError::Field("nonce") { Refusal::Replayed } else { Refusal::BadSignature })?.message().map_err(|_| Refusal::BadSignature)?;
    if !signature_holds(key, &msg, &a.signature) {
        return Err(Refusal::BadSignature);
    }
    if plan_sha256(&pending.plan) != pending.plan_sha256 {
        return Err(Refusal::PlanMismatch);
    }
    if a.at.abs_diff(now) > window_ms {
        return Err(Refusal::Expired);
    }
    if seen {
        return Err(Refusal::Replayed);
    }
    Ok(Some(req))
}

/// One pending offer and the phones its notice went to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    #[serde(flatten)]
    pub offer: ServicesOffer,
    #[serde(default)]
    pub devices: Vec<String>,
}

/// A verified approval waiting to be relayed to the server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Relayed {
    pub rid: String,
    pub target: String,
    pub target_name: String,
    /// The phone's PC pairing id and name.
    pub device_id: String,
    pub device_name: String,
    pub command: CommandRequest,
    pub at: u64,
}

/// One audit line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub at: u64,
    #[serde(default)]
    pub rid: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub op: String,
    #[serde(default)]
    pub subject: String,
    /// `approve` | `decline` | empty.
    #[serde(default)]
    pub decision: String,
    /// `phone` or `pc`.
    pub by: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    /// member-added | offered | accepted | declined | relayed | failed | refused:<code> | dropped:<why> | closed
    pub outcome: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    schema: u32,
    #[serde(default)]
    members: BTreeMap<String, Vec<Member>>,
    #[serde(default)]
    pending: Vec<Pending>,
    #[serde(default)]
    nonces: BTreeMap<String, u64>,
}

/// `<dir>/services.json` in memory, written on every change; the relay queue is memory only (the host drains it).
pub struct Services {
    path: PathBuf,
    audit: PathBuf,
    members: BTreeMap<String, Vec<Member>>,
    pending: Vec<Pending>,
    nonces: BTreeMap<String, u64>,
    queue: Vec<Relayed>,
}

impl Services {
    pub fn load(dir: &Path) -> Services {
        let path = dir.join(SERVICES_FILE);
        let f: File = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Services { path, audit: dir.join(AUDIT_FILE), members: f.members, pending: f.pending, nonces: f.nonces, queue: Vec::new() }
    }

    fn save(&self) -> io::Result<()> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let f = File { schema: 1, members: self.members.clone(), pending: self.pending.clone(), nonces: self.nonces.clone() };
        crate::store::write_atomic(&self.path, (serde_json::to_string_pretty(&f).unwrap() + "\n").as_bytes())
    }

    pub fn audit(&self, e: &AuditEntry) {
        if let Some(d) = self.audit.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.audit) {
            let _ = writeln!(f, "{}", serde_json::to_string(e).unwrap_or_default());
        }
    }

    /// The newest `limit` audit lines, newest first.
    pub fn audit_log(&self, limit: usize) -> Vec<AuditEntry> {
        let text = std::fs::read_to_string(&self.audit).unwrap_or_default();
        text.lines().rev().filter_map(|l| serde_json::from_str(l).ok()).take(limit).collect()
    }

    /// Records (or replaces, by target) a phone's membership.
    pub fn add_member(&mut self, phone: &str, m: Member) -> io::Result<()> {
        let list = self.members.entry(phone.into()).or_default();
        list.retain(|x| x.target != m.target);
        list.push(m);
        self.save()
    }

    /// Forgets a phone's membership on `target` (after an admin removed it from the manager). `true` when it had one.
    pub fn remove_member(&mut self, phone: &str, target: &str) -> io::Result<bool> {
        let Some(list) = self.members.get_mut(phone) else { return Ok(false) };
        let before = list.len();
        list.retain(|m| m.target != target);
        let gone = list.len() != before;
        if list.is_empty() {
            self.members.remove(phone);
        }
        if gone {
            self.queue.retain(|r| !(r.device_id == phone && r.target == target));
            self.save()?;
        }
        Ok(gone)
    }

    pub fn members(&self) -> &BTreeMap<String, Vec<Member>> {
        &self.members
    }

    pub fn member(&self, phone: &str, target: &str) -> Option<&Member> {
        self.members.get(phone)?.iter().find(|m| m.target == target)
    }

    /// The phones that are members of `target` and whose role allows `op`.
    pub fn phones_for(&self, target: &str, op: &str) -> Vec<String> {
        self.members.iter().filter(|(_, l)| l.iter().any(|m| m.target == target && role_allows(m.role, op))).map(|(p, _)| p.clone()).collect()
    }

    /// Adds (or replaces, by rid) a pending offer.
    pub fn offer(&mut self, offer: ServicesOffer, devices: Vec<String>) -> io::Result<()> {
        self.pending.retain(|p| p.offer.rid != offer.rid);
        self.pending.push(Pending { offer, devices });
        self.save()
    }

    pub fn pending(&self, rid: &str) -> Option<&Pending> {
        self.pending.iter().find(|p| p.offer.rid == rid)
    }

    pub fn list(&self) -> Vec<ServicesOffer> {
        self.pending.iter().map(|p| p.offer.clone()).collect()
    }

    /// The offers `phone` may answer: those of servers it is a member of, with an op its role allows.
    pub fn list_for(&self, phone: &str) -> Vec<ServicesRequest> {
        self.pending
            .iter()
            .filter_map(|p| {
                let m = self.member(phone, &p.offer.target).filter(|m| m.instance_id == p.offer.instance_id && role_allows(m.role, &p.offer.op))?;
                Some(ServicesRequest { offer: p.offer.clone(), device_id: m.manager_device_id.clone(), role: m.role })
            })
            .collect()
    }

    pub fn close(&mut self, rid: &str) -> io::Result<Option<Pending>> {
        let Some(i) = self.pending.iter().position(|p| p.offer.rid == rid) else { return Ok(None) };
        let p = self.pending.remove(i);
        self.save()?;
        Ok(Some(p))
    }

    /// Checks `a` from `phone` ([`verify`]); on success records the nonce, takes the offer off the pending list and (on
    /// approve) queues the signed command. Every outcome is audited. Answers the approved command, or `None` on decline.
    pub fn answer(&mut self, phone: &str, phone_name: &str, key: Option<&str>, a: &ServicesAnswer, now: u64, window_ms: u64) -> Result<Option<Relayed>, Refusal> {
        self.nonces.retain(|_, exp| *exp > now);
        let seen = self.nonces.contains_key(&a.nonce);
        let pending = self.pending(&a.rid).map(|p| p.offer.clone());
        let member = pending.as_ref().and_then(|p| self.member(phone, &p.target).cloned());
        let entry = |outcome: String| AuditEntry {
            at: now,
            rid: a.rid.clone(),
            target: pending.as_ref().map(|p| p.target.clone()).unwrap_or_default(),
            op: pending.as_ref().map(|p| p.op.clone()).unwrap_or_default(),
            subject: pending.as_ref().map(|p| p.subject.clone()).unwrap_or_default(),
            decision: a.decision.clone(),
            by: "phone".into(),
            device_id: phone.into(),
            device_name: phone_name.into(),
            outcome,
            detail: String::new(),
        };
        let req = match verify(member.as_ref(), key, pending.as_ref(), a, seen, now, window_ms) {
            Ok(r) => r,
            Err(r) => {
                self.audit(&entry(format!("refused:{}", r.code())));
                return Err(r);
            }
        };
        if a.decision == APPROVE {
            self.nonces.insert(a.nonce.clone(), a.at.max(now) + window_ms);
        }
        self.pending.retain(|p| p.offer.rid != a.rid);
        let _ = self.save();
        let Some(req) = req else {
            self.audit(&entry("declined".into()));
            return Ok(None);
        };
        let r = Relayed { rid: a.rid.clone(), target: req.offer.target.clone(), target_name: req.offer.target_name.clone(), device_id: phone.into(), device_name: phone_name.into(), command: relayed_command(&req, a), at: now };
        self.queue.push(r.clone());
        self.audit(&entry("accepted".into()));
        Ok(Some(r))
    }

    /// The approvals not yet relayed (the queue empties).
    pub fn take_queue(&mut self) -> Vec<Relayed> {
        std::mem::take(&mut self.queue)
    }

    /// The phone was revoked: its memberships are forgotten and its queued approvals rejected (audited); how many.
    pub fn drop_device(&mut self, phone: &str, why: &str, now: u64) -> usize {
        let (gone, keep): (Vec<Relayed>, Vec<Relayed>) = std::mem::take(&mut self.queue).into_iter().partition(|r| r.device_id == phone);
        self.queue = keep;
        for r in &gone {
            self.audit(&AuditEntry { at: now, rid: r.rid.clone(), target: r.target.clone(), op: r.command.op.clone(), subject: r.command.subject.clone(), decision: APPROVE.into(), by: "phone".into(), device_id: r.device_id.clone(), device_name: r.device_name.clone(), outcome: format!("dropped:{why}"), detail: String::new() });
        }
        if self.members.remove(phone).is_some() {
            let _ = self.save();
        }
        gone.len()
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.members.clear();
        self.pending.clear();
        self.queue.clear();
        self.save()
    }
}

/// An offer's fields are well formed: a token rid, ids, a signed op, a subject, a plan whose hash holds.
pub fn check_offer(o: &ServicesOffer) -> Result<(), String> {
    if !valid_token(&o.rid) || !valid_token(&o.target) || !valid_token(&o.instance_id) {
        return Err("the request id, server or manager id is not valid".into());
    }
    if !Op::parse(&o.op).is_some_and(|op| op.is_signed()) {
        return Err(format!("'{}' is not a change a phone can approve", o.op));
    }
    if !valid_subject(&o.subject) && !o.subject.is_empty() {
        return Err("the subject is not valid".into());
    }
    if plan_sha256(&o.plan) != o.plan_sha256 {
        return Err("the plan does not match its hash".into());
    }
    if o.title.trim().is_empty() {
        return Err("a request needs a title".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::armory::devicekey::DeviceKey;

    const HOUR: u64 = 3_600_000;
    const N1: &str = "nonce-0000000000000001";

    fn member(role: Role) -> Member {
        Member { target: "srv".into(), target_name: "My server".into(), instance_id: "mgr-1".into(), manager_device_id: "phone-d1".into(), role, added_at: 1 }
    }

    fn offer(op: &str) -> ServicesOffer {
        let plan = json!({"op": op, "service": "starbase", "to": "1.5.0"});
        ServicesOffer { rid: "r1".into(), target: "srv".into(), target_name: "My server".into(), instance_id: "mgr-1".into(), op: op.into(), subject: "starbase".into(), args: json!({"version": "1.5.0"}), plan_sha256: plan_sha256(&plan), plan, title: "Update Starbase".into(), lines: vec![], at: 1 }
    }

    fn signed(k: &DeviceKey, m: &Member, o: &ServicesOffer, decision: &str, at: u64, nonce: &str) -> ServicesAnswer {
        let req = ServicesRequest { offer: o.clone(), device_id: m.manager_device_id.clone(), role: m.role };
        let mut a = ServicesAnswer { rid: o.rid.clone(), decision: decision.into(), at, nonce: nonce.into(), signature: String::new() };
        if decision == APPROVE {
            a.signature = k.sign(signed_fields(&req, at, nonce).unwrap().message().unwrap().as_bytes(), SIGN_COMMENT);
        }
        a
    }

    #[test]
    fn a_good_answer_passes_and_every_change_fails() {
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let (m, o) = (member(Role::Member), offer("update"));
        let a = signed(&k, &m, &o, APPROVE, 5_000, N1);
        let req = verify(Some(&m), Some(&key), Some(&o), &a, false, 5_000, HOUR).unwrap().unwrap();
        let cmd = relayed_command(&req, &a);
        assert_eq!((cmd.op.as_str(), cmd.plan_sha256.as_deref()), ("update", Some(o.plan_sha256.as_str())));
        assert!(matches!(&cmd.proof, Proof::Signed { device_id, .. } if device_id == "phone-d1"));
        // The PC swaps the plan hash (another plan) after the phone signed.
        let swapped = ServicesOffer { plan_sha256: "cd".repeat(32), ..o.clone() };
        assert_eq!(verify(Some(&m), Some(&key), Some(&swapped), &a, false, 5_000, HOUR), Err(Refusal::BadSignature));
        // Another phone's key, a junk signature.
        let other = DeviceKey::generate().unwrap().public_line();
        assert_eq!(verify(Some(&m), Some(&other), Some(&o), &a, false, 5_000, HOUR), Err(Refusal::BadSignature));
        assert_eq!(verify(Some(&m), Some(&key), Some(&o), &ServicesAnswer { signature: "junk".into(), ..a.clone() }, false, 5_000, HOUR), Err(Refusal::BadSignature));
        // Too late, replayed, no key, not pending, not a member, another manager.
        assert_eq!(verify(Some(&m), Some(&key), Some(&o), &a, false, 5_000 + HOUR + 1, HOUR), Err(Refusal::Expired));
        assert_eq!(verify(Some(&m), Some(&key), Some(&o), &a, true, 5_000, HOUR), Err(Refusal::Replayed));
        assert_eq!(verify(Some(&m), None, Some(&o), &a, false, 5_000, HOUR), Err(Refusal::NoKey));
        assert_eq!(verify(Some(&m), Some(&key), None, &a, false, 5_000, HOUR), Err(Refusal::NotPending));
        assert_eq!(verify(None, Some(&key), Some(&o), &a, false, 5_000, HOUR), Err(Refusal::NotMember));
        let elsewhere = Member { instance_id: "mgr-2".into(), ..m.clone() };
        assert_eq!(verify(Some(&elsewhere), Some(&key), Some(&o), &a, false, 5_000, HOUR), Err(Refusal::NotMember));
        assert_eq!(verify(Some(&m), Some(&key), Some(&o), &ServicesAnswer { decision: "maybe".into(), ..a }, false, 5_000, HOUR), Err(Refusal::BadDecision));
    }

    #[test]
    fn a_member_is_never_offered_nor_relays_a_device_set_change() {
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let o = offer("devices.add");
        let m = member(Role::Member);
        let a = signed(&k, &m, &o, APPROVE, 5_000, N1);
        assert_eq!(verify(Some(&m), Some(&key), Some(&o), &a, false, 5_000, HOUR), Err(Refusal::NotAllowed));
        let admin = member(Role::Admin);
        let a = signed(&k, &admin, &o, APPROVE, 5_000, N1);
        assert!(verify(Some(&admin), Some(&key), Some(&o), &a, false, 5_000, HOUR).unwrap().is_some());

        let dir = tempfile::tempdir().unwrap();
        let mut s = Services::load(dir.path());
        s.add_member("d1", member(Role::Member)).unwrap();
        s.add_member("d2", Member { manager_device_id: "phone-d2".into(), ..member(Role::Admin) }).unwrap();
        assert_eq!(s.phones_for("srv", "update"), vec!["d1".to_string(), "d2".to_string()]);
        assert_eq!(s.phones_for("srv", "devices.add"), vec!["d2".to_string()]);
        s.offer(o, vec!["d2".into()]).unwrap();
        assert!(s.list_for("d1").is_empty(), "a member does not see a device-set change");
        assert_eq!(s.list_for("d2")[0].device_id, "phone-d2");
    }

    #[test]
    fn first_answer_wins_a_decline_relays_nothing_and_revoke_drops_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let m = member(Role::Member);
        let mut s = Services::load(dir.path());
        s.add_member("d1", m.clone()).unwrap();
        s.offer(offer("update"), vec!["d1".into()]).unwrap();
        assert_eq!(Services::load(dir.path()).list_for("d1").len(), 1, "kept across a restart");
        let a = signed(&k, &m, &offer("update"), APPROVE, 5_000, N1);
        let r = s.answer("d1", "Pixel", Some(&key), &a, 5_000, HOUR).unwrap().unwrap();
        assert_eq!(r.command.op, "update");
        assert!(s.list().is_empty());
        assert_eq!(s.answer("d1", "Pixel", Some(&key), &a, 5_001, HOUR), Err(Refusal::NotPending));
        s.offer(offer("update"), vec!["d1".into()]).unwrap();
        assert_eq!(s.answer("d1", "Pixel", Some(&key), &a, 5_002, HOUR), Err(Refusal::Replayed));
        // Decline: no signature, nothing queued.
        let d = ServicesAnswer { rid: "r1".into(), decision: DECLINE.into(), at: 5_003, nonce: "nonce-0000000000000002".into(), signature: String::new() };
        assert_eq!(s.answer("d1", "Pixel", None, &d, 5_003, HOUR), Ok(None));
        assert_eq!(s.drop_device("d1", "revoked", 5_004), 1);
        assert!(s.take_queue().is_empty() && s.member("d1", "srv").is_none());
        let outcomes: Vec<String> = s.audit_log(10).into_iter().map(|e| e.outcome).collect();
        assert_eq!(outcomes, ["dropped:revoked", "declined", "refused:replayed", "refused:not-pending", "accepted"]);
    }

    #[test]
    fn an_offer_whose_plan_does_not_hash_is_refused() {
        let mut o = offer("update");
        assert_eq!(check_offer(&o), Ok(()));
        o.plan = json!({"other": true});
        assert!(check_offer(&o).is_err());
        assert!(check_offer(&offer("start")).is_err(), "a session op is not approved by signature");
    }
}
