// SPDX-License-Identifier: MPL-2.0
//! CM-C4: the signed catalog (design section 7.5). A catalog is `catalog.json` plus `catalog.json.minisig`.
//!
//! - [`TrustList`]: the catalog keys this PC trusts, `<BattalionOS dir>/trust/catalog-keys.json`. The SuperiorSoft entry
//!   is a **placeholder** until the owner decides the real key (C1/Q3); a placeholder never verifies anything.
//! - [`CatalogStore::load`]: fetch, check the signature against a trusted key, parse leniently, and keep the bytes as
//!   the last good copy under `<state>/catalog/`. A catalog that is unsigned, tampered or signed by an unknown key is
//!   **refused** (an unknown key answers [`CatalogRefusal::UntrustedKey`] with the signer's fingerprint, the trust
//!   prompt). When the source is **down** (not wrong), the last good copy is used, checked against the trust list again.
//! - An unsigned local file loads only when the caller says so ([`LoadOpts::allow_unsigned_local`], design Q10) and the
//!   result carries [`UNSIGNED_WARNING`].
//! - [`sign_catalog`], [`sign_manifest`], [`set_manifest_image`], [`set_catalog_publisher`] and [`new_key`] are what
//!   `scripts/catalog-sign` runs.
//!
//! The signature is the Armory's: minisign, prehashed `ED`, written and read by `battalion-host`'s `DeviceKey` and the
//! `minisign-verify` crate. A catalog may carry `signer: {name, publicKey}` so a first-time signer can be offered for
//! trust; that key is only used to show the prompt, and only when it really verified the file.

use base64::Engine as _;
use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::store;
use battalion_services_api::catalog::{CatalogError, ServiceCatalog, Skipped};
use battalion_services_api::sha256_hex;
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
/// The largest catalog or signature this engine reads from a source.
pub const MAX_CATALOG_BYTES: u64 = 4 * 1024 * 1024;
/// How long a catalog fetch may take.
pub const FETCH_TIMEOUT_SECS: u64 = 20;
/// What a catalog source's signature file is called, next to the catalog.
pub const SIG_SUFFIX: &str = ".minisig";
/// The value of the placeholder SuperiorSoft entry's `publicKey`: not a key, so it can never match a signature.
pub const PLACEHOLDER_KEY: &str = "PLACEHOLDER-SUPERIORSOFT-CATALOG-KEY";
pub const UNSIGNED_WARNING: &str = "This catalog is not signed. Nothing proves who wrote it; only add a file you made or trust.";

// ---- keys ----

/// One trusted catalog signer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedKey {
    pub label: String,
    /// The minisign public key line (base64), or [`PLACEHOLDER_KEY`].
    pub public_key: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub placeholder: bool,
}

/// What the person is shown for a key: the minisign key id, and a longer fingerprint of the whole key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyInfo {
    /// The 16 hex digits `minisign` prints for the key.
    pub key_id: String,
    /// sha256 of the key bytes, 32 hex digits in groups of four.
    pub fingerprint: String,
}

fn key_bytes(line: &str) -> Option<Vec<u8>> {
    let b = B64.decode(line.trim()).ok()?;
    (b.len() == 42 && &b[0..2] == b"Ed").then_some(b)
}

fn id_hex(id: &[u8]) -> String {
    id.iter().rev().map(|x| format!("{x:02X}")).collect()
}

/// The key id and fingerprint of a public key line; `None` when it is not a minisign key.
pub fn key_info(line: &str) -> Option<KeyInfo> {
    let b = key_bytes(line)?;
    let h = sha256_hex(&b);
    let fingerprint = h[..32].as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap_or("")).collect::<Vec<_>>().join(" ");
    Some(KeyInfo { key_id: id_hex(&b[2..10]), fingerprint })
}

