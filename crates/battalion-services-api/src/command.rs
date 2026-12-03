// SPDX-License-Identifier: Apache-2.0
//! The engine's command set (design section 3.1): ops, how each is authorized, roles, and the request and result
//! envelopes. Embedded: Rust calls behind `os_services_*`. Headless: `POST /v1/cmd` with a [`CommandRequest`] body.
//!
//! Every write is plan, then apply: `plan(op, args) -> {plan, planSha256}`, then
//! `apply(op, args, planSha256, proof) -> {rid}`; the engine re-plans and runs only if the new plan hashes the same.

use crate::refusal::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Read,
    Write,
    Auth,
    Internal,
}

/// What the headless form asks for before it runs an op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    /// `hello`: nothing.
    None,
    /// `pair`: the one-time code (section 4.2).
    PairCode,
    /// `session`: a device signature over a challenge (`battalionos-services-session-v1`).
    DeviceChallenge,
    /// A session token.
    Session,
    /// A session, and the device unlocked its vault (`credentials.get`).
    SessionUnlocked,
    /// A signed command (`battalionos-services-v1`) by an admin or member.
    Signed,
    /// A signed command by an admin.
    SignedAdmin,
    /// The WebServices control key (`battalionos-services-api-v1`, phase D).
    ApiControlKey,
    /// Never accepted from outside.
    Internal,
}

macro_rules! ops {
    ($( $v:ident = $name:literal, $kind:ident, $auth:ident; )*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum Op {
            $( #[serde(rename = $name)] $v, )*
        }

        impl Op {
            pub const ALL: &'static [Op] = &[$(Op::$v),*];

            /// The wire name (`install`, `backup.restore`).
            pub fn name(&self) -> &'static str {
                match self { $(Op::$v => $name,)* }
            }

            pub fn parse(s: &str) -> Option<Op> {
                match s { $($name => Some(Op::$v),)* _ => None }
            }

            pub fn kind(&self) -> Kind {
                match self { $(Op::$v => Kind::$kind,)* }
            }

            pub fn auth(&self) -> Auth {
                match self { $(Op::$v => Auth::$auth,)* }
            }
        }
    };
}

ops! {
    Hello = "hello", Read, None;
    Pair = "pair", Write, PairCode;
    Session = "session", Auth, DeviceChallenge;
    Status = "status", Read, Session;
    ServicesList = "services.list", Read, Session;
    ServiceGet = "service.get", Read, Session;
    CatalogList = "catalog.list", Read, Session;
    AdoptableList = "adoptable.list", Read, Session;
    Logs = "logs", Read, Session;
    AuditList = "audit.list", Read, Session;
    DevicesList = "devices.list", Read, Session;
    Plan = "plan", Read, Session;
    Start = "start", Write, Session;
    Stop = "stop", Write, Session;
    Restart = "restart", Write, Session;
    CredentialsGet = "credentials.get", Read, SessionUnlocked;
    Install = "install", Write, Signed;
    Update = "update", Write, Signed;
    Rollback = "rollback", Write, Signed;
    Remove = "remove", Write, Signed;
    Configure = "configure", Write, Signed;
    BackupRun = "backup.run", Write, Session;
    BackupRestore = "backup.restore", Write, Signed;
    Adopt = "adopt", Write, Signed;
    Release = "release", Write, Signed;
    DevicesAdd = "devices.add", Write, SignedAdmin;
    DevicesRemove = "devices.remove", Write, SignedAdmin;
    DevicesRole = "devices.role", Write, SignedAdmin;
    DevicesRotate = "devices.rotate", Write, SignedAdmin;
    PairingOpen = "pairing.open", Write, SignedAdmin;
    SettingsSet = "settings.set", Write, SignedAdmin;
    ManagerUpdate = "manager.update", Write, Signed;
    ApiStop = "api.stop", Write, ApiControlKey;
    ApiSuspend = "api.suspend", Write, ApiControlKey;
    ApiResume = "api.resume", Write, ApiControlKey;
    ApiDestroy = "api.destroy", Write, ApiControlKey;
    HealthRollback = "health.rollback", Internal, Internal;
}

