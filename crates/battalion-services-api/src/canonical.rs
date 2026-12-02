// SPDX-License-Identifier: Apache-2.0
//! Canonical JSON and `planSha256`.
//!
//! Canonical form: no whitespace; object keys sorted by their UTF-16 code units (the RFC 8785 order; for ASCII keys this
//! is plain byte order); strings escaped as `serde_json` writes them (`"`, `\`, control characters; nothing else);
//! integers in plain decimal. A plan holds only strings, integers, booleans, arrays and objects. A float is written as
//! `serde_json` writes it; keep floats out of anything that is hashed.
//!
//! `planSha256 = lower-case hex sha256(canonical_json(plan))`. Two JSON texts that differ only in key order or
//! whitespace hash the same.

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The canonical text of a JSON value.
pub fn canonical_json(v: &Value) -> String {
    let mut out = String::new();
    write(v, &mut out);
    out
}

fn write(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                write(&m[*k], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// Lower-case hex sha256 of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// `planSha256` of anything that serializes to JSON (normally a [`crate::plan::Plan`]).
pub fn plan_sha256<T: Serialize + ?Sized>(plan: &T) -> String {
    let v = serde_json::to_value(plan).expect("a plan serializes to JSON");
    sha256_hex(canonical_json(&v).as_bytes())
}

/// `planSha256` of a JSON text (what a device received). `None` when the text is not JSON.
pub fn plan_sha256_of_text(json: &str) -> Option<String> {
    let v: Value = serde_json::from_str(json).ok()?;
    Some(sha256_hex(canonical_json(&v).as_bytes()))
}

/// One link of a hash chain (audit log, device set): `sha256(prev || canonical(value))`, `prev` being the previous hex
/// hash (empty for the first link).
pub fn chain_hash(prev: &str, v: &Value) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(canonical_json(v).as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
