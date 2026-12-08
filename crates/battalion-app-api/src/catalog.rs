// SPDX-License-Identifier: MPL-2.0
//! Catalog v2 (`catalog.json`, one per Armory source) and feed v1 (one per app and channel).

use crate::manifest::{valid_id, ContractRange};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Catalog {
    pub schema: u32,
    #[serde(default)]
    pub apps: Vec<CatalogApp>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CatalogApp {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    /// minisign public key; pinned at first install.
    #[serde(rename = "publicKey")]
    pub public_key: String,
    pub contract: ContractRange,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// channel name -> feed url (https, or a file for tests and the Sandbox).
    pub channels: BTreeMap<String, String>,
    /// AND-2, optional: the platforms (`windows-x86_64`, `android-aarch64`, ...) the app's feeds carry a
    /// package for, so a device can tell what it cannot install without reading every feed.
    /// Absent = not said; the feed decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platforms: Option<Vec<String>>,
    /// CATALOG-FIELDS-1, optional: the shelf a store lists the app under ("Productivity", "Developer").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// CATALOG-FIELDS-1, optional: the longer text of a detail page (`summary` is the one line of a card).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// CATALOG-FIELDS-1, optional: picture urls, https or a plain path relative to the catalog (resolved like its channels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshots: Option<Vec<String>>,
    /// OS-CATALOG-META-1, optional: search words a store matches besides the name and summary. At most [`MAX_KEYWORDS`], each
    /// at most [`MAX_KEYWORD_LEN`] characters: a writer is refused past that ([`Catalog::parse`]); a reader shows only what
    /// [`catalog_keywords`] keeps, never refusing the entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    /// OS-CATALOG-META-1, optional: the app's documentation page, https only (see [`catalog_docs`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs: Option<String>,
    /// PQ-SIG-1, optional: the publisher's ML-DSA key, introduced by (signed with) `publicKey`. A device that checks it
    /// pins it beside the Ed25519 key; from then on every package of that key must carry a valid `signaturePq`.
    #[serde(default, rename = "publicKeyPq", skip_serializing_if = "Option::is_none")]
    pub public_key_pq: Option<KeyIntro>,
    /// PQ-SIG-1b, optional: the chain of post-quantum key rotations of `publicKey`, oldest first. A device follows it from the
    /// key it pins; a record moves the pin only when both the pinned ML-DSA key and `publicKey` signed it.
    #[serde(default, rename = "publicKeyPqRotations", skip_serializing_if = "Vec::is_empty")]
    pub public_key_pq_rotations: Vec<KeyRotation>,
    /// SIG-ROT-ED-1, optional: the chain of rotations of the Ed25519 key itself, ending at `publicKey`, oldest first. An
    /// installed app pinned to an older key follows it to `publicKey`; a record moves the pin only when the key it replaces
    /// signed it AND, when the device pins an ML-DSA key for that key, the ML-DSA key signed it too.
    #[serde(default, rename = "publicKeyRotations", skip_serializing_if = "Vec::is_empty")]
    pub public_key_rotations: Vec<KeyRotation>,
}

/// PQ-SIG-1: a key-introduction record. The current Ed25519 (minisign) key vouches for a new post-quantum key by signing
/// [`KeyIntro::message`] with minisign. Nothing in the record is trusted until that signature checks against the key the
/// device already pins.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyIntro {
    /// The post-quantum scheme of `key`: [`PQ_ALG`].
    pub alg: String,
    /// The encoded ML-DSA verifying key, base64 (standard alphabet, padded).
    pub key: String,
    /// The record's version, 1 for the first PQ key of an Ed25519 key. Kept for the later rotation record.
    pub version: u32,
    /// minisign signature (the `.minisig` text) of [`KeyIntro::message`] by the introducing Ed25519 key.
    pub signature: String,
}

impl KeyIntro {
    /// The exact bytes the introducing key signs: one `name:value` line each, `\n`-terminated, in this order. `ed_key` is
    /// the introducing minisign key's base64 line, so a record cannot be replayed under another publisher.
    pub fn message(alg: &str, key: &str, version: u32, ed_key: &str) -> Vec<u8> {
        format!("battalionos-key-intro:1\nalg:{alg}\nversion:{version}\nkey:{}\nby:{}\n", key.trim(), ed_key.trim()).into_bytes()
    }
}

