// SPDX-License-Identifier: MPL-2.0
//! PCREPO-4: the "Your PC" Armory source (`pc:<deviceId>`), the phone half of serving the PC's "My apps" (design:
//! PCREPO-0 DESIGN.md, sections 3 and 5).
//!
//! ```text
//! pair     battalion://pair?v=2&e=host[:port],..&c=<pin b64url>&k=<code>   (PCREPO-8, short; the long v=1 form still reads)
//!          -> TLS (leaf sha256 == cert, else nothing is sent) -> POST /v1/pair {code, deviceName} -> {deviceId, secret}
//!          -> v=2: GET /v1/hello over the same pinned TLS -> {name, pub}: the pub is pinned from here (the cert authenticates the PC)
//!          os.json armory.pcSources += {id, name, endpoints, cert, pub}; the secret -> <home>/keys/pc-sources/<id>.secret
//! fetch    pc://<id>/v1/<path> -> each endpoint in turn (the last one that answered first, kept in os.json `lastOk`),
//!          pinned TLS 1.3, Authorization: Bearer <id>.<secret>
//! refresh  PC-TAILNET-1: after a fresh list, GET /v1/hello -> {endpoints}: the PC's addresses as they are now (LAN, overlay
//!          such as Tailscale, IPv6 unique-local) replace the stored ones, so a phone paired at home reaches the PC away
//! list     /v1/catalog.json, channel urls relative to /v1/; an entry is listed only when its publicKey is the pinned pub
//! install  the usual path: feed (package urls relative to the feed, never another host), size, sha256, minisign
//!          against the pinned key, manifest, pages_only
//! offline  the last good list (the catalog cache), the PC shown "offline"; a 401 shows "no longer paired" and lists nothing
//! ```
//!
//! The pairing, pin and bearer formats follow the runner link (PCREPO-0 section 2): the certificate pin is the lower-case
//! hex SHA-256 of the leaf certificate DER, with no CA and no host name check. CRYPTO-TAG-1: a pin may name its hash
//! (`sha256:` / `sha384:`, [`super::pcrepo::tls::CertPin`]); a bare pin is SHA-256. The short QR's `c` is the raw digest,
//! so its length names the hash (32 bytes SHA-256, 48 bytes SHA-384). Numbers are settings in `os.json`
//! `"pcRepo"` ([`PcRepoSettings`]).

use super::pcrepo::tls::CertPin;
use super::*;
use std::collections::HashMap;
use std::sync::Mutex;

/// The url scheme the Armory uses inside for a paired PC: `pc://<deviceId>/v1/...`.
pub const PC_SCHEME: &str = "pc://";
/// The source name of a paired PC in a listing: `pc:<deviceId>`.
pub const PC_SOURCE_PREFIX: &str = "pc:";

/// `os.json` -> `"pcRepo": { ... }` (the phone's part).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct PcRepoSettings {
    /// A newer version of an app installed from Your PC is installed without asking. Off: the phone asks (the Update button).
    pub auto_update: bool,
    /// Per endpoint: how long to wait for the PC to answer the connection.
    pub connect_timeout_ms: u64,
    /// PCREPO-6: how often (minutes) the shell asks each paired PC for its list while BattalionOS is open.
    pub poll_minutes: u64,
    /// PC-TAILNET-1: the most addresses kept for one PC when it names its current ones (`/v1/hello` `endpoints`).
    pub max_endpoints: usize,
}

impl Default for PcRepoSettings {
    fn default() -> Self {
        PcRepoSettings { auto_update: false, connect_timeout_ms: 2_000, poll_minutes: 15, max_endpoints: 16 }
    }
}

impl PcRepoSettings {
    pub fn load(paths: &Paths) -> PcRepoSettings {
        battalion_app_api::settings::section(&paths.os_json(), "pcRepo")
    }
}

/// A `battalion://pair` payload (v=1 long, v=2 short), checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairPayload {
    /// The PC's name; the short form carries none ("Your PC" until `/v1/hello` names it).
    pub name: String,
    /// `https://host:port`, in the PC's order (LAN first, then Tailscale).
    pub endpoints: Vec<String>,
    /// The PC's certificate pin as [`CertPin::text`] writes it: lower-case hex SHA-256 (bare), or `sha384:<hex>`.
    pub cert: String,
    /// The PC publisher key (minisign base64 line): the only key whose apps this source lists. `None` in the short form: it
    /// is read from `/v1/hello` over the pinned TLS while pairing.
    pub key: Option<String>,
    /// The one-time pair code, upper case, as `XXXX-XXXX-XXXX-XXXX`.
    pub code: String,
}

/// One paired PC (`os.json` `armory.pcSources[]`). The secret is never here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PcSource {
    pub id: String,
    pub name: String,
    pub endpoints: Vec<String>,
    pub cert: String,
    #[serde(rename = "pub")]
    pub key: String,
    #[serde(default)]
    pub paired_at: u64,
    /// PC-TAILNET-1: the endpoint that answered last; tried first next time (also after a restart).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok: Option<String>,
}

/// PC-TAILNET-1: the order the phone dials a PC's endpoints in: the one that answered last first, then the rest in the PC's
/// order (home network, overlay, IPv6 unique-local). A remembered endpoint the PC no longer names is not dialled.
pub fn dial_order(endpoints: &[String], last_ok: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(l) = last_ok.filter(|l| endpoints.iter().any(|e| e == l)) {
        out.push(l.to_string());
    }
    for e in endpoints {
        if !out.contains(e) {
            out.push(e.clone());
        }
    }
    out
}

/// PC-TAILNET-1: the endpoints to keep after the PC named its current ones (`/v1/hello` `endpoints`): the PC's list in its
/// order (each checked as at pairing; a bad one is skipped), then the endpoint that just answered when the PC left it out,
/// at most `max`. `None` when the PC named none that reads (an older PC): the stored list stays as it is.
pub fn merge_endpoints(named: &[String], answered: &str, max: usize) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for e in named.iter().filter_map(|e| check_endpoint(e).ok()) {
        if !out.contains(&e) && out.len() < max.max(1) {
            out.push(e);
        }
    }
    if out.is_empty() {
        return None;
    }
    if !out.iter().any(|e| e == answered) {
        if out.len() >= max.max(1) {
            out.pop();
        }
        out.push(answered.to_string());
    }
    Some(out)
}

/// PC-TAILNET-1: saves which endpoint of PC `id` answered and, when given, the PC's current endpoints. Writes os.json only when
/// something changed (a request that answers at the same endpoint as before writes nothing).
fn remember(paths: &Paths, id: &str, answered: &str, endpoints: Option<Vec<String>>) {
    let Some(src) = pc_sources(paths).into_iter().find(|s| s.id == id) else { return };
    let endpoints = endpoints.filter(|e| *e != src.endpoints);
    if src.last_ok.as_deref() == Some(answered) && endpoints.is_none() {
        return;
    }
    let _ = edit_sources(paths, |list| {
        for x in list.iter_mut().filter(|x| x.get("id").and_then(|i| i.as_str()) == Some(id)) {
            if let Some(o) = x.as_object_mut() {
                o.insert("lastOk".into(), serde_json::Value::String(answered.to_string()));
                if let Some(e) = &endpoints {
                    o.insert("endpoints".into(), serde_json::json!(e));
                }
            }
        }
    });
}

impl PcSource {
    pub fn source(&self) -> String {
        format!("{PC_SOURCE_PREFIX}{}", self.id)
    }
    fn base(&self) -> String {
        format!("{PC_SCHEME}{}/v1/", self.id)
    }
}

/// What the phone last saw of a paired PC.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PcStatus {
    pub online: bool,
    /// The PC said this phone is no longer paired (401).
    pub unpaired: bool,
    /// Milliseconds since 1970 of the last answer.
    pub last_seen_ms: Option<u64>,
    pub error: Option<String>,
}

/// One paired PC in a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PcListing {
    pub id: String,
    pub name: String,
    pub source: String,
    #[serde(flatten)]
    pub status: PcStatus,
    /// The list shown is the last saved one (the PC did not answer).
    pub stale: bool,
}

