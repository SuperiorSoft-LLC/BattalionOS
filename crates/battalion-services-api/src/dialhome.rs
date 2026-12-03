// SPDX-License-Identifier: Apache-2.0
//! The dial-home channel (design section 5.2, W4; phase D): the headless manager dials out to WebServices and keeps one
//! websocket open. This module is the wire contract both ends build against: the bootstrap exchange, the connect-auth
//! message and header, and the frame envelope. No I/O and no crypto: signing and checking are the hosts' job, as in
//! [`crate::message`]. The vectors in `fixtures/dialhome/` pin every shape with real signatures by fixed TEST keys.
//!
//! **Bootstrap.** `POST` [`BOOTSTRAP_PATH`] with a [`BootstrapRequest`]; the answer is a [`BootstrapResponse`]: an
//! OpenSSH user certificate signed by the manager CA, principal `manager:<serverId>`, key id
//! `server:<serverId> instance:<instanceId>`, valid `[now - 60 s, now + 24 h)`. Times on the wire are ms since the epoch.
//!
//! **Connect.** `wss` [`CONNECT_PATH`] with two headers on the upgrade request: [`HEADER_CERTIFICATE`] (the certificate
//! line) and [`HEADER_AUTH`] (`<at>.<nonce>.<signature>`, see [`AuthHeader`]). The signature is the standard base64 of a
//! plain ed25519 signature by the CERTIFIED key over [`ConnectAuth::message`]:
//!
//! ```text
//! battalionos-manager-connect-v1\n<serverId>\n<serial>\n<at>\n<nonce>\n
//! ```
//!
//! **Frames.** Text frames, one JSON object each, tagged by `type` ([`Frame`]); [`Envelope`] adds the schema version
//! `v`. Unknown fields are ignored; a missing `v` reads as 1.
//!
//! **Suspend** keeps the channel open (so `api.resume` can still arrive); the certificate is revoked only on destroy
//! ([`CLOSE_REVOKED`]).
//!
//! **Control key.** `command` frames carry API-only requests whose `proof.signature` is the full `.minisig` text
//! (minisign prehashed `ED`, trusted comment `rid:<rid>`) over [`crate::message::api_message`]. The manager checks it
//! against the minisign public line pinned in its config `controlPublicKey`, never against the copy in a bootstrap or
//! certificate answer.

use crate::command::{CommandRequest, Op, Proof};
use crate::ids::{valid_nonce, valid_token};
use crate::message::MessageError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The frame schema this crate writes and reads (the `v` field).
pub const SCHEMA: u32 = 1;

/// The bootstrap route (under the WebServices API base).
pub const BOOTSTRAP_PATH: &str = "/hosting/v1/managers/bootstrap";
/// The websocket route the manager dials (`wss`).
pub const CONNECT_PATH: &str = "/hosting/v1/managers/connect";

/// The first line of the connect-auth message.
pub const CONNECT_DOMAIN: &str = "battalionos-manager-connect-v1";
/// The OpenSSH ed25519 certificate type, the first word of a certificate line. (The `@` is an escape so the publish
/// scan's e-mail rule does not read the type as an address.)
pub const CERT_TYPE: &str = "ssh-ed25519-cert-v01\u{40}openssh.com";
/// The upgrade header that carries the certificate line.
pub const HEADER_CERTIFICATE: &str = "X-Manager-Certificate";
/// The upgrade header that carries `<at>.<nonce>.<signature>`.
pub const HEADER_AUTH: &str = "X-Manager-Auth";

/// The certificate's one principal: `manager:<serverId>`.
pub fn principal(server_id: &str) -> String {
    format!("manager:{server_id}")
}
/// The certificate's key id: `server:<serverId> instance:<instanceId>`.
pub fn key_id(server_id: &str, instance_id: &str) -> String {
    format!("server:{server_id} instance:{instance_id}")
}

/// Close codes. After any close other than [`CLOSE_REVOKED`] the manager reconnects with backoff; after
/// [`CLOSE_REVOKED`] or a 401 on upgrade it stops and waits to be paired again.
pub const CLOSE_REPLACED: u16 = 4000;
pub const CLOSE_EXPIRED: u16 = 4001;
pub const CLOSE_REVOKED: u16 = 4003;
pub const CLOSE_IDLE: u16 = 4008;
/// The largest frame either end accepts (256 KiB).
pub const MAX_FRAME_BYTES: usize = 256 * 1024;