/// PQ-SIG-1b: a key rotation record. It replaces the pinned key `prevKey` (version below `version`) with `key`.
/// - A post-quantum rotation (`alg` [`PQ_ALG`]) is accepted only when BOTH signatures over [`KeyRotation::message`] hold:
///   `signaturePq` by the pinned (old) post-quantum key, context [`PQ_ROTATE_CONTEXT`], and `signature` (minisign) by the
///   current Ed25519 key.
/// - SIG-ROT-ED-1: an Ed25519 rotation (`alg` [`DEFAULT_SIG_ALG`], keys are minisign base64 lines) needs `signature` by the
///   old Ed25519 key and, when the device pins an ML-DSA key for that key, `signaturePq` by that ML-DSA key too.
///
/// Losing either key alone, or a compromise of either alone, can never move a pin (while both are pinned). Versions only go
/// up, so a replayed record does nothing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyRotation {
    /// The scheme of the new `key` ([`PQ_ALG`] today).
    pub alg: String,
    /// The new encoded post-quantum verifying key, base64.
    pub key: String,
    /// The new key's version; higher than the version of the key it replaces.
    pub version: u32,
    /// The scheme of the key being replaced.
    #[serde(rename = "prevAlg")]
    pub prev_alg: String,
    /// The key being replaced (base64), the one a device pins.
    #[serde(rename = "prevKey")]
    pub prev_key: String,
    /// minisign signature (the `.minisig` text) of [`KeyRotation::message`] by the current (for an Ed25519 rotation: the old)
    /// Ed25519 key.
    pub signature: String,
    /// The pinned post-quantum key's signature (base64) of [`KeyRotation::message`], context [`PQ_ROTATE_CONTEXT`]. For a
    /// post-quantum rotation, the old post-quantum key's. SIG-ROT-ED-1: may be absent on an Ed25519 rotation of a key that has
    /// no post-quantum key yet (a device that pins one refuses the record without it).
    #[serde(default, rename = "signaturePq", skip_serializing_if = "String::is_empty")]
    pub signature_pq: String,
}

