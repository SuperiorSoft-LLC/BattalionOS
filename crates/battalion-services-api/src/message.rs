// SPDX-License-Identifier: Apache-2.0
//! The exact bytes a device signs (design section 4). Fixed lines, each ending in `\n`, so no field can bleed into
//! another. Signatures are minisign prehashed (`ED`) by the device key; making and checking them is the host's job
//! (`DeviceKey::sign`, `minisign_verify`), not this crate's: this crate only builds and parses the text.
//!
//! ```text
//! battalionos-services-v1\n<instanceId>\n<deviceId>\n<rid>\n<op>\n<subject>\n<planSha256>\n<at>\n<nonce>\n
//! ```

use crate::command::{CommandRequest, Op, Proof};
use crate::ids::{valid_nonce, valid_sha256_hex, valid_subject, valid_token};
use crate::refusal::Refusal;

/// Signed commands (install, update, devices.*, ...).
pub const DOMAIN: &str = "battalionos-services-v1";
/// The first pairing (section 4.2).
pub const PAIR_DOMAIN: &str = "battalionos-services-pair-v1";
/// A session challenge (section 4.3).
pub const SESSION_DOMAIN: &str = "battalionos-services-session-v1";
/// The new key's agreement in `devices.rotate` (section 4.4).
pub const ROTATE_DOMAIN: &str = "battalionos-services-rotate-v1";
/// The WebServices control key (section 4.7, phase D).
pub const API_DOMAIN: &str = "battalionos-services-api-v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageError {
    /// The first line is not the expected domain.
    Domain,
    /// Not the right number of lines, or the text does not end in `\n`.
    Shape,
    /// A field is empty, too long, has a forbidden character, or the op is not a signed op. Names the field.
    Field(&'static str),
}

impl std::fmt::Display for MessageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MessageError::Domain => write!(f, "the message is not a {DOMAIN} message"),
            MessageError::Shape => write!(f, "the message does not have the fixed lines"),
            MessageError::Field(n) => write!(f, "the message field {n} is not valid"),
        }
    }
}
impl std::error::Error for MessageError {}

/// The fields of a `battalionos-services-v1` message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedFields {
    pub instance_id: String,
    pub device_id: String,
    pub rid: String,
    pub op: Op,
    pub subject: String,
    pub plan_sha256: String,
    /// Ms since the epoch, the device's clock.
    pub at: u64,
    pub nonce: String,
}

fn field(ok: bool, name: &'static str) -> Result<(), MessageError> {
    if ok {
        Ok(())
    } else {
        Err(MessageError::Field(name))
    }
}

impl SignedFields {
    pub fn check(&self) -> Result<(), MessageError> {
        field(valid_token(&self.instance_id), "instanceId")?;
        field(valid_token(&self.device_id), "deviceId")?;
        field(valid_token(&self.rid), "rid")?;
        field(self.op.is_signed(), "op")?;
        field(valid_subject(&self.subject), "subject")?;
        field(valid_sha256_hex(&self.plan_sha256), "planSha256")?;
        field(valid_nonce(&self.nonce), "nonce")
    }

    /// The exact text to sign. Refuses fields that break the rules, so a builder can never make an ambiguous message.
    pub fn message(&self) -> Result<String, MessageError> {
        self.check()?;
        Ok(format!(
            "{DOMAIN}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            self.instance_id,
            self.device_id,
            self.rid,
            self.op.name(),
            self.subject,
            self.plan_sha256,
            self.at,
            self.nonce
        ))
    }

    /// Parse a message text back into its fields (the same rules as [`SignedFields::message`]).
    pub fn parse(text: &str) -> Result<SignedFields, MessageError> {
        let body = text.strip_suffix('\n').ok_or(MessageError::Shape)?;
        let l: Vec<&str> = body.split('\n').collect();
        if l.first() != Some(&DOMAIN) {
            return Err(MessageError::Domain);
        }
        if l.len() != 9 {
            return Err(MessageError::Shape);
        }
        let f = SignedFields {
            instance_id: l[1].into(),
            device_id: l[2].into(),
            rid: l[3].into(),
            op: Op::parse(l[4]).ok_or(MessageError::Field("op"))?,
            subject: l[5].into(),
            plan_sha256: l[6].into(),
            at: parse_at(l[7])?,
            nonce: l[8].into(),
        };
        f.check()?;
        Ok(f)
    }

    /// The fields a manager rebuilds from a signed request, for its own `instanceId`. The signature is
    /// `request.proof.signature`; verify it over `fields.message()` with the device's key.
    pub fn from_request(instance_id: &str, req: &CommandRequest) -> Result<SignedFields, Refusal> {
        let op = req.op()?;
        if !op.is_signed() {
            return Err(Refusal::BadRequest);
        }
        let Proof::Signed { device_id, rid, at, nonce, .. } = &req.proof else {
            return Err(Refusal::SignatureRequired);
        };
        let f = SignedFields {
            instance_id: instance_id.into(),
            device_id: device_id.clone(),
            rid: rid.clone(),
            op,
            subject: req.subject.clone(),
            plan_sha256: req.plan_sha256.clone().ok_or(Refusal::BadRequest)?,
            at: *at,
            nonce: nonce.clone(),
        };
        match f.check() {
            Ok(()) => Ok(f),
            Err(MessageError::Field("nonce")) => Err(Refusal::Replayed),
            Err(_) => Err(Refusal::BadRequest),
        }
    }
}