fn bad(m: impl Into<String>) -> ArmoryError {
    ArmoryError::PcSource(m.into())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// `%XX` decoded; `+` stays `+` (a base64 key carries it).
fn pct_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `https://host:port` (a trailing `/` dropped), or why not.
fn check_endpoint(ep: &str) -> std::result::Result<String, String> {
    let e = ep.trim().trim_end_matches('/');
    let rest = e.strip_prefix("https://").ok_or_else(|| format!("endpoint {e} is not https"))?;
    if rest.is_empty() || rest.contains(['/', '?', '#', '@', ' ']) {
        return Err(format!("endpoint {e} is not https://host:port"));
    }
    Ok(e.to_string())
}

/// A device id the PC returns: used in urls and file names.
fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

/// The port a short-form endpoint without one uses (the PC's default `pcRepo.port`).
const SHORT_DEFAULT_PORT: u16 = 18994;
const CODE_SYMBOLS: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Parse and check a `battalion://pair?...` payload (the QR text, or the same text pasted): the short v=2 form
/// (`e`, `c`, `k`) or the long v=1 form (`name`, `ep`, `cert`, `pub`, `code`).
pub fn parse_pair(text: &str) -> Result<PairPayload> {
    let t = text.trim();
    let query = t.strip_prefix("battalion://pair?").ok_or_else(|| bad("this is not a BattalionOS pairing code (it starts with battalion://pair?)"))?;
    let mut f: HashMap<&str, Vec<String>> = HashMap::new();
    for part in query.split('&').filter(|p| !p.is_empty()) {
        let (k, val) = part.split_once('=').unwrap_or((part, ""));
        let val = pct_decode(val).ok_or_else(|| bad(format!("'{k}' is not readable")))?;
        f.entry(k).or_default().push(val); // a later minor field: kept, unused
    }
    let one = |k: &str| f.get(k).and_then(|v| v.first()).cloned();
    let short = match one("v").as_deref() {
        Some("1") => false,
        Some("2") => true,
        Some(other) => return Err(bad(format!("pairing version {other} is newer than this phone understands (v=1, v=2); update BattalionOS"))),
        None => return Err(bad("the pairing code has no version (v=1 or v=2)")),
    };
    let eps: Vec<String> = if short {
        one("e").unwrap_or_default().split(',').map(str::trim).filter(|e| !e.is_empty()).map(long_endpoint).collect()
    } else {
        f.get("ep").cloned().unwrap_or_default()
    };
    let endpoints = eps.iter().map(|e| check_endpoint(e)).collect::<std::result::Result<Vec<_>, _>>().map_err(bad)?;
    if endpoints.is_empty() {
        return Err(bad(format!("the pairing code names no address of the PC ({})", if short { "e" } else { "ep" })));
    }
    let cert = if short {
        pin_hex_of_b64url(one("c").unwrap_or_default().trim()).ok_or_else(|| bad("the certificate pin (c) is not 43 base64url characters (SHA-256) or 64 (SHA-384)"))?
    } else {
        CertPin::parse(&one("cert").unwrap_or_default()).ok_or_else(|| bad("the certificate pin (cert) is not 64 hex characters (or sha256:/sha384: and its hex)"))?.text()
    };
    let key = if short {
        None
    } else {
        let key = one("pub").unwrap_or_default().trim().to_string();
        if minisign_verify::PublicKey::from_base64(&key).is_err() {
            return Err(bad("the PC's publisher key (pub) is not a minisign public key"));
        }
        Some(key)
    };
    let code = one(if short { "k" } else { "code" }).unwrap_or_default().trim().to_ascii_uppercase();
    let symbols = code.chars().filter(|c| *c != '-').count();
    if symbols != 16 || !code.chars().all(|c| c == '-' || CODE_SYMBOLS.contains(c)) {
        return Err(bad("the one-time code is not 16 symbols (XXXX-XXXX-XXXX-XXXX)"));
    }
    // Sent as the PC shows it (XXXX-XXXX-XXXX-XXXX); the short form carries it without dashes.
    let bare: Vec<char> = code.chars().filter(|c| *c != '-').collect();
    let code = bare.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("-");
    let name = clean_pc_name(one("name").as_deref()).unwrap_or_else(|| "Your PC".into());
    Ok(PairPayload { name, endpoints, cert, key, code })
}

fn clean_pc_name(n: Option<&str>) -> Option<String> {
    n.map(|n| n.trim().to_string()).filter(|n| !n.is_empty() && n.len() <= 64 && !n.chars().any(char::is_control))
}

/// A short-form endpoint (`host`, `host:port`, `[v6]:port`) as `https://host:port`.
fn long_endpoint(e: &str) -> String {
    let has_port = match e.rfind(']') {
        Some(b) => e[b..].contains(':'),
        None => e.contains(':'),
    };
    if has_port { format!("https://{e}") } else { format!("https://{e}:{SHORT_DEFAULT_PORT}") }
}

/// A base64url (unpadded) pin as [`CertPin::text`]: 32 bytes = SHA-256 (bare hex), 48 bytes = SHA-384 (`sha384:<hex>`);
/// `None` for any other length.
fn pin_hex_of_b64url(s: &str) -> Option<String> {
    use base64::Engine;
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()?;
    CertPin::from_digest(&b).map(|p| p.text())
}

// ---- the paired PCs: os.json and the secret --------------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ArmoryPc {
    pc_sources: Vec<PcSource>,
}

/// Every paired PC, read from `os.json` now (pairing writes it while the Armory runs).
pub fn pc_sources(paths: &Paths) -> Vec<PcSource> {
    let s: ArmoryPc = battalion_app_api::settings::section(&paths.os_json(), "armory");
    s.pc_sources.into_iter().filter(|p| safe_id(&p.id)).collect()
}

fn secret_path(paths: &Paths, id: &str) -> PathBuf {
    paths.root().join("keys").join("pc-sources").join(format!("{id}.secret"))
}