impl KeyRotation {
    /// The exact bytes both keys sign: one `name:value` line each, `\n`-terminated, in this order. It binds the old key,
    /// the new key, the new version and the Ed25519 key (`ed_key`, its base64 line), under its own format tag, so a record
    /// cannot be replayed under another publisher or read as an introduction.
    pub fn message(prev_alg: &str, prev_key: &str, alg: &str, key: &str, version: u32, ed_key: &str) -> Vec<u8> {
        format!(
            "battalionos-key-rotate:1\nprev-alg:{prev_alg}\nprev-key:{}\nalg:{alg}\nversion:{version}\nkey:{}\nby:{}\n",
            prev_key.trim(),
            key.trim(),
            ed_key.trim()
        )
        .into_bytes()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Feed {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    pub contract: u32,
    #[serde(default = "one", rename = "stateSchema")]
    pub state_schema: u32,
    pub platforms: BTreeMap<String, FeedPlatform>,
    /// APP-COMPAT-1: the offered version's `requires` and `engines`, copied from its app.json by the packer, so a device can
    /// tell before any download whether it can run that version. Absent = not said (legacy); the manifest still decides at
    /// install.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<crate::compat::ApiRequire>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub engines: BTreeMap<String, String>,
}

impl Feed {
    /// APP-COMPAT-1: the offered version judged against an OS of version `os` publishing `apis`.
    pub fn compat(&self, os: &crate::Version, apis: &[crate::compat::OsApi]) -> crate::compat::Compat {
        crate::compat::check(&self.requires, &self.engines, os, apis)
    }
}
fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FeedPlatform {
    pub url: String,
    pub signature: String,
    pub sha256: String,
    pub size: u64,
    /// CRYPTO-INV-1: the signature scheme of `signature`. Absent = `minisign-ed25519` (every feed written so far). Nothing
    /// writes it yet and the verifier does not branch on it; it is the seam a hybrid (Ed25519 + ML-DSA) signature uses
    /// later (docs/security/crypto-inventory.md). Not written when absent, so feeds stay byte-identical.
    #[serde(default, rename = "sigAlg", skip_serializing_if = "Option::is_none")]
    pub sig_alg: Option<String>,
    /// PQ-SIG-1, optional: the ML-DSA signature (base64) of the package, made over the file's BLAKE2b-512 (the hash
    /// minisign's prehashed mode signs) with the context [`PQ_CONTEXT`]. Present with `sigAlg` = [`SIG_ALG_HYBRID`].
    #[serde(default, rename = "signaturePq", skip_serializing_if = "Option::is_none")]
    pub signature_pq: Option<String>,
    /// BOS-CATALOG-TOOLS-1, optional: this platform's package ships tools only (no window, no process), copied from app.json
    /// by the packer so a store can say so before any download. Absent = not said. For display only: the installed manifest
    /// decides.
    #[serde(default, rename = "toolOnly", skip_serializing_if = "Option::is_none")]
    pub tool_only: Option<bool>,
    /// BOS-CATALOG-TOOLS-1, optional: the tools this platform's package puts on the Path, name and kind only. Absent = not said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<Vec<FeedTool>>,
}

/// BOS-CATALOG-TOOLS-1: one `cli` entry as a feed names it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FeedTool {
    pub name: String,
    /// `cli` or `mcp`. Text, so a kind added later does not break an older OS's reading of the feed.
    pub kind: String,
}

/// CRYPTO-INV-1: the scheme a feed signature without a `sigAlg` uses.
pub const DEFAULT_SIG_ALG: &str = "minisign-ed25519";
/// PQ-SIG-1: both signatures: the minisign Ed25519 `signature` and the ML-DSA-65 `signaturePq`, over the same bytes.
pub const SIG_ALG_HYBRID: &str = "minisign-ed25519+ml-dsa-65";
/// PQ-SIG-1: the post-quantum scheme a [`KeyIntro`] introduces (FIPS 204, ML-DSA-65).
pub const PQ_ALG: &str = "ml-dsa-65";
/// PQ-SIG-1: the FIPS 204 context string of a package's ML-DSA signature (domain separation from any other ML-DSA use).
pub const PQ_CONTEXT: &[u8] = b"battalionos-package:1";
/// PQ-SIG-1b: the FIPS 204 context string of the old key's signature on a [`KeyRotation`] (never valid as a package one).
pub const PQ_ROTATE_CONTEXT: &[u8] = b"battalionos-key-rotate:1";

impl FeedPlatform {
    /// The signature scheme of this platform's package: `sigAlg`, or [`DEFAULT_SIG_ALG`] when the feed does not say.
    pub fn sig_alg(&self) -> &str {
        self.sig_alg.as_deref().unwrap_or(DEFAULT_SIG_ALG)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogError {
    NotJson(String),
    UnsupportedSchema(u32),
    DuplicateId(String),
    BadId(String),
    NoKey(String),
    NoChannel(String),
    InsecureUrl { id: String, url: String },
    /// The entry says it is another kind of thing (`kind` is set and is not `app`).
    NotAnApp { id: String, kind: String },
    /// OS-CATALOG-META-1: a store field (`keywords`, `docs`) breaks its rule. Refused for a writer only ([`Catalog::parse`]).
    BadMeta { id: String, reason: String },
}
impl std::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use CatalogError::*;
        match self {
            NotJson(e) => write!(f, "catalog is not valid: {e}"),
            UnsupportedSchema(s) => write!(f, "catalog schema {s} is not supported"),
            DuplicateId(i) => write!(f, "app id '{i}' appears twice"),
            BadId(i) => write!(f, "app id '{i}' is not allowed"),
            NoKey(i) => write!(f, "app '{i}' has no public key"),
            NoChannel(i) => write!(f, "app '{i}' has no channel"),
            InsecureUrl { id, url } => write!(f, "app '{id}' channel url '{url}' is not https, file or loopback http"),
            NotAnApp { id, kind } => write!(f, "'{id}' is not an app (its kind is '{kind}'); the Armory lists apps only, so it is skipped"),
            BadMeta { id, reason } => write!(f, "app '{id}': {reason}"),
        }
    }
}
impl std::error::Error for CatalogError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedError {
    NotJson(String),
    BadVersion(String),
    NoPlatforms,
    BadSha256 { platform: String },
    InsecureUrl { platform: String, url: String },
    EmptySignature { platform: String },
}
impl std::fmt::Display for FeedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use FeedError::*;
        match self {
            NotJson(e) => write!(f, "feed is not valid: {e}"),
            BadVersion(v) => write!(f, "feed version '{v}' is not major.minor.patch"),
            NoPlatforms => write!(f, "feed lists no platform"),
            BadSha256 { platform } => write!(f, "sha256 for {platform} is not 64 hex characters"),
            InsecureUrl { platform, url } => write!(f, "package url for {platform} '{url}' is not https, file or loopback http"),
            EmptySignature { platform } => write!(f, "signature for {platform} is empty"),
        }
    }
}
impl std::error::Error for FeedError {}