/// The body of `POST` [`BOOTSTRAP_PATH`]. The token is the credential (one use, bound to the server).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapRequest {
    pub token: String,
    pub server_id: String,
    pub instance_id: String,
    /// The manager's own `ssh-ed25519 <base64>` public key line.
    pub public_key: String,
}

impl BootstrapRequest {
    /// The shape checks both ends make before any lookup: `instanceId` a token, `publicKey` an `ssh-ed25519` line,
    /// `token` and `serverId` non-empty single tokens.
    pub fn check(&self) -> Result<(), MessageError> {
        field(!self.token.is_empty() && self.token.len() <= 128 && !self.token.contains(char::is_whitespace), "token")?;
        field(valid_token(&self.server_id), "serverId")?;
        field(valid_token(&self.instance_id), "instanceId")?;
        field(valid_ed25519_line(&self.public_key), "publicKey")
    }
}

/// The bootstrap answer, and (with `type: certificate`) a renewal answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapResponse {
    /// `<CERT_TYPE> <base64>` (see [`CERT_TYPE`]).
    pub certificate: String,
    /// The certificate's serial, a decimal u64 as text.
    pub serial: String,
    /// Ms since the epoch.
    pub valid_after: u64,
    pub valid_before: u64,
    /// `validAfter + (validBefore - validAfter) / 2`: renew from here on.
    pub renew_after: u64,
    /// The manager CA's `ssh-ed25519` line.
    pub ca_public_key: String,
    /// The control key's minisign public line, when the API has one. Informational: the manager trusts its pinned
    /// config `controlPublicKey`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_public_key: Option<String>,
}

impl BootstrapResponse {
    /// `validAfter + (validBefore - validAfter) / 2`.
    pub fn half_life(valid_after: u64, valid_before: u64) -> u64 {
        valid_after + valid_before.saturating_sub(valid_after) / 2
    }

    pub fn check(&self) -> Result<(), MessageError> {
        field(self.certificate.strip_prefix(CERT_TYPE).is_some_and(|r| r.starts_with(' ')), "certificate")?;
        field(valid_serial(&self.serial), "serial")?;
        field(self.valid_after < self.valid_before, "validBefore")?;
        field((self.valid_after..=self.valid_before).contains(&self.renew_after), "renewAfter")?;
        field(valid_ed25519_line(&self.ca_public_key), "caPublicKey")
    }
}

/// An `error` frame's body, and the optional `error` of a `result`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameErrorBody {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Which way a frame travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ApiToManager,
    ManagerToApi,
}

/// One frame on the channel, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Frame {
    /// API -> manager: an API-only command (`api.*`, `proof.kind = api`).
    Command { request: CommandRequest },
    /// API -> manager: a device-signed command the API passes on unchanged (`proof.kind = signed`).
    Relay { request: CommandRequest },
    /// API -> manager: a renewed certificate (the bootstrap answer's fields).
    Certificate(BootstrapResponse),
    /// manager -> API: asks for a new certificate for this key (the same key or a new one).
    #[serde(rename_all = "camelCase")]
    Renew { public_key: String },
    /// manager -> API: the outcome of a `command` or `relay`.
    Result {
        rid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<FrameErrorBody>,
    },
    /// manager -> API: an application heartbeat, answered with `pong`.
    Ping,
    /// API -> manager.
    Pong,
    /// manager -> API: audit lines to forward (D7). The API accepts and ignores them until then.
    Audit {
        #[serde(default)]
        lines: Vec<Value>,
    },
    /// Either way: a refused frame. Flat: `{"type":"error","code","message"}`.
    Error {
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

impl Frame {
    /// Every `type`, in the order of the table in the design.
    pub const TYPES: &'static [&'static str] = &["command", "relay", "certificate", "renew", "result", "ping", "pong", "audit", "error"];

    pub fn type_name(&self) -> &'static str {
        match self {
            Frame::Command { .. } => "command",
            Frame::Relay { .. } => "relay",
            Frame::Certificate(_) => "certificate",
            Frame::Renew { .. } => "renew",
            Frame::Result { .. } => "result",
            Frame::Ping => "ping",
            Frame::Pong => "pong",
            Frame::Audit { .. } => "audit",
            Frame::Error { .. } => "error",
        }
    }

    /// `None` for `error`, which either end may send.
    pub fn direction(&self) -> Option<Direction> {
        match self {
            Frame::Command { .. } | Frame::Relay { .. } | Frame::Certificate(_) | Frame::Pong => Some(Direction::ApiToManager),
            Frame::Renew { .. } | Frame::Result { .. } | Frame::Ping | Frame::Audit { .. } => Some(Direction::ManagerToApi),
            Frame::Error { .. } => None,
        }
    }

    /// The content rules a receiver applies after parsing: `command` carries an `api.*` op with an `api` proof,
    /// `relay` a device-signed op with a `signed` proof, `result` a valid rid, `renew` an `ssh-ed25519` line.
    pub fn check(&self) -> Result<(), FrameError> {
        let bad = |what: &'static str| FrameError::BadFrame(what);
        match self {
            Frame::Command { request } => {
                let op = request.op().map_err(|_| bad("request.op"))?;
                if !op.is_api() || !matches!(request.proof, Proof::Api { .. }) {
                    return Err(bad("request"));
                }
            }
            Frame::Relay { request } => {
                let op: Op = request.op().map_err(|_| bad("request.op"))?;
                if !op.is_signed() || !matches!(request.proof, Proof::Signed { .. }) {
                    return Err(bad("request"));
                }
            }
            Frame::Certificate(c) => c.check().map_err(|_| bad("certificate"))?,
            Frame::Renew { public_key } if !valid_ed25519_line(public_key) => return Err(bad("publicKey")),
            Frame::Result { rid, .. } if !valid_token(rid) => return Err(bad("rid")),
            _ => {}
        }
        Ok(())
    }
}

