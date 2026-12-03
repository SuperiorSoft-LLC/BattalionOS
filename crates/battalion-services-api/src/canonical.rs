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

/// `planSha256` of a JSON text (what a device received). `None` when the text is not JSON, or when it is ambiguous:
/// CM-SEC1: an object with a duplicate key (`serde_json` keeps the last copy, another parser may show the first) or a
/// number that is not an integer (a float, or an integer past `u64`/`i64`, which `serde_json` rounds to a float, so two
/// different texts would hash the same). A plan holds integers only, so a strict plan text loses nothing.
pub fn plan_sha256_of_text(json: &str) -> Option<String> {
    let v: Strict = serde_json::from_str(json).ok()?;
    Some(sha256_hex(canonical_json(&v.0).as_bytes()))
}

/// A JSON value read with no duplicate key and no non-integer number.
struct Strict(Value);

impl<'de> serde::Deserialize<'de> for Strict {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> serde::de::Visitor<'de> for StrictVisitor {
    type Value = Value;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON with unique keys and integer numbers")
    }
    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        Ok(Value::Bool(b))
    }
    fn visit_i64<E>(self, n: i64) -> Result<Value, E> {
        Ok(Value::from(n))
    }
    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        Ok(Value::from(n))
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Value, E> {
        Err(E::custom("a plan holds integers only"))
    }
    fn visit_str<E>(self, s: &str) -> Result<Value, E> {
        Ok(Value::String(s.to_string()))
    }
    fn visit_string<E>(self, s: String) -> Result<Value, E> {
        Ok(Value::String(s))
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(Strict(v)) = a.next_element()? {
            out.push(v);
        }
        Ok(Value::Array(out))
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<Value, A::Error> {
        let mut out = serde_json::Map::new();
        while let Some(k) = a.next_key::<String>()? {
            let Strict(v) = a.next_value()?;
            if out.insert(k, v).is_some() {
                return Err(serde::de::Error::custom("duplicate key"));
            }
        }
        Ok(Value::Object(out))
    }
}

/// One link of a hash chain (audit log, device set): `sha256(prev || canonical(value))`, `prev` being the previous hex
/// hash (empty for the first link).
pub fn chain_hash(prev: &str, v: &Value) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(canonical_json(v).as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
