// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPROVE-1: approve or decline a personal app install or update from a paired phone.
//!
//! ```text
//! <home>/pc-repo/approvals.json         {"schema":1, "pending":[request..], "nonces":{"<nonce>": expiresAt}}
//! <home>/pc-repo/approvals-audit.jsonl  one line per decision or refusal: who, what, when, the outcome
//! devices.json  approveInstalls / approveKey   the per-device switch (on by default, OS-APPROVE-REMOTE-1) and the phone's own public key
//! GET  /v1/approvals              -> {"enabled": bool, "approvals": [request..]}   (this device's, only when its switch is on)
//! POST /v1/approvals/key {"key"}  -> registers the phone's OS device key (minisign public line); set once per pairing
//! POST /v1/approvals/answer       -> {"state":"accepted"} | {"error": ".."}         a [`SignedAnswer`]
//! ```
//!
//! The flow: the PC's personal app prompt ([`super::super::personal`]) is also offered to every paired phone whose
//! "Approve installs from this phone" switch is on ([`super::PcRepo::offer_approval`]), with a notice that opens the
//! approval sheet. The phone signs its decision with its own OS device key ([`super::super::devicekey`]: the phone never
//! gets a key of the PC's, and its key never leaves the phone). The signature covers [`message`]: the device, the request
//! id, the app id, the version, the package sha256, the decision, the time and a nonce. The PC accepts it only when
//! [`verify`] passes: the device is paired and its switch is on, its key is registered, the signature holds, the request
//! is pending, the app, version and hash match, the time is inside `pcRepo.approvalWindowMs` (1 hour) and the nonce is new.
//! An accepted answer leaves the pending list at once (first come wins: the PC's own click and every other phone then find
//! it answered) and waits in a queue the desktop host drains ([`super::PcRepo::take_remote_answers`]); the host installs
//! exactly as the PC's own Install does (the PC signs with its own key). Revoking the phone or turning its switch off
//! drops its queued answers before they are acted on.
//!
//! OS-APPROVE-REMOTE-1: the queue holds every kind of PC approval, not only installs. [`ApprovalRequest::kind`] names it:
//! `new` / `update` (a personal app, gated by the device's "Approve installs from this phone", on by default since this ticket), [`KIND_ACTION`] (an agent's
//! write action on an app, the agent's app-action tool, which also carries Services plans: CM-UI2 previews) and [`KIND_GRANT`] (an
//! app asking the OS for a capability, such as `net.request_origin`); the last two are gated by the device's "Approve app
//! requests from this phone" (on by default) and the PC's `pcRepo.remoteApprovals` (on by default; off = no phone sees any
//! approval). For those kinds `version` holds the action (or capability) name and `sha256` the hash of the exact arguments
//! ([`args_hash`]: the action, its arguments and the plan the prompt shows), so the signed message binds the answer to the
//! request id and to what the phone showed; the phone hashes what it shows again before it signs. Every request expires
//! ([`ApprovalRequest::expires_at`]): an expired one is no longer listed and an answer to it is refused.
//!
//! No auto-approve exists. A design note only: a later `approveRule` per device (for example "updates that ask for no new
//! permissions") would be checked here, before an offer is sent, and never for a new app or new permissions.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const APPROVALS_FILE: &str = "approvals.json";
pub const AUDIT_FILE: &str = "approvals-audit.jsonl";
/// The notice kinds of an approval (the phone shows the first, and dismisses the shown one on the second).
pub const KIND_APPROVAL: &str = "pc.approval";
pub const KIND_APPROVAL_CLOSED: &str = "pc.approvalClosed";
/// COLL-SYNC-4: the request kind of "<device> wants to sync your <collection>" (beside `new` and `update`). Its answer sets the
/// collection consent (`collections.rs`) and is never handed to the host's installer queue. The signed fields carry: `appId` the
/// requesting app, `version` the collection slug, `sha256` [`super::collections::binding`] (device and slug), so a signature
/// answers exactly that device's request for that collection.
pub const KIND_COLLECTION_SYNC: &str = "collection.sync";
/// The first line of every signed message (a signature for anything else never passes).
pub const DOMAIN: &str = "battalionos-approval-v1";
pub const APPROVE: &str = "approve";
pub const DECLINE: &str = "decline";

