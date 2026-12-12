// SPDX-License-Identifier: MPL-2.0
//! Revisions (design section 3.2) and the receive checks (section 3.6).
//!
//! `rev = <generation>-<hash16>`: generation = the parent's + 1 (1 without a parent); hash16 = the first 16 hex of SHA-256
//! over the canonical JSON (sorted keys, no spaces) of `{"deleted", "parentRev", "record"}`, where `record` is the record
//! without `updatedAt` (`null` for a tombstone). The content hash is the same without `parentRev`: two versions with the
//! same content hash are the same edit (they converge instead of conflicting).

use super::{Doc, Settings};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// The record field left out of every hash (a field of the crud record contract, not of an app).
const UPDATED_AT: &str = "updatedAt";
/// The hex digits of a rev's hash part.
const REV_HEX: usize = 16;
/// The longest collection slug (design section 2.1).
const SLUG_MAX: usize = 64;

/// Sorted keys, no spaces, at every depth (independent of serde_json's map order).
pub fn canonical_json(v: &Value) -> String {
    let mut out = String::new();
    write_canonical(v, &mut out);
    out
}

fn write_canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                write_canonical(&m[k.as_str()], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// The record as hashed: without `updatedAt`.
pub fn versioned_values(values: Option<&Value>) -> Value {
    match values {
        Some(Value::Object(m)) => {
            let mut m = m.clone();
            m.remove(UPDATED_AT);
            Value::Object(m)
        }
        Some(other) => other.clone(),
        None => Value::Null,
    }
}

fn sha_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The content hash (16 hex) of a version: the record without `updatedAt`, and `deleted`.
pub fn content_hash(deleted: bool, values: Option<&Value>) -> String {
    let v = json!({ "deleted": deleted, "record": versioned_values(values) });
    sha_hex(&canonical_json(&v))[..REV_HEX].to_string()
}

/// The generation of a rev (`None` for a malformed one).
pub fn generation(rev: &str) -> Option<u64> {
    let (g, h) = rev.split_once('-')?;
    if h.len() != REV_HEX || !h.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
        return None;
    }
    g.parse::<u64>().ok().filter(|g| *g > 0)
}

/// The rev of a version with this parent, delete flag and record.
pub fn make_rev(parent: Option<&str>, deleted: bool, values: Option<&Value>) -> String {
    let gen = parent.and_then(generation).unwrap_or(0) + 1;
    let v = json!({ "deleted": deleted, "parentRev": parent, "record": versioned_values(values) });
    format!("{gen}-{}", &sha_hex(&canonical_json(&v))[..REV_HEX])
}

/// A record id (the file name `<id>.json`): the pcrepo `safe_name` rule.
#[cfg(not(target_arch = "wasm32"))]
pub fn safe_id(id: &str) -> bool {
    crate::armory::pcrepo::repo::safe_name(id) && !id.ends_with(".tmp")
}

/// The same rule in the `sync.` wasm module, which has no pcrepo (a host test checks the two agree).
#[cfg(target_arch = "wasm32")]
pub fn safe_id(id: &str) -> bool {
    safe_id_rule(id)
}

/// `safe_name` of pcrepo, spelled out for a build without it: 1-200 of `[A-Za-z0-9._-]`, not starting with `.`, not `.tmp`.
#[cfg(any(test, target_arch = "wasm32"))]
pub fn safe_id_rule(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && !id.starts_with('.') && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')) && !id.ends_with(".tmp")
}

/// A collection slug: lower-case letters, digits and `-`, at most 64 (design section 2.1).
pub fn safe_slug(slug: &str) -> bool {
    !slug.is_empty() && slug.len() <= SLUG_MAX && slug.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// The receive checks of design section 3.6, plus a well-formed rev that matches its content. No crud field rules: a
/// record that fails them is still kept (crud shows it as invalid), so two app versions never lose data.
pub fn check_doc(doc: &Doc, settings: &Settings) -> std::result::Result<(), String> {
    if !safe_id(&doc.id) {
        return Err(format!("record id {:?} is not a safe name", doc.id));
    }
    if generation(&doc.rev).is_none() {
        return Err(format!("record {}: rev {:?} is not <generation>-<hash16>", doc.id, doc.rev));
    }
    if let Some(p) = &doc.parent_rev {
        if generation(p).is_none() {
            return Err(format!("record {}: parentRev {p:?} is malformed", doc.id));
        }
    }
    match (&doc.values, doc.deleted) {
        (None, true) => {}
        (Some(_), true) => return Err(format!("record {}: a tombstone carries no values", doc.id)),
        (None, false) => return Err(format!("record {}: no values", doc.id)),
        (Some(Value::Object(m)), false) => {
            if m.get("id").and_then(Value::as_str) != Some(doc.id.as_str()) {
                return Err(format!("record {}: its id field is not the file name", doc.id));
            }
            let size = serde_json::to_vec(&doc.values).map(|b| b.len() as u64).unwrap_or(u64::MAX);
            if size > settings.max_record_bytes {
                return Err(format!("record {}: {size} bytes, more than sync.maxRecordBytes {}", doc.id, settings.max_record_bytes));
            }
        }
        (Some(_), false) => return Err(format!("record {}: not a JSON object", doc.id)),
    }
    if make_rev(doc.parent_rev.as_deref(), doc.deleted, doc.values.as_ref()) != doc.rev {
        return Err(format!("record {}: rev {} does not match its content", doc.id, doc.rev));
    }
    Ok(())
}

/// Milliseconds since the Unix epoch.
#[cfg(not(target_arch = "wasm32"))]
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// MOD-SYNC-2: wasm32 has no clock. The host passes `now` with every call into the `sync.` module, which sets it here first.
#[cfg(target_arch = "wasm32")]
thread_local! { static NOW_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }

#[cfg(target_arch = "wasm32")]
pub fn now_ms() -> u64 {
    NOW_MS.with(|n| n.get())
}

/// The time the module's code reads as "now" (set from the call's `now`).
#[cfg(target_arch = "wasm32")]
pub fn set_now_ms(ms: u64) {
    NOW_MS.with(|n| n.set(ms))
}