/// A frame with its schema version: `{"type": ..., ..., "v": 1}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    #[serde(flatten)]
    pub frame: Frame,
    #[serde(default = "schema_one")]
    pub v: u32,
}
fn schema_one() -> u32 {
    1
}

/// Why a frame was refused. [`FrameError::code`] is the `code` of the `error` frame sent back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    /// Larger than [`MAX_FRAME_BYTES`].
    TooLarge,
    /// Not one JSON object, or a known type with the wrong fields.
    BadRequest,
    /// A `type` this schema does not know (or none).
    UnknownType,
    /// `v` newer than [`SCHEMA`].
    Version,
    /// Parsed, but breaks a content rule ([`Frame::check`]); names the field.
    BadFrame(&'static str),
}

impl FrameError {
    pub fn code(&self) -> &'static str {
        match self {
            FrameError::TooLarge => "frame-too-large",
            FrameError::BadRequest | FrameError::BadFrame(_) => "bad-request",
            FrameError::UnknownType => "unknown-type",
            FrameError::Version => "unsupported-version",
        }
    }
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::TooLarge => write!(f, "the frame is larger than {MAX_FRAME_BYTES} bytes"),
            FrameError::BadRequest => write!(f, "a frame is one JSON object with the fields of its type"),
            FrameError::UnknownType => write!(f, "unknown frame type"),
            FrameError::Version => write!(f, "the frame schema is newer than {SCHEMA}"),
            FrameError::BadFrame(n) => write!(f, "the frame field {n} is not valid"),
        }
    }
}
impl std::error::Error for FrameError {}

impl Envelope {
    pub fn new(frame: Frame) -> Envelope {
        Envelope { frame, v: SCHEMA }
    }

    /// The text of one frame.
    pub fn to_text(&self) -> String {
        serde_json::to_string(self).expect("a frame always serializes")
    }

    /// Parses and checks one text frame: size, JSON object, known `type`, version, fields, content rules.
    pub fn parse(text: &str) -> Result<Envelope, FrameError> {
        if text.len() > MAX_FRAME_BYTES {
            return Err(FrameError::TooLarge);
        }
        let value: Value = serde_json::from_str(text).map_err(|_| FrameError::BadRequest)?;
        let Value::Object(m) = &value else {
            return Err(FrameError::BadRequest);
        };
        match m.get("type").and_then(Value::as_str) {
            Some(t) if Frame::TYPES.contains(&t) => {}
            _ => return Err(FrameError::UnknownType),
        }
        if m.get("v").and_then(Value::as_u64).is_some_and(|v| v > SCHEMA as u64) {
            return Err(FrameError::Version);
        }
        let env: Envelope = serde_json::from_value(value).map_err(|_| FrameError::BadRequest)?;
        env.frame.check()?;
        Ok(env)
    }
}