fn parse_at(s: &str) -> Result<u64, MessageError> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
        return Err(MessageError::Field("at"));
    }
    s.parse().map_err(|_| MessageError::Field("at"))
}

/// `battalionos-services-pair-v1\n<instanceId>\n<code>\n<deviceId>\n<at>\n<nonce>\n`
pub fn pair_message(instance_id: &str, code: &str, device_id: &str, at: u64, nonce: &str) -> Result<String, MessageError> {
    field(valid_token(instance_id), "instanceId")?;
    field(valid_pair_code(code), "code")?;
    field(valid_token(device_id), "deviceId")?;
    field(valid_nonce(nonce), "nonce")?;
    Ok(format!("{PAIR_DOMAIN}\n{instance_id}\n{code}\n{device_id}\n{at}\n{nonce}\n"))
}

/// `battalionos-services-session-v1\n<instanceId>\n<deviceId>\n<at>\n<nonce>\n`
pub fn session_message(instance_id: &str, device_id: &str, at: u64, nonce: &str) -> Result<String, MessageError> {
    field(valid_token(instance_id), "instanceId")?;
    field(valid_token(device_id), "deviceId")?;
    field(valid_nonce(nonce), "nonce")?;
    Ok(format!("{SESSION_DOMAIN}\n{instance_id}\n{device_id}\n{at}\n{nonce}\n"))
}

/// `battalionos-services-rotate-v1\n<instanceId>\n<id>\n<oldKeyFingerprint>\n<at>\n`, signed by the NEW key. `at` is
/// the enclosing signed `devices.rotate` command's `at`.
pub fn rotate_message(instance_id: &str, device_id: &str, old_key_fingerprint: &str, at: u64) -> Result<String, MessageError> {
    field(valid_token(instance_id), "instanceId")?;
    field(valid_token(device_id), "id")?;
    field(valid_subject(old_key_fingerprint), "oldKeyFingerprint")?;
    Ok(format!("{ROTATE_DOMAIN}\n{instance_id}\n{device_id}\n{old_key_fingerprint}\n{at}\n"))
}

/// `battalionos-services-api-v1\n<instanceId>\n<rid>\n<op>\n<subject>\n<at>\n<nonce>\n`, signed by the WebServices
/// control key. Only the four `api.*` ops; `subject` is a service id or `all`. (The design fixes the domain and the
/// instanceId/nonce/window rules; this line layout is fixed here.)
pub fn api_message(instance_id: &str, rid: &str, op: Op, subject: &str, at: u64, nonce: &str) -> Result<String, MessageError> {
    field(valid_token(instance_id), "instanceId")?;
    field(valid_token(rid), "rid")?;
    field(op.is_api(), "op")?;
    field(valid_subject(subject), "subject")?;
    field(valid_nonce(nonce), "nonce")?;
    Ok(format!("{API_DOMAIN}\n{instance_id}\n{rid}\n{}\n{subject}\n{at}\n{nonce}\n", op.name()))
}

/// Check 5: `|at - now| <= window_ms` (`services.applyWindowMs`).
pub fn check_window(at: u64, now: u64, window_ms: u64) -> Result<(), Refusal> {
    if at.abs_diff(now) <= window_ms {
        Ok(())
    } else {
        Err(Refusal::Expired)
    }
}

/// The pairing code alphabet: Crockford-style base32 (no I, L, O, U).
pub const PAIR_ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A pairing code as typed and signed: `XXXX-XXXX-XXXX-XXXX`, 16 symbols of [`PAIR_ALPHABET`] (80 bits).
pub fn valid_pair_code(code: &str) -> bool {
    let b = code.as_bytes();
    b.len() == 19 && b.iter().enumerate().all(|(i, c)| if i % 5 == 4 { *c == b'-' } else { PAIR_ALPHABET.contains(c) })
}

/// Normalise what a person typed into the signed form: upper case, `O`→`0`, `I`/`L`→`1`, spaces and dashes dropped,
/// then grouped by four. `None` when it is not 16 symbols of the alphabet.
pub fn normalize_pair_code(typed: &str) -> Option<String> {
    let s: Vec<u8> = typed
        .bytes()
        .filter(|c| !matches!(c, b'-' | b' '))
        .map(|c| match c.to_ascii_uppercase() {
            b'O' => b'0',
            b'I' | b'L' => b'1',
            u => u,
        })
        .collect();
    if s.len() != 16 || !s.iter().all(|c| PAIR_ALPHABET.contains(c)) {
        return None;
    }
    let groups: Vec<String> = s.chunks(4).map(|g| String::from_utf8_lossy(g).into_owned()).collect();
    Some(groups.join("-"))
}