impl Op {
    /// Ops carried by a `battalionos-services-v1` signed message.
    pub fn is_signed(&self) -> bool {
        matches!(self.auth(), Auth::Signed | Auth::SignedAdmin)
    }

    /// The fixed list of what the WebServices API may do alone (section 4.7). Not a setting.
    pub fn is_api(&self) -> bool {
        self.auth() == Auth::ApiControlKey
    }

    /// Writes that go through plan then apply (they carry `planSha256`).
    pub fn is_planned(&self) -> bool {
        self.is_signed()
    }
}

/// A device's role in a manager's device set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Member,
}

impl Role {
    /// Whether a paired device with this role may run `op` (section 4.3 "Roles"). Reads, `start`, `stop`, `restart`
    /// and `backup.run` are open to any paired device through a session. `member` signs install, update, rollback,
    /// remove, configure, backup.restore and adopt. Everything else signed is admin only.
    pub fn allows(&self, op: Op) -> bool {
        match op.auth() {
            Auth::Session | Auth::SessionUnlocked | Auth::DeviceChallenge | Auth::None => true,
            Auth::Signed => match self {
                Role::Admin => true,
                Role::Member => matches!(op, Op::Install | Op::Update | Op::Rollback | Op::Remove | Op::Configure | Op::BackupRestore | Op::Adopt),
            },
            Auth::SignedAdmin => *self == Role::Admin,
            Auth::PairCode | Auth::ApiControlKey | Auth::Internal => false,
        }
    }
}

/// How a request proves who sent it. Exactly one shape per auth kind. `Debug` never prints a session token (CM-SEC1:
/// a logged request must not hand out a live bearer token); signatures are not secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Proof {
    /// `hello`, and every embedded call (the OS is the trusted principal there: `LocalTrust`).
    None,
    /// A session token from `session`.
    #[serde(rename_all = "camelCase")]
    Session { token: String },
    /// A `battalionos-services-v1` signature. The message is rebuilt from these fields and the request's `op`,
    /// `subject` and `planSha256` (see [`crate::message::SignedFields`]).
    #[serde(rename_all = "camelCase")]
    Signed { device_id: String, rid: String, at: u64, nonce: String, signature: String },
    /// A `battalionos-services-api-v1` signature by the WebServices control key.
    #[serde(rename_all = "camelCase")]
    Api { rid: String, at: u64, nonce: String, signature: String },
}

/// The body of `POST /v1/cmd` (and of an embedded call).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRequest {
    /// The wire name of an [`Op`]. Kept as text so an unknown op answers `unknown-op` instead of a parse error.
    pub op: String,
    /// The service id, container id (adopt) or device id the op acts on; empty when none.
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub args: Value,
    /// For apply: the hash of the plan the device was shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_sha256: Option<String>,
    #[serde(default = "no_proof")]
    pub proof: Proof,
}
fn no_proof() -> Proof {
    Proof::None
}

impl CommandRequest {
    pub fn op(&self) -> Result<Op, Refusal> {
        Op::parse(&self.op).ok_or(Refusal::UnknownOp)
    }

    /// The subject as a service id, re-checked with [`crate::ids::valid_service_id`] (`bad-request` otherwise). The
    /// engine takes a subject through this before it becomes a folder (`/state/services/<id>`), a container or volume
    /// name, or a secrets file: the signed-message rule ([`crate::ids::valid_subject`]) is wider, because a subject may
    /// also be a container or device id.
    pub fn service_subject(&self) -> Result<&str, Refusal> {
        if crate::ids::valid_service_id(&self.subject) {
            Ok(&self.subject)
        } else {
            Err(Refusal::BadRequest)
        }
    }
}

/// `{code, message}`: the code is a [`Refusal`] code, the message its fixed sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

impl From<Refusal> for ErrorBody {
    fn from(r: Refusal) -> ErrorBody {
        ErrorBody { code: r.code().into(), message: r.message().into() }
    }
}

/// Every result: `{ok, rid?, state?, error?: {code, message}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

impl CommandResult {
    pub fn ok(rid: Option<String>, state: Option<Value>) -> CommandResult {
        CommandResult { ok: true, rid, state, error: None }
    }