/// The key id a `.minisig` file names (the signer), `None` for text that is not a minisign signature.
pub fn signature_key_id(sig_text: &str) -> Option<String> {
    let line = sig_text.lines().nth(1)?;
    let b = B64.decode(line.trim()).ok()?;
    (b.len() == 74 && (&b[0..2] == b"Ed" || &b[0..2] == b"ED")).then(|| id_hex(&b[2..10]))
}

/// Check `bytes` against one public key line and a `.minisig` text, with no trust list.
pub fn verify_one(key_line: &str, bytes: &[u8], sig_text: &str) -> Result<(), String> {
    let pk = PublicKey::from_base64(key_line.trim()).map_err(|e| e.to_string())?;
    let sig = Signature::decode(sig_text.trim()).map_err(|e| e.to_string())?;
    pk.verify(bytes, &sig, false).map_err(|e| e.to_string())
}

#[derive(Debug, Serialize, Deserialize)]
struct TrustFile {
    schema: u32,
    keys: Vec<TrustedKey>,
}

/// The trusted catalog keys, kept in one file.
#[derive(Debug, Clone)]
pub struct TrustList {
    path: PathBuf,
    keys: Vec<TrustedKey>,
}

/// The SuperiorSoft entry as shipped: a placeholder (CM-C4 leaves the real key to the owner, C1/Q3).
pub fn placeholder_entry() -> TrustedKey {
    TrustedKey { label: "SuperiorSoft catalog key (PLACEHOLDER: the real key is the owner's decision, C1/Q3)".into(), public_key: PLACEHOLDER_KEY.into(), placeholder: true }
}

impl TrustList {
    /// `<home>/trust/catalog-keys.json` under the BattalionOS dir.
    pub fn default_path(home: &Path) -> PathBuf {
        home.join("trust").join("catalog-keys.json")
    }

    /// Read the list; a missing file is the shipped default (the placeholder only). An unreadable file is an error,
    /// never "empty".
    pub fn load(path: impl Into<PathBuf>) -> std::io::Result<TrustList> {
        let path = path.into();
        let keys = match store::read_json::<TrustFile>(&path)? {
            Some(f) => f.keys,
            None => vec![placeholder_entry()],
        };
        Ok(TrustList { path, keys })
    }

    pub fn keys(&self) -> &[TrustedKey] {
        &self.keys
    }

    /// The usable (not placeholder) key with this minisign key id.
    pub fn find(&self, key_id: &str) -> Option<&TrustedKey> {
        self.keys.iter().find(|k| !k.placeholder && key_info(&k.public_key).is_some_and(|i| i.key_id.eq_ignore_ascii_case(key_id)))
    }

    /// Trust `public_key` under `label` and save. The same key twice is one entry.
    pub fn trust(&mut self, label: &str, public_key: &str) -> Result<KeyInfo, String> {
        let info = key_info(public_key).ok_or("That is not a minisign public key.")?;
        if self.find(&info.key_id).is_none() {
            self.keys.push(TrustedKey { label: label.trim().to_string(), public_key: public_key.trim().to_string(), placeholder: false });
            self.save().map_err(|e| format!("could not save the trust list: {e}"))?;
        }
        Ok(info)
    }

    pub fn save(&self) -> std::io::Result<()> {
        store::write_json(&self.path, &TrustFile { schema: 1, keys: self.keys.clone() })
    }
}

// ---- refusals and results ----

/// A signer this PC does not trust yet: the trust prompt's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyOffer {
    pub key_id: String,
    /// Set when the catalog names its signer's key and that key really verified the file; absent otherwise (the
    /// prompt then says the signature cannot be checked).
    pub public_key: Option<String>,
    pub fingerprint: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogRefusal {
    /// No `.minisig` next to the catalog.
    Unsigned,
    /// The signature is wrong for these bytes: the file was changed, or the signature is not a signature.
    BadSignature(String),
    /// Signed by a key that is not in the trust list.
    UntrustedKey(KeyOffer),
    /// The file is not a catalog.
    NotACatalog(String),
    /// The source did not answer and there is no last good copy.
    SourceDown(String),
}