fn read_secret(paths: &Paths, id: &str) -> Option<String> {
    std::fs::read_to_string(secret_path(paths, id)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The secret lives in the OS's private storage (on Android the app's own data folder), never in `os.json`.
fn write_secret(paths: &Paths, id: &str, secret: &str) -> io::Result<()> {
    let p = secret_path(paths, id);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    store::write_atomic(&p, secret.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Read-modify-write `os.json` `armory.pcSources`. A corrupt os.json is the person's file: refused, never overwritten.
fn edit_sources(paths: &Paths, f: impl FnOnce(&mut Vec<serde_json::Value>)) -> Result<()> {
    edit_os_json(paths, |armory| {
        let list = armory.entry("pcSources").or_insert_with(|| serde_json::json!([]));
        if !list.is_array() {
            *list = serde_json::json!([]);
        }
        f(list.as_array_mut().expect("array"));
    })
}

/// Read-modify-write the `os.json` `armory` object. A corrupt os.json is the person's file: refused, never overwritten.
fn edit_os_json(paths: &Paths, f: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>)) -> Result<()> {
    let mut os: serde_json::Value = match store::read_json(&paths.os_json()) {
        Ok(v) => v.unwrap_or_else(|| serde_json::json!({})),
        Err(e) => return Err(bad(format!("os.json is unreadable, left as it was: {e}"))),
    };
    let obj = os.as_object_mut().ok_or_else(|| bad("os.json is not an object"))?;
    let armory = obj.entry("armory").or_insert_with(|| serde_json::json!({}));
    let armory = armory.as_object_mut().ok_or_else(|| bad("os.json armory is not an object"))?;
    f(armory);
    paths.ensure()?;
    store::write_json(&paths.os_json(), &os)?;
    Ok(())
}

// ---- pinned TLS --------------------------------------------------------------------------------------------------------------

/// The text a refused pin carries, so a caller can tell it from "not reachable".
const PIN_REFUSED: &str = "certificate does not match the pin";

/// Accepts exactly the leaf whose hash (the pin's algorithm) is the pin. No CA, no host name; the handshake signature
/// is still checked.
#[derive(Debug)]
struct PinVerifier {
    pin: CertPin,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if self.pin.matches(end_entity.as_ref()) {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(PIN_REFUSED.into()))
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// PHONE-SYNC-LIVE-1: the build this OS names itself as on every call to a paired PC (set once at start, [`set_client_version`]).
static CLIENT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The shell's version at start (`package_info().version`): every PC call then carries `X-Battalion-Client:
/// BattalionOS-<Android|Desktop>/<version>` and the same User-Agent, so the PC's devices.json and os.log name the phone build.
/// The first call wins.
pub fn set_client_version(version: &str) {
    let _ = CLIENT.set(client_string(version));
}

/// `BattalionOS-Android/<version>` on a phone, `BattalionOS-Desktop/<version>` elsewhere.
pub fn client_string(version: &str) -> String {
    let side = if cfg!(target_os = "android") { "Android" } else { "Desktop" };
    format!("BattalionOS-{side}/{}", version.trim())
}

/// What a PC call names itself as (the crate version when the shell set none, as in tests).
pub fn client() -> &'static str {
    CLIENT.get_or_init(|| client_string(env!("CARGO_PKG_VERSION")))
}

/// A ureq agent that speaks TLS 1.3 to the PC whose certificate has `pin`, and to nothing else.
fn pinned_agent(pin: &str, connect_ms: u64, read_ms: u64) -> io::Result<ureq::Agent> {
    let provider = crate::tls::provider();
    let pin = CertPin::parse(pin).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the paired certificate pin is not readable"))?;
    let verifier = PinVerifier { pin, provider: provider.clone() };
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| io::Error::other(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(ureq::AgentBuilder::new() // tls-guard: ok (its own pinned config, on crate::tls::provider())
        .tls_config(Arc::new(cfg))
        .timeout_connect(std::time::Duration::from_millis(connect_ms))
        .timeout_read(std::time::Duration::from_millis(read_ms))
        .timeout_write(std::time::Duration::from_millis(read_ms))
        .user_agent(client())
        .middleware(|req: ureq::Request, next: ureq::MiddlewareNext| next.handle(req.set("X-Battalion-Client", client())))
        .build())
}

fn is_pin_refusal(e: &ureq::Error) -> bool {
    let mut s = e.to_string();
    if let ureq::Error::Transport(t) = e {
        if let Some(src) = std::error::Error::source(t) {
            s.push_str(&src.to_string());
        }
    }
    s.contains(PIN_REFUSED)
}

// ---- pairing errors (PCREPO-8: one plain sentence per case) -------------------------------------------------------------

/// The PC refused the one-time code: it was used, it expired, or another code is live.
pub const PAIR_CODE_EXPIRED: &str = "Code expired: click Pair a phone again on your PC";
/// No endpoint answered.
pub const PAIR_UNREACHABLE: &str = "Can't reach your PC. On the PC, turn on Allow on my home network; on the go, check Tailscale is on";
/// An endpoint answered with another certificate than the QR's pin. Nothing was sent to it.
pub const PAIR_WRONG_PC: &str = "This isn't the PC that made the code";
const PAIR_TOO_MANY: &str = "Too many tries: wait a minute, then click Pair a phone again on your PC";

/// The words for a refused `POST /v1/pair` (the HTTP status, and the PC's own reason when it gave one).
fn refused_text(status: u16, name: &str, why: Option<&str>) -> String {
    match status {
        401 | 403 | 410 => PAIR_CODE_EXPIRED.to_string(),
        429 => PAIR_TOO_MANY.to_string(),
        _ => format!("{name} refused the pairing ({status}{}); click Pair a phone again on your PC", why.map(|w| format!(": {w}")).unwrap_or_default()),
    }
}

/// The short form: after pairing, `GET /v1/hello` over the same pinned agent; returns the PC's `(name, pub)`. The pub is
/// pinned from here on (the certificate pin is what authenticates the PC).
fn pair_hello(agent: &ureq::Agent, ep: &str, id: &str, secret: &str) -> Result<(String, String)> {
    let resp = match agent.get(&format!("{ep}/v1/hello")).set("Authorization", &format!("Bearer {id}.{secret}")).call() {
        Ok(r) => r,
        Err(e) if is_pin_refusal(&e) => return Err(bad(PAIR_WRONG_PC)),
        Err(e) => return Err(bad(format!("your PC paired but did not say who it is ({e}); click Pair a phone again on your PC"))),
    };
    let v: serde_json::Value = resp.into_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let key = v.get("pub").and_then(|k| k.as_str()).unwrap_or_default().trim().to_string();
    if minisign_verify::PublicKey::from_base64(&key).is_err() {
        return Err(bad("your PC did not give a usable publisher key; click Pair a phone again on your PC"));
    }
    let name = clean_pc_name(v.get("name").and_then(|n| n.as_str())).unwrap_or_else(|| "Your PC".into());
    Ok((name, key))
}

// ---- the transport: pc:// urls -----------------------------------------------------------------------------------------------

/// What the transport remembers between requests (shared with the [`Armory`] that shows it).
#[derive(Default)]
pub(crate) struct PcState {
    status: Mutex<HashMap<String, PcStatus>>,
}

impl PcState {
    fn set(&self, id: &str, f: impl FnOnce(&mut PcStatus)) {
        let mut m = self.status.lock().unwrap_or_else(|p| p.into_inner());
        f(m.entry(id.to_string()).or_default());
    }
    pub(crate) fn get(&self, id: &str) -> Option<PcStatus> {
        self.status.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned()
    }
}

pub(crate) fn offline_text(name: &str) -> String {
    format!("Your PC ({name}) is offline. Open BattalionOS on the PC (same Wi-Fi, or Tailscale)")
}
pub(crate) fn unpaired_text(name: &str) -> String {
    format!("this phone is no longer paired with {name}; pair it again from the PC (Settings > Your phone)")
}

/// Fetches `pc://` urls with the pinned TLS and the device bearer; any other url goes to `inner`.
pub(crate) struct PcRouter {
    pub(crate) inner: Arc<dyn Fetcher>,
    pub(crate) paths: Paths,
    pub(crate) read_ms: u64,
    pub(crate) state: Arc<PcState>,
}

impl Fetcher for PcRouter {
    fn open(&self, url: &str) -> io::Result<Box<dyn Read + Send>> {
        self.open_sized(url).map(|(r, _)| r)
    }
    fn open_sized(&self, url: &str) -> io::Result<(Box<dyn Read + Send>, u64)> {
        match url.strip_prefix(PC_SCHEME) {
            Some(rest) => self.get(rest),
            None => self.inner.open_sized(url),
        }
    }
    /// SOURCES-LIVE-1: a paired PC is always read whole (its server keeps no validators); every other url keeps its own.
    fn open_if(&self, url: &str, known: &super::Validator) -> io::Result<super::Conditional> {
        if url.starts_with(PC_SCHEME) {
            return Ok(super::Conditional::Fresh(self.open(url)?, super::Validator::default()));
        }
        self.inner.open_if(url, known)
    }
}

impl PcRouter {
    fn get(&self, rest: &str) -> io::Result<(Box<dyn Read + Send>, u64)> {
        let refused = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
        let (id, path) = rest.split_once('/').ok_or_else(|| refused(format!("pc://{rest} names no file")))?;
        if !path.starts_with("v1/") || path.split('/').any(|s| s.is_empty() || s == "." || s == "..") || path.contains(['?', '#', '\\', '%']) {
            return Err(refused(format!("pc://{rest} is not a file of the PC's repo")));
        }
        let src = pc_sources(&self.paths).into_iter().find(|s| s.id == id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no paired PC '{id}' (it was unpaired)")))?;
        let secret = read_secret(&self.paths, id).ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, unpaired_text(&src.name)))?;
        let settings = PcRepoSettings::load(&self.paths);
        let agent = pinned_agent(&src.cert, settings.connect_timeout_ms, self.read_ms)?;
        let mut pin_refused = false;
        let mut last = String::new();
        for ep in &dial_order(&src.endpoints, src.last_ok.as_deref()) {
            match agent.get(&format!("{ep}/{path}")).set("Authorization", &format!("Bearer {id}.{secret}")).call() {
                Ok(resp) => {
                    remember(&self.paths, id, ep, None);
                    self.state.set(id, |s| *s = PcStatus { online: true, unpaired: false, last_seen_ms: Some(now_ms()), error: None });
                    let len = resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0);
                    return Ok((Box::new(resp.into_reader()), len));
                }
                Err(ureq::Error::Status(401, _)) => {
                    let m = unpaired_text(&src.name);
                    self.state.set(id, |s| {
                        s.online = true;
                        s.unpaired = true;
                        s.last_seen_ms = Some(now_ms());
                        s.error = Some(m.clone());
                    });
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, m));
                }
                Err(ureq::Error::Status(code, _)) => {
                    self.state.set(id, |s| {
                        s.online = true;
                        s.last_seen_ms = Some(now_ms());
                    });
                    return Err(io::Error::other(format!("{} answered {code} for {path}", src.name)));
                }
                Err(e) if is_pin_refusal(&e) => {
                    pin_refused = true;
                    last = format!("{ep}: {PIN_REFUSED} from pairing; refused");
                }
                Err(e) => last = format!("{ep}: {e}"),
            }
        }
        if pin_refused {
            let m = format!("the computer answering as {} has another certificate than the one paired ({last}); nothing was sent", src.name);
            self.state.set(id, |s| {
                s.online = false;
                s.error = Some(m.clone());
            });
            return Err(io::Error::new(io::ErrorKind::InvalidData, m));
        }
        let m = offline_text(&src.name);
        self.state.set(id, |s| {
            s.online = false;
            s.error = Some(m.clone());
        });
        Err(io::Error::new(io::ErrorKind::NotConnected, format!("{m} ({last})")))
    }
}