    pub fn refused(r: Refusal, rid: Option<String>) -> CommandResult {
        CommandResult { ok: false, rid, state: None, error: Some(r.into()) }
    }

    /// The refusal, when the result is one this crate knows.
    pub fn refusal(&self) -> Option<Refusal> {
        self.error.as_ref().and_then(|e| Refusal::from_code(&e.code))
    }
}

/// The answer to `plan`: the plan and its hash.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanAnswer {
    pub plan: crate::plan::Plan,
    pub plan_sha256: String,
}

impl PlanAnswer {
    pub fn new(plan: crate::plan::Plan) -> PlanAnswer {
        let plan_sha256 = plan.sha256();
        PlanAnswer { plan, plan_sha256 }
    }
}

/// The answer to `hello`. Nothing secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub version: String,
    pub instance_id: String,
    pub pairing: PairingState,
    pub device_set_version: u64,
    /// The manager's ed25519 identity key line (`ssh-ed25519 <base64>`), when it has one (see
    /// [`crate::dialhome`], "Identity and sealKey").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_key: Option<String>,
    /// [`crate::dialhome::identity_fingerprint`] of `identity_key`: what the device pins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PairingState {
    Unpaired,
    Paired,
}

/// `pair` args (section 4.2). `signature` is over [`crate::message::pair_message`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairArgs {
    pub code: String,
    pub device_id: String,
    pub name: String,
    /// The device's public key line (minisign format).
    pub key: String,
    pub at: u64,
    pub nonce: String,
    pub signature: String,
}

/// `session` args (section 4.3). `signature` is over [`crate::message::session_message`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionArgs {
    pub device_id: String,
    pub at: u64,
    pub nonce: String,
    pub signature: String,
}

/// `session` answer: a token held in memory only, valid `services.sessionMs`. `Debug` hides the token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionAnswer {
    pub token: String,
    pub expires_at: u64,
}

impl std::fmt::Debug for SessionAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionAnswer").field("token", &"[redacted]").field("expires_at", &self.expires_at).finish()
    }
}

impl std::fmt::Debug for Proof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Proof::None => f.write_str("None"),
            Proof::Session { .. } => f.debug_struct("Session").field("token", &"[redacted]").finish(),
            Proof::Signed { device_id, rid, at, nonce, signature } => f
                .debug_struct("Signed")
                .field("device_id", device_id)
                .field("rid", rid)
                .field("at", at)
                .field("nonce", nonce)
                .field("signature", signature)
                .finish(),
            Proof::Api { rid, at, nonce, signature } => {
                f.debug_struct("Api").field("rid", rid).field("at", at).field("nonce", nonce).field("signature", signature).finish()
            }
        }
    }
}

/// A device in a manager's device set (`devices.json`, `devices.list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<String>,
    #[serde(default)]
    pub added_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<u64>,
}

/// `devices.rotate` args. `new_key_signature` is the new key's signature over [`crate::message::rotate_message`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RotateArgs {
    pub id: String,
    pub new_key: String,
    pub new_key_signature: String,
}

/// `remove` args. `deleteData` defaults to false.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveArgs {
    #[serde(default)]
    pub delete_data: bool,
}

/// The state of an installed service, as `status` / `services.list` show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceState {
    Installing,
    Starting,
    Running,
    Unhealthy,
    Stopped,
    Updating,
    RollingBack,
    Failed,
    Removing,
}

/// One audit line (`audit.jsonl`, section 4.8). `hash = sha256(prevHash || canonical(line without hash))`, see
/// [`crate::canonical::chain_hash`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLine {
    pub seq: u64,
    pub at: u64,
    /// A device id, `api`, `engine` or `host-shell`.
    pub actor: String,
    pub op: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_sha256: Option<String>,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    pub prev_hash: String,
    #[serde(default)]
    pub hash: String,
}

impl AuditLine {
    /// The hash this line should carry.
    pub fn compute_hash(&self) -> String {
        let mut v = serde_json::to_value(self).expect("audit line serializes");
        if let Some(m) = v.as_object_mut() {
            m.remove("hash");
        }
        crate::canonical::chain_hash(&self.prev_hash, &v)
    }
}