/// The fields of a connect-auth message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectAuth {
    pub server_id: String,
    /// The certificate's serial (decimal u64 text).
    pub serial: String,
    /// Ms since the epoch, the manager's clock.
    pub at: u64,
    pub nonce: String,
}

impl ConnectAuth {
    pub fn check(&self) -> Result<(), MessageError> {
        field(valid_token(&self.server_id), "serverId")?;
        field(valid_serial(&self.serial), "serial")?;
        field(valid_nonce(&self.nonce), "nonce")
    }

    /// The exact text the certified key signs.
    pub fn message(&self) -> Result<String, MessageError> {
        self.check()?;
        Ok(format!("{CONNECT_DOMAIN}\n{}\n{}\n{}\n{}\n", self.server_id, self.serial, self.at, self.nonce))
    }

    /// Parse a message text back into its fields (the same rules as [`ConnectAuth::message`]).
    pub fn parse(text: &str) -> Result<ConnectAuth, MessageError> {
        let body = text.strip_suffix('\n').ok_or(MessageError::Shape)?;
        let l: Vec<&str> = body.split('\n').collect();
        if l.first() != Some(&CONNECT_DOMAIN) {
            return Err(MessageError::Domain);
        }
        if l.len() != 5 {
            return Err(MessageError::Shape);
        }
        let f = ConnectAuth { server_id: l[1].into(), serial: l[2].into(), at: parse_decimal(l[3], "at")?, nonce: l[4].into() };
        f.check()?;
        Ok(f)
    }
}

/// The [`HEADER_AUTH`] value: `<at>.<nonce>.<signature>`, the signature the standard base64 (with padding) of 64 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthHeader {
    pub at: u64,
    pub nonce: String,
    pub signature: String,
}

impl AuthHeader {
    pub fn check(&self) -> Result<(), MessageError> {
        field(valid_nonce(&self.nonce), "nonce")?;
        field(valid_signature_b64(&self.signature), "signature")
    }

    pub fn value(&self) -> Result<String, MessageError> {
        self.check()?;
        Ok(format!("{}.{}.{}", self.at, self.nonce, self.signature))
    }

    /// The nonce alphabet has no `.` and standard base64 has none either, so the split is unambiguous.
    pub fn parse(value: &str) -> Result<AuthHeader, MessageError> {
        let mut p = value.trim().splitn(3, '.');
        let (Some(at), Some(nonce), Some(sig)) = (p.next(), p.next(), p.next()) else {
            return Err(MessageError::Shape);
        };
        let h = AuthHeader { at: parse_decimal(at, "at")?, nonce: nonce.into(), signature: sig.into() };
        h.check()?;
        Ok(h)
    }

    /// The message this header's signature must hold over, for the certificate's server id and serial.
    pub fn connect_auth(&self, server_id: &str, serial: &str) -> ConnectAuth {
        ConnectAuth { server_id: server_id.into(), serial: serial.into(), at: self.at, nonce: self.nonce.clone() }
    }
}

fn field(ok: bool, name: &'static str) -> Result<(), MessageError> {
    if ok {
        Ok(())
    } else {
        Err(MessageError::Field(name))
    }
}

fn parse_decimal(s: &str, name: &'static str) -> Result<u64, MessageError> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
        return Err(MessageError::Field(name));
    }
    s.parse().map_err(|_| MessageError::Field(name))
}

/// A certificate serial: a decimal u64, no leading zero.
pub fn valid_serial(s: &str) -> bool {
    parse_decimal(s, "serial").is_ok()
}

/// `ssh-ed25519 <base64>` with an optional comment. Only the shape: the key itself is the host's to decode.
pub fn valid_ed25519_line(s: &str) -> bool {
    let mut p = s.split(' ');
    p.next() == Some("ssh-ed25519") && p.next().is_some_and(|b| b.len() == 68 && is_b64(b)) && !s.contains(['\n', '\r'])
}

/// Standard base64 of 64 bytes: 88 characters ending in `==`.
fn valid_signature_b64(s: &str) -> bool {
    s.len() == 88 && s.ends_with("==") && is_b64(&s[..86])
}

fn is_b64(s: &str) -> bool {
    let body = s.trim_end_matches('=');
    s.len() - body.len() <= 2 && body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}