/// What the phone's approval sheet shows: the PC prompt's facts. An update carries only the permission diff.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    pub rid: String,
    pub app_id: String,
    pub name: String,
    /// The agent that made it (the maker).
    pub agent: String,
    pub version: String,
    /// `new` or `update`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// A new app: every permission it asks for. Empty for an update (see the diff).
    #[serde(default)]
    pub permissions: Vec<String>,
    /// An update: the permissions it asks for that the installed version does not have.
    #[serde(default)]
    pub added_permissions: Vec<String>,
    /// An update: the permissions the installed version has that this one drops.
    #[serde(default)]
    pub removed_permissions: Vec<String>,
    /// COLL-SYNC-2: the titles of the collections this version declares.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<String>,
    /// COLL-SYNC-4: a `collection.sync` request: the records the PC holds in that collection now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records: Option<u64>,
    /// The package's sha256 (what the PC installs on approve).
    pub sha256: String,
    /// When it was offered (ms since the epoch).
    pub at: u64,
    /// OS-APPROVE-REMOTE-1: after this (ms since the epoch) the request is no longer offered and an answer is refused. 0 = set
    /// by [`Approvals::offer`] from `pcRepo.approvalRequestTtlMs`.
    #[serde(default)]
    pub expires_at: u64,
    /// OS-APPROVE-REMOTE-1 (action, grant): the prompt's title ("Add events").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// OS-APPROVE-REMOTE-1 (action, grant): the exact arguments, as the PC prompt shows them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<serde_json::Value>,
    /// OS-APPROVE-REMOTE-1 (action): the plan the app answered (CM-UI2), as the PC prompt shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<serde_json::Value>,
    /// OS-APPROVE-REMOTE-1 (action): why the app could not answer the plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_error: Option<String>,
    /// OS-APPROVE-REMOTE-1 (action): the plan is still asked; only Decline works until it is in (the request is offered again).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan_pending: bool,
}

/// OS-APPROVE-REMOTE-1: an agent's write action on an app (the CAL-AGENT-1 prompt).
pub const KIND_ACTION: &str = "action";
/// OS-APPROVE-REMOTE-1: an app asks the OS for a capability (the OS-GAP-NET-1 origin prompt).
pub const KIND_GRANT: &str = "grant";

/// OS-APPROVE-REMOTE-1: which device switch gates a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// "Approve installs from this phone" (personal app installs and updates; on by default unless the owner turned it off).
    Installs,
    /// "Approve app requests from this phone" (actions, grants and any later kind; on by default).
    Requests,
}

/// The gate of a request kind. Anything that is not an install is a request: a new kind reaches the phone with no extra code.
pub fn gate_of(kind: &str) -> Gate {
    match kind {
        "new" | "update" => Gate::Installs,
        _ => Gate::Requests,
    }
}

/// JSON with every object's keys sorted, no spaces: the same value gives the same bytes on the PC and the phone.
pub fn canonical_json(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let body: Vec<String> = keys.into_iter().map(|k| format!("{}:{}", Value::String(k.clone()), canonical_json(&m[k]))).collect();
            format!("{{{}}}", body.join(","))
        }
        Value::Array(a) => format!("[{}]", a.iter().map(canonical_json).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// OS-APPROVE-REMOTE-1: the hash an action or grant answer is bound to: sha256 over the kind, the app, the action, the exact
/// arguments, the plan and the plan's error, as canonical JSON.
pub fn args_hash(kind: &str, app_id: &str, action: &str, args: Option<&serde_json::Value>, plan: Option<&serde_json::Value>, plan_error: Option<&str>) -> String {
    let v = serde_json::json!({"kind": kind, "app": app_id, "action": action, "args": args, "plan": plan, "planError": plan_error});
    crate::armory::sha256_hex(canonical_json(&v).as_bytes())
}

impl ApprovalRequest {
    /// The request for a PC prompt. `before` is the installed version's permissions (an update), `None` for a new app.
    pub fn of(rid: &str, app_id: &str, name: &str, agent: &str, version: &str, from: Option<&str>, permissions: &[String], before: Option<&[String]>, sha256: &str, at: u64) -> ApprovalRequest {
        let (kind, perms, added, removed) = match before {
            None => ("new", permissions.to_vec(), Vec::new(), Vec::new()),
            Some(b) => (
                "update",
                Vec::new(),
                permissions.iter().filter(|p| !b.contains(p)).cloned().collect(),
                b.iter().filter(|p| !permissions.contains(p)).cloned().collect(),
            ),
        };
        ApprovalRequest { rid: rid.into(), app_id: app_id.into(), name: name.into(), agent: agent.into(), version: version.into(), kind: kind.into(), from: from.map(str::to_string), permissions: perms, added_permissions: added, removed_permissions: removed, sha256: sha256.into(), at, ..Default::default() }
    }

    /// OS-APPROVE-REMOTE-1: the request for a write action's prompt (or a grant: `kind` [`KIND_GRANT`], `action` the capability).
    /// `sha256` is [`args_hash`] of what the prompt shows.
    #[allow(clippy::too_many_arguments)]
    pub fn request(kind: &str, rid: &str, app_id: &str, name: &str, agent: &str, action: &str, title: &str, args: Option<serde_json::Value>, plan: Option<serde_json::Value>, plan_error: Option<String>, plan_pending: bool, at: u64, expires_at: u64) -> ApprovalRequest {
        let sha256 = args_hash(kind, app_id, action, args.as_ref(), plan.as_ref(), plan_error.as_deref());
        ApprovalRequest { rid: rid.into(), app_id: app_id.into(), name: name.into(), agent: agent.into(), version: action.into(), kind: kind.into(), sha256, at, expires_at, title: title.into(), args, plan, plan_error, plan_pending, ..Default::default() }
    }

    /// OS-APPROVE-REMOTE-1: the hash still matches what the request shows (always true for an install: its hash is the package's).
    pub fn shows_what_it_hashes(&self) -> bool {
        // COLL-SYNC-4: a `collection.sync` hash is the PC's own binding of device and slug (`collections::binding`), set when the
        // PC offered it from its consent store; there are no shown arguments to hash again.
        gate_of(&self.kind) == Gate::Installs || self.kind == KIND_COLLECTION_SYNC || self.sha256 == args_hash(&self.kind, &self.app_id, &self.version, self.args.as_ref(), self.plan.as_ref(), self.plan_error.as_deref())
    }

    /// OS-APPROVE-REMOTE-1: past its expiry.
    pub fn expired(&self, now: u64) -> bool {
        self.expires_at != 0 && now > self.expires_at
    }
}

/// CRYPTO-TAG-1: the [`SignedAnswer`] format version this build writes and reads; an absent `v` is this version.
pub const ANSWER_V1: u32 = 1;

/// The phone's signed decision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SignedAnswer {
    /// CRYPTO-TAG-1: the format version (which [`message`] and signature scheme). Absent = 1 (answers before the tag);
    /// an unknown version is refused. Not part of the v1 signed message: v1's own domain line (`-v1`) names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<u32>,
    pub rid: String,
    pub app_id: String,
    pub version: String,
    pub sha256: String,
    /// `approve` or `decline`.
    pub decision: String,
    /// When the phone signed it (ms since the epoch).
    pub at: u64,
    pub nonce: String,
    /// A minisign signature (the `.minisig` text) of [`message`] by the phone's OS device key.
    pub signature: String,
}