impl CatalogRefusal {
    /// The stable code the commands answer with.
    pub fn code(&self) -> &'static str {
        match self {
            CatalogRefusal::Unsigned => "catalog-unsigned",
            CatalogRefusal::BadSignature(_) => "catalog-bad-signature",
            CatalogRefusal::UntrustedKey(_) => "catalog-untrusted-key",
            CatalogRefusal::NotACatalog(_) => "bad-catalog",
            CatalogRefusal::SourceDown(_) => "catalog-source-down",
        }
    }
}

impl std::fmt::Display for CatalogRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CatalogRefusal::Unsigned => write!(f, "This catalog has no signature (.minisig), so it was not added."),
            CatalogRefusal::BadSignature(e) => write!(f, "This catalog does not match its signature (it was changed, or the signature is wrong): {e}"),
            CatalogRefusal::UntrustedKey(o) => write!(f, "This catalog is signed by a key you have not trusted ({}).", o.key_id),
            CatalogRefusal::NotACatalog(e) => write!(f, "{e}"),
            CatalogRefusal::SourceDown(e) => write!(f, "The catalog could not be read and there is no saved copy: {e}"),
        }
    }
}
impl std::error::Error for CatalogRefusal {}

/// Who vouched for a loaded catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Signer {
    Trusted { label: String, key_id: String, fingerprint: String },
    /// An unsigned local file the person chose to add anyway.
    UnsignedLocal,
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub source: String,
    pub catalog: ServiceCatalog,
    pub skipped: Vec<Skipped>,
    pub signer: Signer,
    /// The source was down: this is the last good copy.
    pub from_cache: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LoadOpts {
    /// Design Q10: the person explicitly adds an unsigned `file:` catalog, with a warning.
    pub allow_unsigned_local: bool,
}

// ---- fetching ----

/// Where bytes come from: a test's fake, or [`AutoFetch`].
pub trait Fetch: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// `file:` urls (and plain paths) from disk, `https:` over the network. Plain `http:` is refused.
pub struct AutoFetch;

/// The path a `file:` url or a plain path names (`file:///C:/x` is `C:/x`).
pub fn local_path(url: &str) -> Option<PathBuf> {
    let rest = if let Some(r) = url.strip_prefix("file://") {
        let r = r.replace("%20", " ");
        let b = r.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[2] == b':' { r[1..].to_string() } else { r }
    } else if url.starts_with("https:") || url.starts_with("http:") {
        return None;
    } else {
        url.to_string()
    };
    Some(PathBuf::from(rest))
}

fn is_local(url: &str) -> bool {
    local_path(url).is_some()
}

impl Fetch for AutoFetch {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        use std::io::Read;
        if let Some(p) = local_path(url) {
            let len = std::fs::metadata(&p).map_err(|e| format!("{}: {e}", p.display()))?.len();
            if len > MAX_CATALOG_BYTES {
                return Err(format!("{} is larger than {MAX_CATALOG_BYTES} bytes", p.display()));
            }
            return std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()));
        }
        if !url.starts_with("https://") {
            return Err("a catalog url must be https: or file:".into());
        }
        let resp = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS)).build().get(url).call().map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        resp.into_reader().take(MAX_CATALOG_BYTES + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
        if out.len() as u64 > MAX_CATALOG_BYTES {
            return Err(format!("the catalog is larger than {MAX_CATALOG_BYTES} bytes"));
        }
        Ok(out)
    }
}

fn sig_url(source: &str) -> String {
    format!("{source}{SIG_SUFFIX}")
}

// ---- the store ----

/// The catalog sources of one engine: its trust list, its `<state>/catalog/` folder and a way to fetch.
pub struct CatalogStore {
    dir: PathBuf,
    pub trust: TrustList,
    fetch: Box<dyn Fetch>,
}

#[derive(Serialize, Deserialize, Default)]
struct SourcesFile {
    sources: Vec<String>,
}