// ---- PUSH-1: the PC's notices, fetched in the background -------------------------------------------------------------------

/// One notice from a paired PC, as the phone shows it: the PC's notice plus which PC sent it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PcNotice {
    /// The paired PC (`pc:<id>` source id, without the prefix).
    pub pc: String,
    pub pc_name: String,
    #[serde(flatten)]
    pub notice: pcrepo::notices::Notice,
}

/// Runs `call` against each endpoint of `src` in turn (pinned TLS, the device bearer) until one answers; `None` when
/// none did, or when the PC refused the device (401: no longer paired) or answered with another certificate.
fn each_endpoint<T>(paths: &Paths, src: &PcSource, call: impl Fn(&ureq::Agent, &str, &str) -> std::result::Result<T, ureq::Error>) -> Option<T> {
    let secret = read_secret(paths, &src.id)?;
    let settings = PcRepoSettings::load(paths);
    let agent = pinned_agent(&src.cert, settings.connect_timeout_ms, settings.connect_timeout_ms.max(5_000)).ok()?;
    let bearer = format!("Bearer {}.{secret}", src.id);
    for ep in &dial_order(&src.endpoints, src.last_ok.as_deref()) {
        match call(&agent, ep, &bearer) {
            Ok(v) => {
                remember(paths, &src.id, ep, None);
                return Some(v);
            }
            Err(ureq::Error::Status(_, _)) => return None,
            Err(e) if is_pin_refusal(&e) => return None,
            Err(_) => continue,
        }
    }
    None
}

/// PC-TAILNET-1: asks the PC where it is reachable now (`/v1/hello` `endpoints`, over the pinned TLS and the device bearer)
/// and keeps that list, so an address the PC gained after pairing (an overlay such as Tailscale, a new LAN address) is
/// known before the phone leaves the network it reached the PC on. An older PC that names none leaves the list as it is.
pub(crate) fn refresh_endpoints(paths: &Paths, src: &PcSource) {
    let max = PcRepoSettings::load(paths).max_endpoints;
    let got = each_endpoint(paths, src, |a, ep, bearer| {
        let r = a.get(&format!("{ep}/v1/hello")).set("Authorization", bearer).call()?;
        let v: serde_json::Value = r.into_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let named: Vec<String> = v.get("endpoints").and_then(|e| e.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        Ok((ep.to_string(), named))
    });
    if let Some((answered, named)) = got {
        if let Some(list) = merge_endpoints(&named, &answered, max) {
            remember(paths, &src.id, &answered, Some(list));
        }
    }
}

/// PUSH-1: the notices every paired PC holds for this phone (a PC that is offline or refuses is skipped). Not acked: the
/// caller shows them, then calls [`ack_pc_notices`], so a notice is never lost between the fetch and the screen.
pub fn fetch_pc_notices(paths: &Paths) -> Vec<PcNotice> {
    let mut out = Vec::new();
    for src in pc_sources(paths) {
        let got = each_endpoint(paths, &src, |a, ep, bearer| {
            let v: serde_json::Value = a.get(&format!("{ep}/v1/notices")).set("Authorization", bearer).call()?.into_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            Ok(v)
        });
        let list: Vec<pcrepo::notices::Notice> = got.and_then(|v| serde_json::from_value(v.get("notices")?.clone()).ok()).unwrap_or_default();
        out.extend(list.into_iter().map(|notice| PcNotice { pc: src.id.clone(), pc_name: src.name.clone(), notice }));
    }
    out
}

/// PUSH-1: tells PC `pc` that these notices were shown; returns how many it removed (0 when it could not be reached: they
/// come again on the next fetch).
pub fn ack_pc_notices(paths: &Paths, pc: &str, ids: &[String]) -> usize {
    let Some(src) = pc_sources(paths).into_iter().find(|s| s.id == pc) else { return 0 };
    if ids.is_empty() {
        return 0;
    }
    let body = serde_json::json!({ "ids": ids });
    each_endpoint(paths, &src, |a, ep, bearer| {
        let v: serde_json::Value = a.post(&format!("{ep}/v1/notices/ack")).set("Authorization", bearer).set("Content-Type", "application/json").send_string(&body.to_string())?.into_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Ok(v.get("acked").and_then(|n| n.as_u64()).unwrap_or(0) as usize)
    })
    .unwrap_or(0)
}

// ---- REMOTE-APPROVE-1: approve or decline the PC's install requests from this phone -----------------------------------------

/// One install request of a paired PC, as the phone's approval sheet shows it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PcApproval {
    pub pc: String,
    pub pc_name: String,
    #[serde(flatten)]
    pub request: pcrepo::approvals::ApprovalRequest,
}

/// What a paired PC says about this phone's approvals.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PcApprovals {
    /// PCs where one of this phone's approval switches is on.
    pub enabled: Vec<String>,
    pub requests: Vec<PcApproval>,
}

/// Registers this phone's OS device key with PC `src` (set once per pairing; the same key again is fine). The key is made
/// on first use and never leaves the phone: only its public line is sent.
fn register_key(paths: &Paths, src: &PcSource) -> Result<()> {
    let key = devicekey::DeviceKey::load_or_create(paths)?.public_line();
    let body = serde_json::json!({ "key": key }).to_string();
    let r = each_endpoint(paths, src, |a, ep, bearer| a.post(&format!("{ep}/v1/approvals/key")).set("Authorization", bearer).set("Content-Type", "application/json").send_string(&body).map(|_| ()));
    r.ok_or_else(|| bad(format!("{} did not take this phone's key (offline, or another key is registered: pair again)", src.name)))
}

/// The install requests every paired PC holds for this phone (a PC that is offline, or where the switch is off, gives none).
/// Registers the phone's key with each PC that has the switch on and has no key yet.
pub fn fetch_pc_approvals(paths: &Paths) -> PcApprovals {
    let mut out = PcApprovals::default();
    for src in pc_sources(paths) {
        let got = each_endpoint(paths, &src, |a, ep, bearer| {
            let v: serde_json::Value = a.get(&format!("{ep}/v1/approvals")).set("Authorization", bearer).call()?.into_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            Ok(v)
        });
        let Some(v) = got else { continue };
        if v.get("enabled").and_then(|e| e.as_bool()) != Some(true) {
            continue;
        }
        if v.get("hasKey").and_then(|k| k.as_bool()) != Some(true) {
            let _ = register_key(paths, &src);
        }
        out.enabled.push(src.id.clone());
        let list: Vec<pcrepo::approvals::ApprovalRequest> = v.get("approvals").and_then(|l| serde_json::from_value(l.clone()).ok()).unwrap_or_default();
        out.requests.extend(list.into_iter().map(|request| PcApproval { pc: src.id.clone(), pc_name: src.name.clone(), request }));
    }
    out
}

/// The person's tap on the approval sheet: the decision on `request`, signed with this phone's OS device key (it covers the
/// request id, app id, version, package hash, decision, time and a fresh nonce), sent over the pinned TLS. The PC checks it
/// and installs exactly as its own Install would. Answers the PC's words when it refused.
pub fn answer_pc_approval(paths: &Paths, pc: &str, request: &pcrepo::approvals::ApprovalRequest, approve: bool) -> Result<bool> {
    // OS-APPROVE-REMOTE-1: what the sheet shows (arguments, plan) is what the signed hash covers, or nothing is signed.
    if !request.shows_what_it_hashes() {
        return Err(bad("this request's arguments do not match its hash; nothing was signed"));
    }
    let src = pc_sources(paths).into_iter().find(|s| s.id == pc).ok_or_else(|| bad(format!("no paired PC '{pc}' (it was unpaired)")))?;
    register_key(paths, &src)?;
    let key = devicekey::DeviceKey::load_or_create(paths)?;
    use pcrepo::approvals as ap;
    let mut a = ap::SignedAnswer { v: Some(ap::ANSWER_V1), rid: request.rid.clone(), app_id: request.app_id.clone(), version: request.version.clone(), sha256: request.sha256.clone(), decision: if approve { ap::APPROVE } else { ap::DECLINE }.into(), at: now_ms(), nonce: ap::new_nonce(), signature: String::new() };
    a.signature = key.sign(ap::message(pc, &a).as_bytes(), ap::DOMAIN);
    let body = serde_json::to_string(&a).map_err(|e| bad(e.to_string()))?;
    let secret = read_secret(paths, &src.id).ok_or_else(|| bad(unpaired_text(&src.name)))?;
    let settings = PcRepoSettings::load(paths);
    let agent = pinned_agent(&src.cert, settings.connect_timeout_ms, settings.connect_timeout_ms.max(5_000))?;
    for ep in &dial_order(&src.endpoints, src.last_ok.as_deref()) {
        match agent.post(&format!("{ep}/v1/approvals/answer")).set("Authorization", &format!("Bearer {}.{secret}", src.id)).set("Content-Type", "application/json").send_string(&body) {
            Ok(_) => {
                remember(paths, &src.id, ep, None);
                return Ok(approve);
            }
            Err(ureq::Error::Status(_, resp)) => {
                let why = resp.into_string().ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string));
                return Err(bad(why.unwrap_or_else(|| format!("{} refused the answer", src.name))));
            }
            Err(e) if is_pin_refusal(&e) => return Err(bad(PAIR_WRONG_PC)),
            Err(_) => continue,
        }
    }
    Err(bad(offline_text(&src.name)))
}