fn url_ok(u: &str) -> bool {
    // A loopback http url is well formed here; the Armory fetches it only with its developer setting (AND-2).
    // PCREPO-4: `pc://<deviceId>/v1/...` is a paired PC's file, fetched only over TLS pinned at pairing; the Armory accepts it
    // only from that PC's own source.
    u.starts_with("https://") || u.starts_with("file:") || is_loopback_http(u) || u.starts_with("pc://")
}

impl Catalog {
    /// Parse and check one catalog; a broken entry fails the whole file. The Armory uses
    /// [`Catalog::parse_lenient`] so one bad entry does not hide the rest.
    pub fn parse(json: &str) -> Result<Catalog, CatalogError> {
        let c: Catalog = serde_json::from_str(json).map_err(|e| CatalogError::NotJson(e.to_string()))?;
        if c.schema != 2 {
            return Err(CatalogError::UnsupportedSchema(c.schema));
        }
        let mut seen = std::collections::BTreeSet::new();
        for a in &c.apps {
            a.check()?;
            a.check_meta()?;
            if !seen.insert(a.id.clone()) {
                return Err(CatalogError::DuplicateId(a.id.clone()));
            }
        }
        Ok(c)
    }

    /// Entries that pass, and the reason for each that does not (id or `?`, reason).
    #[allow(clippy::type_complexity)]
    pub fn parse_lenient(json: &str) -> Result<(Vec<CatalogApp>, Vec<(String, CatalogError)>), CatalogError> {
        let v: serde_json::Value = serde_json::from_str(json).map_err(|e| CatalogError::NotJson(e.to_string()))?;
        let schema = v.get("schema").and_then(|s| s.as_u64()).unwrap_or(0) as u32;
        if schema != 2 {
            return Err(CatalogError::UnsupportedSchema(schema));
        }
        let (mut ok, mut bad) = (Vec::new(), Vec::new());
        let mut seen = std::collections::BTreeSet::new();
        for raw in v.get("apps").and_then(|a| a.as_array()).cloned().unwrap_or_default() {
            let label = raw.get("id").and_then(|i| i.as_str()).unwrap_or("?").to_string();
            if let Some(kind) = raw.get("kind").and_then(|k| k.as_str()).filter(|k| *k != "app") {
                bad.push((label.clone(), CatalogError::NotAnApp { id: label, kind: kind.to_string() }));
                continue;
            }
            match serde_json::from_value::<CatalogApp>(raw) {
                Err(e) => bad.push((label, CatalogError::NotJson(e.to_string()))),
                Ok(a) => match a.check() {
                    Err(e) => bad.push((label, e)),
                    Ok(()) if !seen.insert(a.id.clone()) => bad.push((label, CatalogError::DuplicateId(a.id))),
                    Ok(()) => ok.push(a),
                },
            }
        }
        Ok((ok, bad))
    }
}

/// OS-CATALOG-META-1: the most `keywords` one catalog entry may carry (the schema's `maxItems`).
pub const MAX_KEYWORDS: usize = 16;
/// OS-CATALOG-META-1: the most characters of one keyword (the schema's `maxLength`).
pub const MAX_KEYWORD_LEN: usize = 40;