/// The signer a catalog names in its own text (`signer.publicKey`), to offer for trust. Never trusted by itself.
fn claimed_signer(body: &[u8]) -> Option<(String, Option<String>)> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let s = v.get("signer")?;
    Some((s.get("publicKey")?.as_str()?.to_string(), s.get("name").and_then(|n| n.as_str()).map(str::to_string)))
}

/// Check `body` against `sig_text`: the signer must be in `trust`. The one gate every load passes.
pub fn verify(body: &[u8], sig_text: &str, trust: &TrustList) -> Result<TrustedKey, CatalogRefusal> {
    let id = signature_key_id(sig_text).ok_or_else(|| CatalogRefusal::BadSignature("that is not a minisign signature".into()))?;
    if let Some(k) = trust.find(&id) {
        verify_one(&k.public_key, body, sig_text).map_err(CatalogRefusal::BadSignature)?;
        return Ok(k.clone());
    }
    let mut offer = KeyOffer { key_id: id.clone(), public_key: None, fingerprint: None, name: None };
    if let Some((line, name)) = claimed_signer(body) {
        if key_info(&line).is_some_and(|i| i.key_id == id) && verify_one(&line, body, sig_text).is_ok() {
            offer.fingerprint = key_info(&line).map(|i| i.fingerprint);
            offer.public_key = Some(line);
            offer.name = name;
        }
    }
    Err(CatalogRefusal::UntrustedKey(offer))
}

/// CM-SEC4 M4: check one `service.json` of a loaded catalog. The entry's own `publicKey` counts only when the catalog
/// that names it verified against a trusted key ([`Signer::Trusted`]): that signature vouches for the entry. In an
/// unsigned local catalog the entry key sits in the same unsigned file and proves nothing, so the manifest must be
/// signed by a key in the trust list itself. A placeholder trust entry never verifies.
pub fn verify_manifest(entry_key: &str, signer: &Signer, trust: &TrustList, bytes: &[u8], sig_text: &str) -> Result<(), String> {
    if let Some(k) = signature_key_id(sig_text).and_then(|id| trust.find(&id)) {
        if verify_one(&k.public_key, bytes, sig_text).is_ok() {
            return Ok(());
        }
    }
    match signer {
        Signer::Trusted { .. } => {
            let line = battalion_host::armory::trust::key_line(entry_key).ok_or("its publicKey is empty")?;
            verify_one(&line, bytes, sig_text).map_err(|_| "service.json is not signed by the entry's publicKey".to_string())
        }
        Signer::UnsignedLocal => Err("the catalog is unsigned, so its publicKey proves nothing; service.json must be signed by a trusted catalog key".into()),
    }
}

impl CatalogStore {
    pub fn new(catalog_dir: impl Into<PathBuf>, trust: TrustList, fetch: Box<dyn Fetch>) -> CatalogStore {
        CatalogStore { dir: catalog_dir.into(), trust, fetch }
    }

    fn cache_dir(&self, source: &str) -> PathBuf {
        self.dir.join(&sha256_hex(source.as_bytes())[..16])
    }

    fn parse(source: &str, text: &str) -> Result<(ServiceCatalog, Vec<Skipped>), CatalogRefusal> {
        ServiceCatalog::parse(text).map_err(|e: CatalogError| CatalogRefusal::NotACatalog(format!("{source}: {e}")))
    }

    /// Load one source. See the module text for the rules.
    pub fn load(&self, source: &str, opts: LoadOpts) -> Result<Loaded, CatalogRefusal> {
        self.load_keep(source, opts, true)
    }

    /// CM-A7b: the same checks as [`CatalogStore::load`], but a catalog that passes is not kept as the last good copy
    /// (the "who signed this?" probe before the person adds a source saves nothing). A source that is down still
    /// answers its last good copy.
    pub fn check(&self, source: &str, opts: LoadOpts) -> Result<Loaded, CatalogRefusal> {
        self.load_keep(source, opts, false)
    }