// ---- COLL-SYNC-5: a JSON call on a paired PC (the collection sync client's transport) ---------------------------------------

/// Why a call on a paired PC got no answer the caller can use. Each case has its own handling in the sync client: offline is
/// normal (the phone works on its replica and catches up), the others need the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PcCallError {
    /// No endpoint answered (home network, overlay, IPv6 unique-local): the PC is closed or out of reach.
    Offline(String),
    /// The PC refused this phone's bearer (401): it is no longer paired.
    Unpaired(String),
    /// An endpoint answered with another certificate than the paired one; nothing was sent to it.
    WrongPc(String),
    /// The PC answered with this HTTP status, and its `error` sentence when it gave one.
    Status(u16, String),
    /// Not a call this transport makes (a bad path), or no such paired PC here.
    Refused(String),
}

impl std::fmt::Display for PcCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PcCallError::Offline(m) | PcCallError::Unpaired(m) | PcCallError::WrongPc(m) | PcCallError::Refused(m) => write!(f, "{m}"),
            PcCallError::Status(code, m) if m.is_empty() => write!(f, "your PC answered {code}"),
            PcCallError::Status(code, m) => write!(f, "your PC answered {code}: {m}"),
        }
    }
}

/// A `v1/` path with an optional query: plain segments (no empty, `.` or `..`), the query only url-safe symbols.
fn call_path_ok(path: &str) -> bool {
    let (p, q) = path.split_once('?').unwrap_or((path, ""));
    p.starts_with("v1/")
        && !p.split('/').any(|s| s.is_empty() || s == "." || s == "..")
        && !p.contains(['#', '\\', '%'])
        && q.bytes().all(|b| b.is_ascii_alphanumeric() || b"%=&-_.~".contains(&b))
}

/// One JSON call on paired PC `pc` over the same transport as every `pc://` fetch: pinned TLS 1.3, the device bearer, each
/// endpoint in [`dial_order`] (the one that answered last first, so the home network and the PC-TAILNET overlay endpoints
/// both work with nothing else to set), the endpoint that answered remembered in `lastOk`. `path` is `v1/...` with an
/// optional query; `body` makes it a POST of JSON. A 2xx answers its JSON body (`null` when empty).
pub fn pc_call(paths: &Paths, pc: &str, method: &str, path: &str, body: Option<&serde_json::Value>) -> std::result::Result<serde_json::Value, PcCallError> {
    if !call_path_ok(path) || !(method == "GET" || method == "POST") {
        return Err(PcCallError::Refused(format!("{method} {path} is not a call on the PC's v1 routes")));
    }
    let src = pc_sources(paths).into_iter().find(|s| s.id == pc).ok_or_else(|| PcCallError::Refused(format!("no paired PC '{pc}' (it was unpaired)")))?;
    let secret = read_secret(paths, &src.id).ok_or_else(|| PcCallError::Unpaired(unpaired_text(&src.name)))?;
    let settings = PcRepoSettings::load(paths);
    let agent = pinned_agent(&src.cert, settings.connect_timeout_ms, settings.connect_timeout_ms.max(5_000)).map_err(|e| PcCallError::Refused(e.to_string()))?;
    let bearer = format!("Bearer {}.{secret}", src.id);
    let payload = body.map(|b| b.to_string());
    let mut last = String::new();
    let mut pin_refused = false;
    for ep in &dial_order(&src.endpoints, src.last_ok.as_deref()) {
        let req = agent.request(method, &format!("{ep}/{path}")).set("Authorization", &bearer);
        let r = match &payload {
            Some(p) => req.set("Content-Type", "application/json").send_string(p),
            None => req.call(),
        };
        match r {
            Ok(resp) => {
                remember(paths, &src.id, ep, None);
                let text = resp.into_string().map_err(|e| PcCallError::Status(200, format!("the answer could not be read ({e})")))?;
                if text.trim().is_empty() {
                    return Ok(serde_json::Value::Null);
                }
                return serde_json::from_str(&text).map_err(|_| PcCallError::Status(200, "the answer is not JSON".into()));
            }
            Err(ureq::Error::Status(401, _)) => return Err(PcCallError::Unpaired(unpaired_text(&src.name))),
            Err(ureq::Error::Status(code, resp)) => {
                remember(paths, &src.id, ep, None);
                let why = resp.into_string().ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string));
                return Err(PcCallError::Status(code, why.unwrap_or_default()));
            }
            // Another computer at that address (a LAN address handed on): nothing was sent; the next endpoint may be the PC.
            Err(e) if is_pin_refusal(&e) => pin_refused = true,
            Err(e) => last = format!("{ep}: {e}"),
        }
    }
    if pin_refused {
        return Err(PcCallError::WrongPc(format!("the computer answering as {} has another certificate than the one paired; nothing was sent", src.name)));
    }
    Err(PcCallError::Offline(format!("{} ({last})", offline_text(&src.name))))
}

// ---- relative urls -----------------------------------------------------------------------------------------------------------

/// A relative url the PC may serve: no scheme, not rooted, no `.`/`..` segment.
pub(crate) fn plain_relative(s: &str) -> bool {
    !s.is_empty() && !s.contains([':', '\\', '?', '#', '%']) && !s.starts_with('/') && !s.split('/').any(|p| p.is_empty() || p == "." || p == "..")
}

/// Every string at `at` (a json path; `*` = every element or value) that is a plain relative url becomes `base` + it.
pub(crate) fn resolve_at(v: &mut serde_json::Value, at: &[&str], base: &str) {
    let Some((first, rest)) = at.split_first() else {
        if let Some(s) = v.as_str().filter(|s| plain_relative(s)) {
            *v = format!("{base}{s}").into();
        }
        return;
    };
    match (*first, v) {
        ("*", serde_json::Value::Array(a)) => a.iter_mut().for_each(|x| resolve_at(x, rest, base)),
        ("*", serde_json::Value::Object(o)) => o.values_mut().for_each(|x| resolve_at(x, rest, base)),
        (k, serde_json::Value::Object(o)) => {
            if let Some(x) = o.get_mut(k) {
                resolve_at(x, rest, base)
            }
        }
        _ => {}
    }
}

/// A feed read from `url` (a `pc://` url): its package urls resolved against the feed's own folder, and every one must
/// then be a file of the same PC (an absolute url, or one pointing to another host, is refused).
pub(crate) fn resolve_feed(text: &str, url: &str) -> Result<String> {
    let Some(cut) = url.rfind('/') else { return Err(ArmoryError::Feed(format!("{url} is not a feed url"))) };
    let base = &url[..=cut];
    let host = url.strip_prefix(PC_SCHEME).and_then(|r| r.split('/').next()).unwrap_or_default();
    let mut v: serde_json::Value = serde_json::from_str(text).map_err(|e| ArmoryError::Feed(e.to_string()))?;
    resolve_at(&mut v, &["platforms", "*", "url"], base);
    let own = format!("{PC_SCHEME}{host}/v1/");
    if let Some(p) = v.get("platforms").and_then(|p| p.as_object()) {
        for (plat, x) in p {
            let u = x.get("url").and_then(|u| u.as_str()).unwrap_or_default();
            if !u.starts_with(&own) || u[own.len()..].split('/').any(|s| s.is_empty() || s == "..") {
                return Err(ArmoryError::Feed(format!("the {plat} package url {u} is not a file on your PC; refused")));
            }
        }
    }
    Ok(v.to_string())
}