/// OS-CATALOG-META-1: the keywords a reader passes to a page: trimmed, non-empty, at most [`MAX_KEYWORD_LEN`] characters,
/// a repeat (ignoring case) dropped, the first [`MAX_KEYWORDS`]. One that breaks a rule is left out, never the entry.
pub fn catalog_keywords(words: Option<&[String]>) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    words
        .unwrap_or_default()
        .iter()
        .map(|w| w.trim())
        .filter(|w| !w.is_empty() && w.chars().count() <= MAX_KEYWORD_LEN && !w.chars().any(char::is_control))
        .filter(|w| seen.insert(w.to_lowercase()))
        .take(MAX_KEYWORDS)
        .map(str::to_string)
        .collect()
}

/// OS-CATALOG-META-1: a docs url a page may link to (https only, with a host); `None` otherwise.
pub fn catalog_docs(url: Option<&str>) -> Option<String> {
    url.map(str::trim).filter(|u| u.strip_prefix("https://").is_some_and(|r| !r.is_empty() && !r.starts_with('/') && !u.chars().any(|c| c.is_whitespace() || c.is_control()))).map(str::to_string)
}

impl CatalogApp {
    /// OS-CATALOG-META-1: the writer's rule for `keywords` and `docs`: everything in them must pass, as [`catalog_keywords`] and
    /// [`catalog_docs`] would keep it. A reader does not call this (one bad keyword never hides an app).
    pub fn check_meta(&self) -> Result<(), CatalogError> {
        let bad = |reason: String| Err(CatalogError::BadMeta { id: self.id.clone(), reason });
        if let Some(k) = &self.keywords {
            if k.len() > MAX_KEYWORDS {
                return bad(format!("{} keywords, at most {MAX_KEYWORDS}", k.len()));
            }
            if catalog_keywords(Some(k)).len() != k.len() || k.iter().any(|w| w.trim() != w) {
                return bad(format!("keywords: each is a trimmed, non-empty word of at most {MAX_KEYWORD_LEN} characters, none repeated"));
            }
        }
        if let Some(d) = &self.docs {
            if catalog_docs(Some(d)).as_deref() != Some(d.as_str()) {
                return bad(format!("docs '{d}' is not an https url"));
            }
        }
        Ok(())
    }

    pub fn check(&self) -> Result<(), CatalogError> {
        if !valid_id(&self.id) {
            return Err(CatalogError::BadId(self.id.clone()));
        }
        if self.public_key.trim().is_empty() {
            return Err(CatalogError::NoKey(self.id.clone()));
        }
        if self.channels.is_empty() {
            return Err(CatalogError::NoChannel(self.id.clone()));
        }
        for u in self.channels.values() {
            if !url_ok(u) {
                return Err(CatalogError::InsecureUrl { id: self.id.clone(), url: u.clone() });
            }
        }
        Ok(())
    }
}

impl Feed {
    pub fn parse(json: &str) -> Result<Feed, FeedError> {
        let f: Feed = serde_json::from_str(json).map_err(|e| FeedError::NotJson(e.to_string()))?;
        if crate::version::Version::parse(&f.version).is_none() {
            return Err(FeedError::BadVersion(f.version));
        }
        if f.platforms.is_empty() {
            return Err(FeedError::NoPlatforms);
        }
        for (name, p) in &f.platforms {
            if p.sha256.len() != 64 || !p.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(FeedError::BadSha256 { platform: name.clone() });
            }
            if !url_ok(&p.url) {
                return Err(FeedError::InsecureUrl { platform: name.clone(), url: p.url.clone() });
            }
            if p.signature.trim().is_empty() {
                return Err(FeedError::EmptySignature { platform: name.clone() });
            }
        }
        Ok(f)
    }
}

/// `http://127.0.0.1:8000/x`, `http://localhost/x`, `http://[::1]:9/x`: an http url to this device itself.
/// Anything with user info (a name and an at sign before the host) or another host is not.
pub fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.contains('@') {
        return false;
    }
    let host = if let Some(v6) = auth.strip_prefix('[') {
        match v6.split_once(']') {
            Some((h, port)) if port.is_empty() || port.starts_with(':') => h,
            _ => return false,
        }
    } else {
        auth.split(':').next().unwrap_or("")
    };
    matches!(host.to_ascii_lowercase().as_str(), "127.0.0.1" | "::1" | "localhost")
}