/// The exact bytes the phone signs (and the PC verifies) for `device`.
pub fn message(device: &str, a: &SignedAnswer) -> String {
    format!("{DOMAIN}\n{device}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n", a.rid, a.app_id, a.version, a.sha256, a.decision, a.at, a.nonce)
}

/// A nonce: 16 to 64 of `[A-Za-z0-9_-]`.
pub fn valid_nonce(n: &str) -> bool {
    (16..=64).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A fresh random nonce (32 symbols).
pub fn new_nonce() -> String {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("OS random source");
    const A: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    b.iter().map(|x| A[(x & 31) as usize] as char).collect()
}

/// Why an answer was refused. Each has one fixed sentence; nothing else goes back to the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The device's switch for this kind is off, remote approvals are off on the PC, or the device is not paired.
    NotAllowed,
    /// The phone never registered its key.
    NoKey,
    BadDecision,
    BadSignature,
    /// The request is not pending: answered already (on the PC or another phone), or unknown.
    NotPending,
    /// The app, version or package hash differ from the pending request.
    Mismatch,
    /// Outside the time window.
    Expired,
    /// The nonce was used.
    Replayed,
}

impl Refusal {
    pub fn message(&self) -> &'static str {
        match self {
            Refusal::NotAllowed => "this phone may not answer this request: turn it on in Settings > Your phone on the PC",
            Refusal::NoKey => "this phone has not registered its key with the PC; open BattalionOS on the phone and try again",
            Refusal::BadDecision => "the answer is neither approve nor decline",
            Refusal::BadSignature => "the answer's signature does not match this phone's key; nothing was installed",
            Refusal::NotPending => "this request was already answered, on the PC or another phone",
            Refusal::Mismatch => "the answer does not match the request (the app, version, package or arguments changed); nothing was done",
            Refusal::Expired => "the request expired, or the answer is too old or from the future (check the phone's clock)",
            Refusal::Replayed => "this answer was already used; answer again",
        }
    }

    /// The HTTP status the server answers with.
    pub fn status(&self) -> u16 {
        match self {
            Refusal::NotPending => 409,
            Refusal::BadDecision => 400,
            _ => 403,
        }
    }

    /// The audit word.
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NotAllowed => "not-allowed",
            Refusal::NoKey => "no-key",
            Refusal::BadDecision => "bad-decision",
            Refusal::BadSignature => "bad-signature",
            Refusal::NotPending => "not-pending",
            Refusal::Mismatch => "mismatch",
            Refusal::Expired => "expired",
            Refusal::Replayed => "replayed",
        }
    }
}

/// A key line the PC accepts: a minisign ed25519 public key.
pub fn valid_key(key: &str) -> bool {
    key.len() <= 128 && minisign_verify::PublicKey::from_base64(key.trim()).is_ok()
}