    fn load_keep(&self, source: &str, opts: LoadOpts, keep: bool) -> Result<Loaded, CatalogRefusal> {
        let body = match self.fetch.get(source) {
            Ok(b) => b,
            Err(down) => return self.last_good(source, &down),
        };
        let text = String::from_utf8(body.clone()).map_err(|_| CatalogRefusal::NotACatalog(format!("{source}: not text")))?;
        let sig = match self.fetch.get(&sig_url(source)) {
            Ok(s) => String::from_utf8_lossy(&s).into_owned(),
            Err(_) if opts.allow_unsigned_local && is_local(source) => {
                let (catalog, skipped) = Self::parse(source, &text)?;
                return Ok(Loaded { source: source.into(), catalog, skipped, signer: Signer::UnsignedLocal, from_cache: false, warning: Some(UNSIGNED_WARNING.into()) });
            }
            Err(_) => return Err(CatalogRefusal::Unsigned),
        };
        let key = verify(&body, &sig, &self.trust)?;
        let (catalog, skipped) = Self::parse(source, &text)?;
        let dir = self.cache_dir(source);
        // Only a catalog that passed is kept; a refused one never touches the last good copy.
        let kept = if !keep { Ok(()) } else { store::write_atomic(&dir.join("catalog.json"), &body).and_then(|_| store::write_atomic(&dir.join("catalog.json.minisig"), sig.as_bytes())).and_then(|_| store::write_atomic(&dir.join("source.txt"), source.as_bytes())) };
        let info = key_info(&key.public_key).unwrap_or(KeyInfo { key_id: String::new(), fingerprint: String::new() });
        Ok(Loaded {
            source: source.into(),
            catalog,
            skipped,
            signer: Signer::Trusted { label: key.label, key_id: info.key_id, fingerprint: info.fingerprint },
            from_cache: false,
            warning: kept.err().map(|e| format!("the catalog loaded but its offline copy could not be saved: {e}")),
        })
    }

    /// The source did not answer: the last good copy, checked against the trust list as it is now.
    fn last_good(&self, source: &str, down: &str) -> Result<Loaded, CatalogRefusal> {
        let dir = self.cache_dir(source);
        let (Ok(body), Ok(sig)) = (std::fs::read(dir.join("catalog.json")), std::fs::read_to_string(dir.join("catalog.json.minisig"))) else {
            return Err(CatalogRefusal::SourceDown(down.to_string()));
        };
        let key = verify(&body, &sig, &self.trust)?;
        let (catalog, skipped) = Self::parse(source, &String::from_utf8_lossy(&body))?;
        let info = key_info(&key.public_key).unwrap_or(KeyInfo { key_id: String::new(), fingerprint: String::new() });
        Ok(Loaded {
            source: source.into(),
            catalog,
            skipped,
            signer: Signer::Trusted { label: key.label, key_id: info.key_id, fingerprint: info.fingerprint },
            from_cache: true,
            warning: Some(format!("The catalog could not be reached ({down}); showing the last good copy.")),
        })
    }

    // ---- the list of sources ----

    pub fn sources(&self) -> std::io::Result<Vec<String>> {
        Ok(store::read_json::<SourcesFile>(&self.dir.join("sources.json"))?.unwrap_or_default().sources)
    }

    /// Remember a source (after it loaded, or after the person trusted its signer). The same source twice is one.
    pub fn add_source(&self, source: &str) -> std::io::Result<()> {
        let mut s = self.sources()?;
        if !s.iter().any(|x| x == source) {
            s.push(source.to_string());
            store::write_json(&self.dir.join("sources.json"), &SourcesFile { sources: s })?;
        }
        Ok(())
    }
}

// ---- signing (scripts/catalog-sign) ----

/// Paths the signing tool never reads or writes: the owner's real signing keys.
const FORBIDDEN_KEY_DIRS: [&str; 2] = ["battalionos-signing", ".infantry-keys"];