/// A feed that is not a paired PC's: it may not name a `pc://` package (only the PC's own feed may).
pub(crate) fn no_pc_urls(text: String) -> Result<String> {
    let v: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Ok(text), // the feed parser says what is wrong
    };
    if let Some(p) = v.get("platforms").and_then(|p| p.as_object()) {
        if let Some((plat, _)) = p.iter().find(|(_, x)| x.get("url").and_then(|u| u.as_str()).is_some_and(|u| u.starts_with(PC_SCHEME))) {
            return Err(ArmoryError::Feed(format!("the {plat} package url names a paired PC; only that PC's own feed may")));
        }
    }
    Ok(text)
}

// ---- the Armory side ---------------------------------------------------------------------------------------------------------

impl Armory {
    /// Every paired PC.
    pub fn pc_sources(&self) -> Vec<PcSource> {
        pc_sources(&self.paths)
    }

    /// PHONE-LOCAL-UPD-2: the OS feed `<name>` (e.g. `android.json`) of every paired PC, `pc://<id>/v1/os/<name>`: read through
    /// this Armory's fetcher, so with the pairing's pinned TLS and bearer. What the PC serves there is its local repos'
    /// `os/<name>` (pcrepo `os_feed`).
    pub fn pc_os_feeds(&self, name: &str) -> Vec<super::osupdate::ApkFeed> {
        if !super::pcrepo::repo::safe_name(name) {
            return Vec::new();
        }
        self.pc_sources().into_iter().map(|s| super::osupdate::ApkFeed { url: format!("{PC_SCHEME}{}/v1/{}/{name}", s.id, super::pcrepo::repo::OS_DIR), allow_loopback_http: false }).collect()
    }

    /// What the phone last saw of each paired PC (no network).
    pub fn pc_status(&self) -> Vec<PcListing> {
        self.pc_sources()
            .into_iter()
            .map(|s| {
                let mut status = self.pc_state.get(&s.id).unwrap_or_default();
                if status.last_seen_ms.is_none() {
                    status.last_seen_ms = std::fs::metadata(self.catalog_cache_path(&s.source())).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64);
                }
                PcListing { source: s.source(), id: s.id, name: s.name, status, stale: false }
            })
            .collect()
    }

    /// Pair with the PC of a `battalion://pair` payload: pinned TLS to the first endpoint that answers, then the one-time code;
    /// for the short form, then `/v1/hello` over the same pinned TLS for the PC's name and publisher key. The code is spent by
    /// the first PC that answers, so a refusal stops here. A PC paired before with the same publisher key is replaced.
    pub fn pc_pair(&self, payload: &str, device_name: &str) -> Result<PcSource> {
        let p = parse_pair(payload)?;
        let settings = PcRepoSettings::load(&self.paths);
        let agent = pinned_agent(&p.cert, settings.connect_timeout_ms, self.settings.http_timeout_ms)?;
        let device = device_name.trim();
        let device = if device.is_empty() { "Phone" } else { device };
        // REMOTE-APPROVE-1: the phone's own OS device key goes with the pairing (its public line only), so its approvals can be
        // checked from the start.
        let phone_key = devicekey::DeviceKey::load_or_create(&self.paths).ok().map(|k| k.public_line());
        let body = serde_json::json!({"code": p.code, "deviceName": device, "key": phone_key}).to_string();
        let mut pin_refused = false;
        for ep in &p.endpoints {
            match agent.post(&format!("{ep}/v1/pair")).set("Content-Type", "application/json").send_string(&body) {
                Ok(resp) => {
                    let v: serde_json::Value = resp.into_string().map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())).map_err(|e| bad(format!("{} answered the pairing with something unreadable: {e}", p.name)))?;
                    let id = v.get("deviceId").and_then(|x| x.as_str()).unwrap_or_default().to_string();
                    let secret = v.get("secret").and_then(|x| x.as_str()).unwrap_or_default().trim().to_string();
                    if !safe_id(&id) || secret.is_empty() || secret.contains(char::is_whitespace) {
                        return Err(bad(format!("{} answered the pairing without a usable device id and secret", p.name)));
                    }
                    let (name, key) = match &p.key {
                        Some(k) => (p.name.clone(), k.clone()),
                        None => pair_hello(&agent, ep, &id, &secret)?,
                    };
                    let src = PcSource { id: id.clone(), name, endpoints: p.endpoints.clone(), cert: p.cert.clone(), key: key.clone(), paired_at: now_ms(), last_ok: Some(ep.clone()) };
                    write_secret(&self.paths, &id, &secret)?;
                    let old: Vec<String> = self.pc_sources().into_iter().filter(|s| s.key.trim() == key.trim() && s.id != id).map(|s| s.id).collect();
                    let entry = serde_json::to_value(&src).map_err(|e| bad(e.to_string()))?;
                    edit_sources(&self.paths, |list| {
                        list.retain(|x| x.get("id").and_then(|i| i.as_str()).map_or(true, |i| i != id && !old.iter().any(|o| o == i)));
                        list.push(entry);
                    })?;
                    for o in old {
                        self.forget_pc(&o);
                    }
                    self.pc_state.set(&id, |s| *s = PcStatus { online: true, unpaired: false, last_seen_ms: Some(now_ms()), error: None });
                    return Ok(src);
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let why = resp.into_string().ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string));
                    return Err(bad(refused_text(code, &p.name, why.as_deref())));
                }
                Err(e) if is_pin_refusal(&e) => pin_refused = true,
                Err(_) => {}
            }
        }
        Err(bad(if pin_refused { PAIR_WRONG_PC } else { PAIR_UNREACHABLE }))
    }

    /// Unpair: the source and its secret go; apps installed from it stay (pinned to the PC key) and get no more updates.
    pub fn pc_unpair(&self, id: &str) -> Result<()> {
        if !self.pc_sources().iter().any(|s| s.id == id) {
            return Err(bad(format!("no paired PC '{id}'")));
        }
        edit_sources(&self.paths, |list| list.retain(|x| x.get("id").and_then(|i| i.as_str()) != Some(id)))?;
        self.forget_pc(id);
        Ok(())
    }

    fn forget_pc(&self, id: &str) {
        if safe_id(id) {
            let _ = std::fs::remove_file(secret_path(&self.paths, id));
            let _ = std::fs::remove_file(self.catalog_cache_path(&format!("{PC_SOURCE_PREFIX}{id}")));
        }
        self.pc_state.status.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    }

    /// The entries of every paired PC, checked (module doc). Offline: the last good list, the PC marked offline and stale.
    /// No longer paired, or a wrong certificate: nothing listed, the reason in `source_errors`.
    pub(crate) fn pc_catalog(&self, out: &mut Listing, seen: &mut std::collections::BTreeSet<String>) {
        // COLL-SYNC-12: the entries of each PC, listed after the loop: a PC that answered now before one shown from its last
        // list (offline), so an id an old, offline PC still lists never hides the live PC's entry (pairing order otherwise).
        let mut found: Vec<(bool, CatalogEntry)> = Vec::new();
        for src in self.pc_sources() {
            let source = src.source();
            let cache = self.catalog_cache_path(&source);
            let url = format!("{}catalog.json", src.base());
            let fresh = self
                .fetch_small(&url, self.settings.max_catalog_bytes, "catalog")
                .and_then(|b| String::from_utf8(b).map_err(|e| ArmoryError::Catalog(e.to_string())))
                .and_then(|t| Catalog::parse_lenient(&t).map(|_| t).map_err(|e| ArmoryError::Catalog(e.to_string())));
            let offline = |e: &ArmoryError| matches!(e, ArmoryError::Fetch { reason, .. } if reason.starts_with(&offline_text(&src.name)));
            let (text, stale) = match fresh {
                Ok(t) => {
                    let _ = store::write_atomic(&cache, t.as_bytes());
                    refresh_endpoints(&self.paths, &src);
                    (t, false)
                }
                Err(e) if offline(&e) => match std::fs::read_to_string(&cache) {
                    Ok(t) => (t, true),
                    Err(_) => {
                        out.source_errors.push((source.clone(), offline_text(&src.name)));
                        out.pc.push(self.pc_listing(&src, true));
                        continue;
                    }
                },
                Err(e) => {
                    let why = match &e {
                        ArmoryError::Fetch { reason, .. } => reason.clone(),
                        other => other.to_string(),
                    };
                    out.source_errors.push((source.clone(), why));
                    out.pc.push(self.pc_listing(&src, false));
                    continue;
                }
            };
            out.pc.push(self.pc_listing(&src, stale));
            let mut v: serde_json::Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => {
                    out.source_errors.push((source.clone(), e.to_string()));
                    continue;
                }
            };
            resolve_at(&mut v, &["apps", "*", "channels", "*"], &src.base());
            let (apps, bad_entries) = match Catalog::parse_lenient(&v.to_string()) {
                Ok(p) => p,
                Err(e) => {
                    out.source_errors.push((source.clone(), e.to_string()));
                    continue;
                }
            };
            out.rejected.extend(bad_entries.into_iter().map(|(id, e)| (id, e.to_string())));
            let own = src.base();
            // DEV-INSTALL-1: read now, so the switch takes effect on the next list without a restart.
            let developer = Settings::load(&self.paths).developer_installs;
            for app in apps {
                // DEV-INSTALL-1: a test app from one of the PC's other local repos carries its own publisher key. Listed only with
                // Developer installs on (and only under the PC's own repos folder); the install pins that key like any other.
                if app.public_key.trim() != src.key.trim() {
                    let test_app = !app.channels.is_empty() && app.channels.values().all(|u| u.starts_with(&format!("{own}{}", pcrepo::repo::REPOS_PREFIX)));
                    if !developer || !test_app {
                        let why = if test_app { format!("{source}: a test app signed by another key than {}; turn on Developer installs to list it", src.name) } else { format!("{source}: not signed by {}", src.name) };
                        out.rejected.push((app.id.clone(), why));
                        continue;
                    }
                }
                if let Some(u) = app.channels.values().find(|u| !u.starts_with(&own)) {
                    out.rejected.push((app.id.clone(), format!("{source}: channel {u} is not a file on {}", src.name)));
                    continue;
                }
                let compatible = app.contract.min <= CONTRACT && CONTRACT <= app.contract.max;
                found.push((stale, CatalogEntry { app, source: source.clone(), compatible, from_local_repo: false }));
            }
        }
        found.sort_by_key(|(stale, _)| *stale);
        for (_, e) in found {
            if !seen.insert(e.app.id.clone()) {
                out.rejected.push((e.app.id.clone(), format!("already listed by an earlier source (not {})", e.source)));
                out.others.push(e);
                continue;
            }
            out.apps.push(e);
        }
    }

    /// DEV-INSTALL-1: for an entry a paired PC lists from one of its other local repos (a test app, signed by its own key), the
    /// fingerprint of that key, which the person confirms before the first install. `None` for anything else (an app signed by
    /// the PC itself, or from another source).
    pub fn pc_test_key(&self, e: &CatalogEntry) -> Option<String> {
        let id = e.source.strip_prefix(PC_SOURCE_PREFIX)?;
        let src = self.pc_sources().into_iter().find(|s| s.id == id)?;
        (e.app.public_key.trim() != src.key.trim()).then(|| key_fingerprint(&e.app.public_key)).flatten()
    }

    /// DEV-INSTALL-1: "Developer installs" on this device (os.json `armory.developerInstalls`, off by default).
    pub fn developer_installs(&self) -> bool {
        Settings::load(&self.paths).developer_installs
    }

    /// DEV-INSTALL-1: turns "Developer installs" on or off (os.json `armory.developerInstalls`). Off: the test apps of a paired
    /// PC are no longer listed and get no updates; apps installed from it stay installed. A corrupt os.json is refused.
    pub fn set_developer_installs(&self, on: bool) -> Result<bool> {
        edit_os_json(&self.paths, |armory| {
            armory.insert("developerInstalls".into(), on.into());
        })?;
        Ok(on)
    }

    fn pc_listing(&self, src: &PcSource, stale: bool) -> PcListing {
        let mut status = self.pc_state.get(&src.id).unwrap_or_default();
        if stale && status.last_seen_ms.is_none() {
            status.last_seen_ms = std::fs::metadata(self.catalog_cache_path(&src.source())).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64);
        }
        PcListing { id: src.id.clone(), name: src.name.clone(), source: src.source(), status, stale }
    }

    /// `pcRepo.autoUpdate` on: the installed apps that came from a paired PC and have a newer version there. Off: none (the
    /// phone asks, through the usual Update button).
    pub fn pc_auto_updates(&self) -> Vec<String> {
        if !PcRepoSettings::load(&self.paths).auto_update {
            return Vec::new();
        }
        let Ok(listing) = self.catalog() else { return Vec::new() };
        let Ok(installed) = self.installed() else { return Vec::new() };
        listing
            .apps
            .iter()
            .filter(|e| e.source.starts_with(PC_SOURCE_PREFIX))
            .filter(|e| installed.iter().any(|i| i.id == e.app.id))
            .filter(|e| self.check_update(&e.app.id, None).is_ok_and(|a| a.newer))
            .map(|e| e.app.id.clone())
            .collect()
    }
}