/// Every check before the PC acts on an answer of `device`. `allowed` is the device's switch (false also when it is not
/// paired); `key` its registered public key; `pending` the request the answer names, if it is pending; `seen` whether the
/// nonce was used. Pure: the caller records the nonce and takes the request off the pending list when this passes.
pub fn verify(device: &str, allowed: bool, key: Option<&str>, pending: Option<&ApprovalRequest>, a: &SignedAnswer, seen: bool, now: u64, window_ms: u64) -> Result<(), Refusal> {
    if !allowed {
        return Err(Refusal::NotAllowed);
    }
    let key = key.ok_or(Refusal::NoKey)?;
    if a.v.unwrap_or(ANSWER_V1) != ANSWER_V1 {
        return Err(Refusal::BadSignature); // a format this PC cannot check: never accepted
    }
    if a.decision != APPROVE && a.decision != DECLINE {
        return Err(Refusal::BadDecision);
    }
    let pk = minisign_verify::PublicKey::from_base64(key.trim()).map_err(|_| Refusal::NoKey)?;
    let sig = minisign_verify::Signature::decode(&a.signature).map_err(|_| Refusal::BadSignature)?;
    pk.verify(message(device, a).as_bytes(), &sig, false).map_err(|_| Refusal::BadSignature)?;
    let req = pending.ok_or(Refusal::NotPending)?;
    if req.rid != a.rid || req.app_id != a.app_id || req.version != a.version || req.sha256 != a.sha256 || !req.shows_what_it_hashes() {
        return Err(Refusal::Mismatch);
    }
    if a.decision == APPROVE && req.plan_pending {
        return Err(Refusal::Mismatch); // the plan is not in: only Decline (the request is offered again with the plan)
    }
    if req.expired(now) || a.at.abs_diff(now) > window_ms {
        return Err(Refusal::Expired);
    }
    if !valid_nonce(&a.nonce) || seen {
        return Err(Refusal::Replayed);
    }
    Ok(())
}

/// One pending request and the devices its notice went to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    #[serde(flatten)]
    pub request: ApprovalRequest,
    #[serde(default)]
    pub devices: Vec<String>,
}

/// A verified answer waiting for the desktop host to act on it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAnswer {
    pub rid: String,
    pub app_id: String,
    pub version: String,
    pub approve: bool,
    pub device_id: String,
    pub device_name: String,
    pub at: u64,
    /// OS-APPROVE-REMOTE-1: the request's kind (how the host acts on it).
    #[serde(default)]
    pub kind: String,
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    schema: u32,
    #[serde(default)]
    pending: Vec<Pending>,
    #[serde(default)]
    nonces: BTreeMap<String, u64>,
}

/// `<dir>/approvals.json` in memory, written on every change; the queue of accepted answers is memory only (the host
/// drains it within `armory.inboxPollMs`).
pub struct Approvals {
    path: PathBuf,
    audit: PathBuf,
    pending: Vec<Pending>,
    nonces: BTreeMap<String, u64>,
    answers: Vec<RemoteAnswer>,
}