/// `Err` when `path` is inside one of the owner's real key folders.
pub fn refuse_real_key_path(path: &Path) -> Result<(), String> {
    let text = path.to_string_lossy().to_lowercase().replace('\\', "/");
    match FORBIDDEN_KEY_DIRS.iter().find(|d| text.split('/').any(|c| c == **d)) {
        Some(d) => Err(format!("{} is inside {d}: catalog-sign never touches the real signing keys", path.display())),
        None => Ok(()),
    }
}

/// A new throwaway key: the secret box text and the public key line.
pub fn new_key(comment: &str) -> Result<(String, String), String> {
    let k = DeviceKey::generate().map_err(|e| e.to_string())?;
    Ok((k.secret_box(comment), k.public_line()))
}

/// The `.minisig` text for `catalog` (which must itself be a readable catalog) under the unencrypted secret key `secret`.
pub fn sign_catalog(secret: &str, catalog: &[u8], comment: &str) -> Result<String, String> {
    let text = std::str::from_utf8(catalog).map_err(|_| "the catalog is not text".to_string())?;
    ServiceCatalog::parse(text).map_err(|e| e.to_string())?;
    let k = DeviceKey::parse_secret(secret, "the catalog key").map_err(|e| e.to_string())?;
    Ok(k.sign_with(catalog, comment, "signature from catalog-sign"))
}

/// The `.minisig` text for a `service.json` (which must itself parse as a valid manifest) under the publisher's
/// unencrypted secret key: what a catalog entry's `manifestSigUrl` points at (CM-C1L, the local pipeline).
pub fn sign_manifest(secret: &str, manifest: &[u8], comment: &str) -> Result<String, String> {
    let text = std::str::from_utf8(manifest).map_err(|_| "the manifest is not text".to_string())?;
    battalion_services_api::manifest::ServiceManifest::parse(text).map_err(|e| e.to_string())?;
    let k = DeviceKey::parse_secret(secret, "the publisher key").map_err(|e| e.to_string())?;
    Ok(k.sign_with(manifest, comment, "signature from catalog-sign"))
}

/// A `service.json` with its `image` pinned to `reference@digest` on `platforms` and, when given, its
/// `signature.cosign.key` set to `cosign_pub` (a PEM public key). The result must still parse as a manifest (CM-C1L).
pub fn set_manifest_image(manifest: &str, reference: &str, digest: &str, platforms: &[String], cosign_pub: Option<&str>) -> Result<String, String> {
    let mut v: serde_json::Value = serde_json::from_str(manifest).map_err(|e| format!("the manifest is not JSON: {e}"))?;
    let o = v.as_object_mut().ok_or("the manifest is not a JSON object")?;
    let image = o.entry("image").or_insert_with(|| serde_json::json!({}));
    image["ref"] = serde_json::json!(reference);
    image["digest"] = serde_json::json!(digest);
    if !platforms.is_empty() {
        image["platforms"] = serde_json::json!(platforms);
    }
    if let Some(k) = cosign_pub {
        o.insert("signature".into(), serde_json::json!({"cosign": {"key": k.trim_end().to_string() + "
"}}));
    }
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "
";
    battalion_services_api::manifest::ServiceManifest::parse(&out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// A catalog whose every entry's `publicKey`, and its `signer`, is `public_line` (the local pipeline signs the
/// manifests and the catalog with one test key). The result must still parse as a catalog (CM-C1L).
pub fn set_catalog_publisher(catalog: &str, signer_name: &str, public_line: &str) -> Result<String, String> {
    let mut v: serde_json::Value = serde_json::from_str(catalog).map_err(|e| format!("the catalog is not JSON: {e}"))?;
    for e in v["services"].as_array_mut().ok_or("the catalog has no services")? {
        e["publicKey"] = serde_json::json!(public_line);
    }
    v["signer"] = serde_json::json!({"name": signer_name, "publicKey": public_line});
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "
";
    ServiceCatalog::parse(&out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// The public key line of a secret key text.
pub fn public_of(secret: &str) -> Result<String, String> {
    Ok(DeviceKey::parse_secret(secret, "the catalog key").map_err(|e| e.to_string())?.public_line())
}