use battalion_app_api::{Catalog, CONTRACT};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_minutes_defaults_to_15_and_is_a_setting() {
        assert_eq!(PcRepoSettings::default().poll_minutes, 15);
        let s: PcRepoSettings = serde_json::from_value(serde_json::json!({"pollMinutes": 5})).unwrap();
        assert_eq!((s.poll_minutes, s.auto_update), (5, false));
    }

    const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const PIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn payload() -> String {
        format!("battalion://pair?v=1&name=Office%20PC&ep=https://pc-a.example.com:18994&ep=https%3A%2F%2Fpc-b.example.com%3A18994%2F&cert={}&pub={}&code=abcd-efgh-jkmn-pqrs", PIN.to_uppercase(), KEY)
    }

    #[test]
    fn a_pair_payload_is_read_and_checked() {
        let p = parse_pair(&format!("  {}\n", payload())).unwrap();
        assert_eq!(p.name, "Office PC");
        assert_eq!(p.endpoints, vec!["https://pc-a.example.com:18994", "https://pc-b.example.com:18994"]);
        assert_eq!(p.cert, PIN);
        assert_eq!(p.key.as_deref(), Some(KEY));
        assert_eq!(p.code, "ABCD-EFGH-JKMN-PQRS");
    }

    #[test]
    fn a_bad_pair_payload_says_why() {
        let cases = [
            ("infantry://connect?url=ws://x", "battalion://pair"),
            (&payload().replace("v=1", "v=3"), "newer"),
            (&payload().replace("ep=https://pc-a", "ep=http://pc-a"), "not https"),
            (&payload().replace(&PIN.to_uppercase(), "abc"), "64 hex"),
            (&payload().replace(KEY, "nope"), "minisign"),
            (&payload().replace("abcd-efgh-jkmn-pqrs", "abcd"), "16 symbols"),
            (&payload().replace("abcd-efgh-jkmn-pqrs", "abcd-efgh-jkmn-pqru"), "16 symbols"),
        ];
        for (text, want) in cases {
            let e = parse_pair(text).unwrap_err().to_string();
            assert!(e.contains(want), "{text}: {e}");
        }
        let no_ep: String = payload().split('&').filter(|p| !p.starts_with("ep=")).collect::<Vec<_>>().join("&");
        assert!(parse_pair(&no_ep).unwrap_err().to_string().contains("no address"));
    }

    /// PCREPO-8: the short form the PC now makes (`pcrepo::payload`).
    fn short() -> String {
        crate::armory::pcrepo::payload(&["https://pc-a.example.com:18994".into(), "https://pc-b.example.com:18995".into()], PIN, "ABCD-EFGH-JKMN-PQRS")
    }

    #[test]
    fn the_short_pair_payload_is_read_with_no_key_until_hello() {
        let t = short();
        assert!(t.len() <= 150, "{} chars: {t}", t.len());
        let p = parse_pair(&t).unwrap();
        assert_eq!(p.endpoints, vec!["https://pc-a.example.com:18994", "https://pc-b.example.com:18995"]);
        assert_eq!((p.cert.as_str(), p.key.as_deref(), p.code.as_str(), p.name.as_str()), (PIN, None, "ABCD-EFGH-JKMN-PQRS", "Your PC"));
        // The long v=1 form still reads, key and name included.
        let old = parse_pair(&payload()).unwrap();
        assert_eq!((old.key.as_deref(), old.name.as_str()), (Some(KEY), "Office PC"));
    }

    /// CRYPTO-TAG-1 / CRYPTO-HASH-1: a tagged pin reads in both forms; a bare pin stays SHA-256 and is kept bare.
    #[test]
    fn a_tagged_or_sha384_pin_is_read_in_both_forms() {
        use crate::armory::pcrepo::tls::{CertPin, PinAlg};
        let p384 = CertPin::of(PinAlg::Sha384, b"the PC certificate");
        let long = payload().replace(&PIN.to_uppercase(), &p384.tagged());
        assert_eq!(parse_pair(&long).unwrap().cert, p384.text());
        let long256 = payload().replace(&PIN.to_uppercase(), &format!("sha256:{PIN}"));
        assert_eq!(parse_pair(&long256).unwrap().cert, PIN, "a sha256 tag reads as the bare pin");
        // The short form: 64 base64url characters (48 bytes) is a SHA-384 pin.
        let t = crate::armory::pcrepo::payload(&["https://pc-a.example.com:18994".into()], &p384.text(), "ABCD-EFGH-JKMN-PQRS");
        assert!(t.len() <= 150, "{} chars: {t}", t.len());
        assert_eq!(parse_pair(&t).unwrap().cert, p384.text());
        // An unknown tag is refused, never guessed.
        let md5 = payload().replace(&PIN.to_uppercase(), &format!("md5:{PIN}"));
        assert!(parse_pair(&md5).unwrap_err().to_string().contains("64 hex"));
    }

    #[test]
    fn a_bad_short_pair_payload_says_why() {
        let t = short();
        let c = t.split("&c=").nth(1).unwrap().split('&').next().unwrap().to_string();
        let cases = [
            (t.replace(&c, &c[..20]), "43 base64url"),
            (t.replace(&c, &"!".repeat(43)), "43 base64url"),
            (t.replace("&k=ABCDEFGHJKMNPQRS", "&k=ABCD"), "16 symbols"),
            (t.replace("e=pc-a.example.com,pc-b.example.com:18995", "e="), "no address of the PC (e)"),
            (t.replace("e=pc-a.example.com", "e=pc-a.example.com/x"), "not https://host:port"),
        ];
        for (text, want) in cases {
            let e = parse_pair(&text).unwrap_err().to_string();
            assert!(e.contains(want), "{text}: {e}");
        }
    }

    #[test]
    fn short_endpoints_take_the_default_port_and_keep_v6() {
        assert_eq!(long_endpoint("pc-a.example.com"), "https://pc-a.example.com:18994");
        assert_eq!(long_endpoint("pc.example.com:443"), "https://pc.example.com:443");
        assert_eq!(long_endpoint("[fd00::1]:18995"), "https://[fd00::1]:18995");
        assert_eq!(long_endpoint("[fd00::1]"), "https://[fd00::1]:18994");
    }

    #[test]
    fn an_expired_or_used_code_reads_code_expired() {
        for status in [401, 403, 410] {
            assert_eq!(refused_text(status, "Office PC", Some("no pairing code is live on this PC")), PAIR_CODE_EXPIRED);
        }
        assert_eq!(PAIR_CODE_EXPIRED, "Code expired: click Pair a phone again on your PC");
        assert!(refused_text(500, "Office PC", Some("disk full")).contains("Office PC refused the pairing (500: disk full)"));
    }

    #[test]
    fn the_pc_unreachable_and_wrong_pc_words_are_plain() {
        assert_eq!(PAIR_UNREACHABLE, "Can't reach your PC. On the PC, turn on Allow on my home network; on the go, check Tailscale is on");
        assert_eq!(PAIR_WRONG_PC, "This isn't the PC that made the code");
    }

    #[test]
    fn feed_package_urls_must_stay_on_the_pc() {
        let feed = |u: &str| serde_json::json!({"version":"1.0.0","contract":1,"platforms":{"android-aarch64":{"url":u,"signature":"s","sha256":"x","size":1}}}).to_string();
        let url = "pc://dev1/v1/apps/hello/stable.json";
        let ok = resolve_feed(&feed("hello-1.0.0.bosapp"), url).unwrap();
        assert!(ok.contains("pc://dev1/v1/apps/hello/hello-1.0.0.bosapp"), "{ok}");
        for u in ["https://evil.example/x.bosapp", "pc://dev2/v1/apps/hello/x.bosapp", "../../x.bosapp", "/v1/x.bosapp", "file:///c:/x.bosapp"] {
            assert!(resolve_feed(&feed(u), url).is_err(), "{u} accepted");
        }
    }

    /// PC-TAILNET-1: the endpoint that answered last is dialled first; the rest keep the PC's order; a remembered endpoint
    /// the PC no longer names is dropped.
    #[test]
    fn dial_order_puts_the_last_good_endpoint_first() {
        let eps: Vec<String> = ["https://pc-lan.example:18994", "https://100.67.51.8:18994", "https://[fd7a:115c:a1e0::8]:18994"].map(String::from).to_vec();
        assert_eq!(dial_order(&eps, None), eps);
        assert_eq!(dial_order(&eps, Some("https://100.67.51.8:18994")), vec![eps[1].clone(), eps[0].clone(), eps[2].clone()]);
        assert_eq!(dial_order(&eps, Some("https://gone.example:18994")), eps);
        assert!(dial_order(&[], Some("https://x.example:1")).is_empty());
    }

    /// PC-TAILNET-1: the PC's current list replaces the stored one, in its order; junk is skipped; the endpoint that answered
    /// is kept; an older PC naming none leaves the list alone; the cap holds.
    #[test]
    fn named_endpoints_replace_the_stored_ones() {
        let named: Vec<String> = ["https://pc-lan.example:18994", "http://plain.example:1", "https://100.67.51.8:18994", "https://pc-lan.example:18994", "ftp://x"].map(String::from).to_vec();
        assert_eq!(merge_endpoints(&named, "https://100.67.51.8:18994", 16), Some(vec!["https://pc-lan.example:18994".to_string(), "https://100.67.51.8:18994".into()]));
        assert_eq!(merge_endpoints(&named, "https://pc.tail.ts.net:18994", 16).unwrap().last().unwrap(), "https://pc.tail.ts.net:18994");
        assert_eq!(merge_endpoints(&[], "https://a.example:1", 16), None);
        assert_eq!(merge_endpoints(&["junk".into()], "https://a.example:1", 16), None);
        let many: Vec<String> = (0..40).map(|i| format!("https://h{i}.example:18994")).collect();
        let kept = merge_endpoints(&many, "https://answered.example:18994", 4).unwrap();
        assert_eq!(kept.len(), 4);
        assert_eq!(kept.last().unwrap(), "https://answered.example:18994");
        assert_eq!(PcRepoSettings::default().max_endpoints, 16);
    }

    /// PC-TAILNET-1: what answered, and the PC's new list, are saved in os.json (and read back after a restart); the same
    /// answer again writes nothing new.
    #[test]
    fn the_last_good_endpoint_and_new_list_are_kept_in_os_json() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let src = PcSource { id: "dev1".into(), name: "PC".into(), endpoints: vec!["https://pc-lan.example:18994".into()], cert: "ab".repeat(32), key: "k".into(), paired_at: 1, last_ok: None };
        edit_sources(&paths, |l| l.push(serde_json::to_value(&src).unwrap())).unwrap();
        assert!(!std::fs::read_to_string(paths.os_json()).unwrap().contains("lastOk"), "no lastOk until something answered");
        remember(&paths, "dev1", "https://pc-lan.example:18994", Some(vec!["https://pc-lan.example:18994".into(), "https://100.67.51.8:18994".into()]));
        let got = pc_sources(&paths).pop().unwrap();
        assert_eq!(got.last_ok.as_deref(), Some("https://pc-lan.example:18994"));
        assert_eq!(got.endpoints, vec!["https://pc-lan.example:18994", "https://100.67.51.8:18994"]);
        // Away from home: the overlay answers; it is dialled first from now on.
        remember(&paths, "dev1", "https://100.67.51.8:18994", None);
        let got = pc_sources(&paths).pop().unwrap();
        assert_eq!(dial_order(&got.endpoints, got.last_ok.as_deref())[0], "https://100.67.51.8:18994");
        let before = std::fs::metadata(paths.os_json()).unwrap().modified().unwrap();
        remember(&paths, "dev1", "https://100.67.51.8:18994", None);
        assert_eq!(std::fs::metadata(paths.os_json()).unwrap().modified().unwrap(), before);
        // An unknown PC id changes nothing.
        remember(&paths, "nope", "https://x.example:1", None);
        assert_eq!(pc_sources(&paths).len(), 1);
    }
}