/// One audit line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub at: u64,
    pub rid: String,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub version: String,
    /// `approve` | `decline` | empty (an offer, a close).
    #[serde(default)]
    pub decision: String,
    /// `phone` or `pc`.
    pub by: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    /// offered | accepted | installed | handed | declined | failed | expired | refused:<code> | dropped:<why> | closed
    pub outcome: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl Approvals {
    pub fn load(dir: &Path) -> Approvals {
        let path = dir.join(APPROVALS_FILE);
        let f: File = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Approvals { path, audit: dir.join(AUDIT_FILE), pending: f.pending, nonces: f.nonces, answers: Vec::new() }
    }

    fn save(&self) -> io::Result<()> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let f = File { schema: 1, pending: self.pending.clone(), nonces: self.nonces.clone() };
        crate::store::write_atomic(&self.path, (serde_json::to_string_pretty(&f).unwrap() + "\n").as_bytes())
    }

    /// Appends one line to the audit log.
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

    /// Adds (or replaces, by rid) a pending request. A request with no expiry gets `ttl_ms` from its offer time.
    pub fn offer(&mut self, mut request: ApprovalRequest, devices: Vec<String>, ttl_ms: u64) -> io::Result<()> {
        if request.expires_at == 0 {
            request.expires_at = request.at.saturating_add(ttl_ms.max(1));
        }
        self.pending.retain(|p| p.request.rid != request.rid);
        self.pending.push(Pending { request, devices });
        self.save()
    }

    /// OS-APPROVE-REMOTE-1: takes the expired requests off the pending list (audited); the devices each went to.
    pub fn expire(&mut self, now: u64) -> Vec<Pending> {
        let (gone, keep): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending).into_iter().partition(|p| p.request.expired(now));
        self.pending = keep;
        if !gone.is_empty() {
            let _ = self.save();
            for p in &gone {
                self.audit(&AuditEntry { at: now, rid: p.request.rid.clone(), app_id: p.request.app_id.clone(), version: p.request.version.clone(), by: "pc".into(), outcome: "expired".into(), ..Default::default() });
            }
        }
        gone
    }

    pub fn pending(&self, rid: &str) -> Option<&Pending> {
        self.pending.iter().find(|p| p.request.rid == rid)
    }

    /// Every pending request.
    pub fn list(&self) -> Vec<ApprovalRequest> {
        self.pending.iter().map(|p| p.request.clone()).collect()
    }

    /// OS-APPROVE-REMOTE-1: the pending requests a device sees: those whose gate it has on and that have not expired.
    pub fn list_for(&self, allowed: impl Fn(Gate) -> bool, now: u64) -> Vec<ApprovalRequest> {
        self.pending.iter().map(|p| &p.request).filter(|r| allowed(gate_of(&r.kind)) && !r.expired(now)).cloned().collect()
    }

    /// Takes the request off the pending list; the devices its notice went to.
    pub fn close(&mut self, rid: &str) -> io::Result<Option<Pending>> {
        let Some(i) = self.pending.iter().position(|p| p.request.rid == rid) else { return Ok(None) };
        let p = self.pending.remove(i);
        self.save()?;
        Ok(Some(p))
    }

    /// Checks `a` from `device` ([`verify`]); on success records the nonce, takes the request off the pending list and
    /// queues the answer. Every outcome is audited.
    #[allow(clippy::too_many_arguments)]
    pub fn answer(&mut self, device: &str, device_name: &str, allowed: impl Fn(Gate) -> bool, key: Option<&str>, a: &SignedAnswer, now: u64, window_ms: u64) -> Result<RemoteAnswer, Refusal> {
        self.nonces.retain(|_, exp| *exp > now);
        let seen = self.nonces.contains_key(&a.nonce);
        let pending = self.pending(&a.rid).map(|p| p.request.clone());
        // The gate is the pending request's kind. A rid that is not pending (answered elsewhere, expired) can change nothing:
        // a device with any switch on is told it was answered (NotPending), one with none is refused (NotAllowed).
        let allowed = match pending.as_ref() {
            Some(p) => allowed(gate_of(&p.kind)),
            None => allowed(Gate::Installs) || allowed(Gate::Requests),
        };
        let entry = |outcome: String| AuditEntry { at: now, rid: a.rid.clone(), app_id: a.app_id.clone(), version: a.version.clone(), decision: a.decision.clone(), by: "phone".into(), device_id: device.into(), device_name: device_name.into(), outcome, detail: String::new() };
        if let Err(r) = verify(device, allowed, key, pending.as_ref(), a, seen, now, window_ms) {
            self.audit(&entry(format!("refused:{}", r.code())));
            return Err(r);
        }
        self.nonces.insert(a.nonce.clone(), a.at.max(now) + window_ms);
        self.pending.retain(|p| p.request.rid != a.rid);
        let _ = self.save();
        let kind = pending.map(|p| p.kind).unwrap_or_default();
        let ans = RemoteAnswer { rid: a.rid.clone(), app_id: a.app_id.clone(), version: a.version.clone(), approve: a.decision == APPROVE, device_id: device.into(), device_name: device_name.into(), at: now, kind };
        // COLL-SYNC-4: a collection consent is applied by pcrepo itself (`Shared::remote_answer`), never by the host's queue.
        if ans.kind != KIND_COLLECTION_SYNC {
            self.answers.push(ans.clone());
        }
        self.audit(&entry("accepted".into()));
        Ok(ans)
    }

    /// The accepted answers not yet acted on (the queue empties).
    pub fn take_answers(&mut self) -> Vec<RemoteAnswer> {
        std::mem::take(&mut self.answers)
    }

    /// The device was revoked or its switch turned off: its queued answers are rejected (audited); how many.
    pub fn drop_device(&mut self, device: &str, why: &str, now: u64) -> usize {
        let (gone, keep): (Vec<RemoteAnswer>, Vec<RemoteAnswer>) = std::mem::take(&mut self.answers).into_iter().partition(|a| a.device_id == device);
        self.answers = keep;
        for a in &gone {
            self.audit(&AuditEntry { at: now, rid: a.rid.clone(), app_id: a.app_id.clone(), version: a.version.clone(), decision: if a.approve { APPROVE } else { DECLINE }.into(), by: "phone".into(), device_id: a.device_id.clone(), device_name: a.device_name.clone(), outcome: format!("dropped:{why}"), detail: String::new() });
        }
        gone.len()
    }

    /// OS-APPROVE-REMOTE-1: one of the device's switches turned off: its queued answers of that kind are rejected (audited).
    pub fn drop_device_gate(&mut self, device: &str, gate: Gate, why: &str, now: u64) -> usize {
        let (mine, keep): (Vec<RemoteAnswer>, Vec<RemoteAnswer>) = std::mem::take(&mut self.answers).into_iter().partition(|a| a.device_id == device && gate_of(&a.kind) == gate);
        self.answers = mine;
        let n = self.drop_device(device, why, now);
        self.answers.extend(keep);
        n
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.pending.clear();
        self.answers.clear();
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::armory::devicekey::DeviceKey;

    fn req() -> ApprovalRequest {
        ApprovalRequest::of("r1", "todo", "Todo", "fullstack", "1.0.1", None, &["net".into()], None, &"ab".repeat(32), 1_000)
    }

    fn signed(k: &DeviceKey, device: &str, decision: &str, at: u64, nonce: &str) -> SignedAnswer {
        let r = req();
        let mut a = SignedAnswer { v: None, rid: r.rid, app_id: r.app_id, version: r.version, sha256: r.sha256, decision: decision.into(), at, nonce: nonce.into(), signature: String::new() };
        a.signature = k.sign(message(device, &a).as_bytes(), DOMAIN);
        a
    }

    const N1: &str = "nonce-0000000000000001";
    const HOUR: u64 = 3_600_000;
    const DAY: u64 = 24 * HOUR;

    #[test]
    fn a_good_signature_passes_and_any_change_fails() {
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let r = req();
        let a = signed(&k, "d1", APPROVE, 5_000, N1);
        assert_eq!(verify("d1", true, Some(&key), Some(&r), &a, false, 5_000, HOUR), Ok(()));
        // Another device id in the message (an answer replayed under another phone's bearer).
        assert_eq!(verify("d2", true, Some(&key), Some(&r), &a, false, 5_000, HOUR), Err(Refusal::BadSignature));
        // A flipped decision without a new signature.
        let flipped = SignedAnswer { decision: DECLINE.into(), ..a.clone() };
        assert_eq!(verify("d1", true, Some(&key), Some(&r), &flipped, false, 5_000, HOUR), Err(Refusal::BadSignature));
        // Another phone's key.
        let other = DeviceKey::generate().unwrap().public_line();
        assert_eq!(verify("d1", true, Some(&other), Some(&r), &a, false, 5_000, HOUR), Err(Refusal::BadSignature));
        assert_eq!(verify("d1", true, Some(&key), Some(&r), &SignedAnswer { signature: "junk".into(), ..a.clone() }, false, 5_000, HOUR), Err(Refusal::BadSignature));
        assert_eq!(verify("d1", true, Some(&key), Some(&r), &SignedAnswer { decision: "maybe".into(), ..a }, false, 5_000, HOUR), Err(Refusal::BadDecision));
    }

    /// CRYPTO-TAG-1: an answer with no `v` (before the tag) and one with `v: 1` both verify; an unknown `v` is refused.
    #[test]
    fn answer_version_absent_is_v1_and_unknown_is_refused() {
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let a = signed(&k, "d1", APPROVE, 5_000, N1);
        let parsed: SignedAnswer = serde_json::from_value(serde_json::json!({"rid": a.rid, "appId": a.app_id, "version": a.version, "sha256": a.sha256, "decision": a.decision, "at": a.at, "nonce": a.nonce, "signature": a.signature})).unwrap();
        assert_eq!(parsed.v, None);
        assert_eq!(verify("d1", true, Some(&key), Some(&req()), &parsed, false, 5_000, HOUR), Ok(()));
        let v1 = SignedAnswer { v: Some(ANSWER_V1), ..a.clone() };
        assert_eq!(serde_json::to_value(&v1).unwrap()["v"], 1);
        assert_eq!(verify("d1", true, Some(&key), Some(&req()), &v1, false, 5_000, HOUR), Ok(()));
        let v9 = SignedAnswer { v: Some(9), ..a };
        assert_eq!(verify("d1", true, Some(&key), Some(&req()), &v9, false, 5_000, HOUR), Err(Refusal::BadSignature));
    }

    #[test]
    fn hash_mismatch_expiry_replay_and_switch_are_refused() {
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let a = signed(&k, "d1", APPROVE, 5_000, N1);
        // The request on the PC now holds another package (the phone signed the old hash).
        let changed = ApprovalRequest { sha256: "cd".repeat(32), ..req() };
        assert_eq!(verify("d1", true, Some(&key), Some(&changed), &a, false, 5_000, HOUR), Err(Refusal::Mismatch));
        assert_eq!(verify("d1", true, Some(&key), Some(&req()), &a, false, 5_000 + HOUR + 1, HOUR), Err(Refusal::Expired));
        assert_eq!(verify("d1", true, Some(&key), Some(&req()), &a, true, 5_000, HOUR), Err(Refusal::Replayed));
        assert_eq!(verify("d1", true, Some(&key), None, &a, false, 5_000, HOUR), Err(Refusal::NotPending));
        // A toggle-off (or revoked) device and a phone with no key.
        assert_eq!(verify("d1", false, Some(&key), Some(&req()), &a, false, 5_000, HOUR), Err(Refusal::NotAllowed));
        assert_eq!(verify("d1", true, None, Some(&req()), &a, false, 5_000, HOUR), Err(Refusal::NoKey));
        let short = signed(&k, "d1", APPROVE, 5_000, "short");
        assert_eq!(verify("d1", true, Some(&key), Some(&req()), &short, false, 5_000, HOUR), Err(Refusal::Replayed));
    }

    #[test]
    fn first_answer_wins_a_replay_is_refused_and_revoke_drops_queued_answers() {
        let dir = tempfile::tempdir().unwrap();
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let mut s = Approvals::load(dir.path());
        s.offer(req(), vec!["d1".into(), "d2".into()], DAY).unwrap();
        assert_eq!(Approvals::load(dir.path()).list(), vec![ApprovalRequest { expires_at: 1_000 + DAY, ..req() }], "kept across a restart");
        let a = signed(&k, "d1", APPROVE, 5_000, N1);
        let got = s.answer("d1", "Pixel", |_| true, Some(&key), &a, 5_000, HOUR).unwrap();
        assert!(got.approve && got.device_name == "Pixel");
        assert!(s.list().is_empty(), "first come: it left the pending list");
        // The same answer again: no longer pending (and the nonce is spent).
        assert_eq!(s.answer("d1", "Pixel", |_| true, Some(&key), &a, 5_001, HOUR), Err(Refusal::NotPending));
        // Re-offered (same rid) and replayed with the spent nonce.
        s.offer(req(), vec!["d1".into()], DAY).unwrap();
        assert_eq!(s.answer("d1", "Pixel", |_| true, Some(&key), &a, 5_002, HOUR), Err(Refusal::Replayed));
        // Revoke before the host acts: the queued answer is rejected.
        assert_eq!(s.drop_device("d1", "revoked", 5_003), 1);
        assert!(s.take_answers().is_empty());
        let log = s.audit_log(10);
        assert_eq!(log.iter().map(|e| e.outcome.as_str()).collect::<Vec<_>>(), ["dropped:revoked", "refused:replayed", "refused:not-pending", "accepted"]);
    }

    fn action(plan_pending: bool) -> ApprovalRequest {
        let args = serde_json::json!({"events": [{"title": "Shift", "start": "2026-12-09T08:00"}, {"title": "Shift", "start": "2026-12-10T08:00"}]});
        ApprovalRequest::request(KIND_ACTION, "a1", "calendar", "Calendar", "pm", "events.add", "Add events", Some(args), None, None, plan_pending, 1_000, 0)
    }

    fn signed_for(k: &DeviceKey, device: &str, r: &ApprovalRequest, decision: &str, at: u64, nonce: &str) -> SignedAnswer {
        let mut a = SignedAnswer { v: Some(ANSWER_V1), rid: r.rid.clone(), app_id: r.app_id.clone(), version: r.version.clone(), sha256: r.sha256.clone(), decision: decision.into(), at, nonce: nonce.into(), signature: String::new() };
        a.signature = k.sign(message(device, &a).as_bytes(), DOMAIN);
        a
    }

    /// OS-APPROVE-REMOTE-1: an action answer is bound to the request id and the hash of the exact arguments: changed arguments
    /// on the PC (or a phone shown other arguments) never pass, and the hash does not depend on key order.
    #[test]
    fn action_answers_are_bound_to_the_argument_hash() {
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let r = action(false);
        assert_eq!(r.sha256.len(), 64);
        assert!(r.shows_what_it_hashes());
        let a = signed_for(&k, "d1", &r, APPROVE, 5_000, N1);
        assert_eq!(verify("d1", true, Some(&key), Some(&r), &a, false, 5_000, HOUR), Ok(()));
        // The same arguments with another key order hash the same.
        let reordered: serde_json::Value = serde_json::from_str(r#"{"events":[{"start":"2026-12-09T08:00","title":"Shift"},{"start":"2026-12-10T08:00","title":"Shift"}]}"#).unwrap();
        assert_eq!(args_hash(KIND_ACTION, "calendar", "events.add", Some(&reordered), None, None), r.sha256);
        // The PC's request now carries another week (re-offered under the same rid): the phone's answer does not match.
        let other = ApprovalRequest::request(KIND_ACTION, "a1", "calendar", "Calendar", "pm", "events.add", "Add events", Some(serde_json::json!({"events": []})), None, None, false, 1_000, 0);
        assert_eq!(verify("d1", true, Some(&key), Some(&other), &a, false, 5_000, HOUR), Err(Refusal::Mismatch));
        // Arguments swapped under the old hash (what the phone would show differs from what it signs).
        let forged = ApprovalRequest { args: Some(serde_json::json!({"events": []})), ..r.clone() };
        assert!(!forged.shows_what_it_hashes());
        assert_eq!(verify("d1", true, Some(&key), Some(&forged), &a, false, 5_000, HOUR), Err(Refusal::Mismatch));
        // Another app or action under the same rid.
        let moved = ApprovalRequest { app_id: "files".into(), ..r.clone() };
        assert_eq!(verify("d1", true, Some(&key), Some(&moved), &a, false, 5_000, HOUR), Err(Refusal::Mismatch));
        // A plan still asked: Decline passes, Approve does not.
        let p = action(true);
        assert_eq!(verify("d1", true, Some(&key), Some(&p), &signed_for(&k, "d1", &p, DECLINE, 5_000, N1), false, 5_000, HOUR), Ok(()));
        assert_eq!(verify("d1", true, Some(&key), Some(&p), &signed_for(&k, "d1", &p, APPROVE, 5_000, N1), false, 5_000, HOUR), Err(Refusal::Mismatch));
    }

    /// OS-APPROVE-REMOTE-1: a request expires: it leaves the list a phone sees, an answer to it is refused, and expiring it is
    /// audited.
    #[test]
    fn requests_expire() {
        let dir = tempfile::tempdir().unwrap();
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let mut s = Approvals::load(dir.path());
        s.offer(action(false), vec!["d1".into()], HOUR).unwrap();
        let r = s.list()[0].clone();
        assert_eq!(r.expires_at, 1_000 + HOUR, "the ttl runs from the offer");
        assert_eq!(s.list_for(|_| true, 1_000 + HOUR).len(), 1);
        assert!(s.list_for(|_| true, 1_000 + HOUR + 1).is_empty(), "expired: no longer listed");
        // Signed in time by the phone's clock, but the request expired on the PC.
        let a = signed_for(&k, "d1", &r, APPROVE, 1_000 + HOUR + 5, N1);
        assert_eq!(s.answer("d1", "Pixel", |_| true, Some(&key), &a, 1_000 + HOUR + 5, HOUR), Err(Refusal::Expired));
        assert_eq!(s.expire(1_000 + HOUR + 5).len(), 1);
        assert!(s.list().is_empty());
        assert_eq!(s.audit_log(1)[0].outcome, "expired");
        // A request that names its own expiry (a prompt that waits a fixed time) keeps it.
        let g = ApprovalRequest::request(KIND_GRANT, "net-1", "notes", "Notes", "Notes", "net.request_origin", "Connect to a server", Some(serde_json::json!({"origin": "https://x.example"})), None, None, false, 1_000, 121_000);
        s.offer(g, vec!["d1".into()], DAY).unwrap();
        assert_eq!(s.list()[0].expires_at, 121_000);
    }

    /// OS-APPROVE-REMOTE-1: each kind is gated by its own switch; an unpaired device (or one with the switch off) is refused,
    /// whichever switch the request needs.
    #[test]
    fn kinds_are_gated_and_an_unpaired_device_is_refused() {
        assert_eq!(gate_of("new"), Gate::Installs);
        assert_eq!(gate_of("update"), Gate::Installs);
        assert_eq!(gate_of(KIND_ACTION), Gate::Requests);
        assert_eq!(gate_of(KIND_GRANT), Gate::Requests);
        assert_eq!(gate_of("some-future-kind"), Gate::Requests, "a new kind reaches the phone with no extra code");
        let dir = tempfile::tempdir().unwrap();
        let k = DeviceKey::generate().unwrap();
        let key = k.public_line();
        let mut s = Approvals::load(dir.path());
        s.offer(action(false), vec!["d1".into()], DAY).unwrap();
        s.offer(req(), vec!["d1".into()], DAY).unwrap();
        let requests_only = |g: Gate| g == Gate::Requests;
        assert_eq!(s.list_for(requests_only, 2_000).iter().map(|r| r.rid.as_str()).collect::<Vec<_>>(), ["a1"], "installs stay hidden");
        // The install answer from a phone whose install switch is off.
        assert_eq!(s.answer("d1", "Pixel", requests_only, Some(&key), &signed(&k, "d1", APPROVE, 2_000, N1), 2_000, HOUR), Err(Refusal::NotAllowed));
        // An unpaired device: no switch is on and it has no key.
        let r = s.list_for(|_| true, 2_000).into_iter().find(|r| r.rid == "a1").unwrap();
        let a = signed_for(&k, "stranger", &r, APPROVE, 2_000, "nonce-0000000000000002");
        assert_eq!(s.answer("stranger", "", |_| false, None, &a, 2_000, HOUR), Err(Refusal::NotAllowed));
        assert_eq!(s.pending("a1").map(|p| p.request.rid.as_str()), Some("a1"), "still pending after the refusal");
        // The paired phone answers it; the answer carries its kind for the host.
        let a = signed_for(&k, "d1", &r, APPROVE, 2_000, "nonce-0000000000000003");
        let got = s.answer("d1", "Pixel", requests_only, Some(&key), &a, 2_000, HOUR).unwrap();
        assert_eq!(got.kind, KIND_ACTION);
        // Turning the request switch off drops it before the host acts; an install answer of the same phone is kept.
        assert_eq!(s.drop_device_gate("d1", Gate::Installs, "switch-off", 2_001), 0);
        assert_eq!(s.drop_device_gate("d1", Gate::Requests, "switch-off", 2_001), 1);
        assert!(s.take_answers().is_empty());
    }

    #[test]
    fn an_update_carries_only_the_permission_diff() {
        let before = vec!["net".to_string(), "files".to_string()];
        let r = ApprovalRequest::of("r", "a", "A", "x", "2.0.0", Some("1.0.0"), &["net".into(), "camera".into()], Some(&before), "s", 0);
        assert_eq!((r.kind.as_str(), r.permissions.len()), ("update", 0));
        assert_eq!((r.added_permissions, r.removed_permissions), (vec!["camera".to_string()], vec!["files".to_string()]));
    }
}
