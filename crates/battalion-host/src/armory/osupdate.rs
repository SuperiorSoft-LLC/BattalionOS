// SPDX-License-Identifier: MPL-2.0
//! BattalionOS updates itself (BOS-30). The OS is not an app: it has its own signed feed (`latest.json`, the format the Tauri
//! updater writes), one pinned key, and one action: check, download + verify, stop every app, hand the installer over.
//!
//! Order that keeps a bad update from touching anything running: fetch the feed -> download -> signature (pinned key) ->
//! only then stop the apps -> write the resume list -> the desktop starts the installer and exits. The resume list is read at
//! the next start (the new version, or the old one when the installer was cancelled) and the apps that ran are started again.
//!
//! SIG-ROT-OS-1: the OS key rotates like a publisher key. `latest.json` may carry `publicKeyRotations` (Ed25519 records, each
//! signed by the key it replaces and by the pinned post-quantum key when one is pinned) next to `publicKeyPqRotations`. The
//! device's OS key is the one in `<home>/os-key.json` once a rotation moved it, else the build's (`tauri.conf.json`); the
//! installer must verify under the end of the chain from it, and the pin moves only after it did. A rolled-back or older OS
//! build still carries the old key in its config: the device pin wins, so the key never moves backward.

use super::*;

/// Where the OS looks for itself. Data, read from the OS's config; the key is the one in `tauri.conf.json`
/// (`plugins.updater.pubkey`: base64 of a minisign `.pub` file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsFeed {
    pub url: String,
    pub pubkey: String,
    /// The platform entry of `latest.json`, e.g. `windows-x86_64`.
    pub platform: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OsUpdate {
    pub version: String,
    pub notes: String,
    #[serde(skip)]
    pub url: String,
    #[serde(skip)]
    pub signature: String,
    /// BOS-AND-SELFUPDATE-1: the APK's sha256 (hex) from an Android feed; empty for a signed desktop installer.
    #[serde(skip)]
    pub sha256: String,
    /// PQ-SIG-1: the platform's `sigAlg` (absent = minisign-ed25519), its `signaturePq` (base64 ML-DSA-65 signature) and
    /// the feed's `publicKeyPq` key-introduction record, checked by [`sig::verify_dual`] against the OS key.
    #[serde(skip)]
    pub sig_alg: Option<String>,
    #[serde(skip)]
    pub signature_pq: Option<String>,
    #[serde(skip)]
    pub intro: Option<battalion_app_api::KeyIntro>,
    /// PQ-SIG-1b: the feed's `publicKeyPqRotations`, the rotation chain of the OS key's post-quantum key.
    #[serde(skip)]
    pub rotations: Vec<battalion_app_api::KeyRotation>,
    /// SIG-ROT-OS-1: the feed's `publicKeyRotations`, the rotation chain of the OS's Ed25519 key.
    #[serde(skip)]
    pub ed_rotations: Vec<battalion_app_api::KeyRotation>,
    /// OS-LOCAL-CHANNEL-1: offered by the `local` channel ([`Armory::os_check_local`]): `url` is a file inside a local repo or a
    /// loopback (127.0.0.1, ::1) `http:` url, read by the local channel's own fetcher; the key fields above are empty (a local
    /// feed never brings a key), so the installer must verify under the key this device already pins.
    #[serde(skip)]
    pub from_local_repo: bool,
    /// OS-REFUSED-1: where the offer came from: the local repo's folder when [`OsUpdate::from_local_repo`], else the feed url.
    /// A stored refusal is dropped once its local repo is gone ([`Armory::os_refused`]).
    #[serde(skip)]
    pub source: String,
}

/// BOS-AND-SELFUPDATE-1: where BattalionOS on Android looks for itself: `bos-android.json` (written by
/// `.github/workflows/android-release.yml`: `{version, versionCode, url, sha256, commit}`). The APK is checked against the
/// feed's sha256 here; Android itself (and the OS's install step) checks that its signing certificate is the installed one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApkFeed {
    pub url: String,
    /// Test builds only (cargo feature `test-update` of battalion-android): read a loopback `http:` feed and APK.
    pub allow_loopback_http: bool,
}

#[derive(Deserialize)]
struct ApkLatest {
    version: String,
    #[serde(default, rename = "versionCode")]
    version_code: Option<u64>,
    url: String,
    sha256: String,
}

/// UPDATE-CHANNELS-2 (docs/versions.md): versionCode = major*1_000_000 + minor*10_000 + patch*100 + N, where N is the dev number of
/// `X.Y.Z-dev.N` (1..=98) and 99 for the release `X.Y.Z`. So each dev build is above the one before, the release is above all
/// its dev builds, and the next version's dev.1 is above the release. Minor and patch stay below 100. `scripts/version-code.sh`
/// computes the same number for the release workflow. Another pre-release form reads as N = 0 (below every dev build).
pub fn version_code(v: &str) -> Option<u64> {
    let (base, pre) = match v.trim().trim_start_matches('v').split_once('-') {
        Some((b, p)) => (b, Some(p)),
        None => (v.trim().trim_start_matches('v'), None),
    };
    let mut it = base.split('.').map(|p| p.parse::<u64>().ok());
    let (ma, mi, pa) = (it.next()??, it.next()??, it.next()??);
    if it.next().is_some() || mi >= 100 || pa >= 100 {
        return None;
    }
    let n = match pre {
        None => 99,
        Some(p) => match p.strip_prefix("dev.").and_then(|n| n.parse::<u64>().ok()) {
            Some(n) if (1..=98).contains(&n) => n,
            _ => 0,
        },
    };
    Some(ma * 1_000_000 + mi * 10_000 + pa * 100 + n)
}

/// The versionCode rule of the builds before UPDATE-CHANNELS-2 (0.1.x up to 0.1.26): major*10000 + minor*100 + patch, the
/// pre-release part dropped. A feed whose versionCode is below [`LEGACY_CODE_LIMIT`] was made under it.
pub(crate) fn legacy_version_code(v: &str) -> Option<u64> {
    let mut it = v.split('-').next()?.split('.').map(|p| p.parse::<u64>().ok());
    Some(it.next()?? * 10_000 + it.next()?? * 100 + it.next()??)
}

/// A versionCode below this was made under [`legacy_version_code`] (0.1.99 is 199 there; 0.1.0-dev.1 is 10001 now).
pub const LEGACY_CODE_LIMIT: u64 = 10_000;

/// Is a feed's versionCode `l` above the installed version `current`'s? Under the rule the feed was made with.
pub(crate) fn code_above(l: u64, current: &str) -> bool {
    let c = if l < LEGACY_CODE_LIMIT { legacy_version_code(current) } else { version_code(current) };
    c.is_none_or(|c| l > c)
}

/// An app that reports work in flight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BusyApp {
    pub id: String,
    pub name: String,
    pub busy: u32,
}

#[derive(Deserialize)]
struct LatestPlatform {
    url: String,
    signature: String,
    /// PQ-SIG-1: optional, as on an app feed (the Tauri updater of an older OS ignores both).
    #[serde(default, rename = "sigAlg")]
    sig_alg: Option<String>,
    #[serde(default, rename = "signaturePq")]
    signature_pq: Option<String>,
}
#[derive(Deserialize)]
struct Latest {
    version: String,
    #[serde(default)]
    notes: String,
    platforms: std::collections::BTreeMap<String, LatestPlatform>,
    /// PQ-SIG-1: the OS key's post-quantum key, introduced by (minisign-signed with) the OS key.
    #[serde(default, rename = "publicKeyPq")]
    public_key_pq: Option<battalion_app_api::KeyIntro>,
    /// PQ-SIG-1b: the rotation records of that post-quantum key, each signed by the old PQ key and the OS key.
    #[serde(default, rename = "publicKeyPqRotations")]
    public_key_pq_rotations: Vec<battalion_app_api::KeyRotation>,
    /// SIG-ROT-OS-1: the rotation records of the OS's Ed25519 key, each signed by the key it replaces (and by the pinned
    /// post-quantum key, when one is pinned).
    #[serde(default, rename = "publicKeyRotations")]
    public_key_rotations: Vec<battalion_app_api::KeyRotation>,
}

#[derive(Serialize, Deserialize, Default)]
struct Resume {
    apps: Vec<String>,
}

const MAX_OS_FEED: u64 = 256 << 10;
/// A page of the release list (10 releases with their assets is well under this).
const MAX_OS_RELEASE_LIST: u64 = 2 << 20;

/// UPDATE-CHANNELS-2: the release list is read page by page (`&page=N` on an http list that names `per_page=`) until a stable
/// desktop release is seen, at most this many pages, so other builds' pre-releases (the Android test builds) never push the
/// desktop pre-release out of sight.
pub const OS_RELEASE_LIST_PAGES: u32 = 5;

/// BOS-NIGHTLY-CHANNEL-1: the channels the OS row offers; the first is the default. UPDATE-CHANNELS-2: `nightly` too, on the
/// desktop and the phone alike (the same set everywhere).
pub const OS_CHANNELS: [&str; 3] = ["stable", "prerelease", "nightly"];

/// UPDATE-CHANNELS-2: the nightly channel. It reads [`OS_NIGHTLY_FEED`] from the local repos (no public nightly is published
/// yet) on top of what `prerelease` offers, so a device on nightly is never left below a pre-release or a release.
pub const OS_NIGHTLY_CHANNEL: &str = "nightly";
/// The nightly OS feed's place inside a local repo folder (the `latest.json` format).
pub const OS_NIGHTLY_FEED: &str = "os/nightly.json";

/// OS-LOCAL-CHANNEL-1: the channel that reads [`OS_LOCAL_FEED`] from the local repos (the Armory's Local repos list). Offered
/// only while at least one local repo is added ([`Armory::os_channels`]).
pub const OS_LOCAL_CHANNEL: &str = "local";
/// The OS feed's place inside a local repo folder (the `latest.json` format of the release feed).
pub const OS_LOCAL_FEED: &str = "os/latest.json";

#[derive(Serialize, Deserialize)]
struct OsChannel {
    channel: String,
    /// OS-LOCAL-CHANNEL-2: the channel the device was on before it moved to [`OS_LOCAL_CHANNEL`]; it goes back to it (stored, so a
    /// repo added later does not move it back to `local`) once the last local repo is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<String>,
}

/// OS-LOCAL-CHANNEL-2: what a check of the `local` channel found: the offer (the newest valid one) and, in plain words, every
/// local OS feed it had to pass over (unreadable, a refused installer url, no entry for this platform). The caller shows the
/// problems even when another repo's offer was taken.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalOsCheck {
    pub offer: Option<OsUpdate>,
    pub problems: Vec<String>,
}
const MAX_OS_PACKAGE: u64 = 1 << 30;

/// BOS-P0-2: the versions an update was rolled back from (or that never came up on the installed program), in
/// `<home>/os-update-skip.json`. A check never offers one of them again, so a rolled-back OS does not install the same broken
/// version every poll; a newer version (any other version string) is offered as usual. Written by the OS update helper.
pub const OS_SKIP_FILE: &str = "os-update-skip.json";
/// The list keeps the newest this many versions (older entries can no longer be offered: the feed has moved past them).
pub const OS_SKIP_KEEP: usize = 20;

#[derive(Serialize, Deserialize, Default)]
struct OsSkip {
    versions: Vec<String>,
}

fn os_skip_path(paths: &Paths) -> PathBuf {
    paths.root().join(OS_SKIP_FILE)
}

/// The versions a check skips (an unreadable file reads as none: it must never stop an update check).
pub fn os_skipped_versions(paths: &Paths) -> Vec<String> {
    store::read_json::<OsSkip>(&os_skip_path(paths)).ok().flatten().map(|s| s.versions).unwrap_or_default()
}

/// Never offer `version` again (the helper rolled it back, or the installer left another version in place).
pub fn os_skip_version(paths: &Paths, version: &str) -> std::io::Result<()> {
    let v = version.trim().trim_start_matches('v');
    if v.is_empty() {
        return Ok(());
    }
    let mut list = os_skipped_versions(paths);
    list.retain(|x| x != v);
    list.push(v.to_string());
    let drop = list.len().saturating_sub(OS_SKIP_KEEP);
    list.drain(..drop);
    store::write_json(&os_skip_path(paths), &OsSkip { versions: list })
}

/// OS-REFUSED-1: the OS builds this device refused to install (a wrong signing key, a broken signature, a wrong hash), in
/// `<home>/os-update-refused.json`, so a refused build stays refused across OS restarts. An entry names the build, not only the
/// version: a NEW build with the same version (another signature) is offered as usual. An entry is dropped when the OS key it
/// was refused under is no longer the key this device trusts, when its local repo is gone, and when its repo now holds another
/// build of that version ([`Armory::os_check_local_detail`]).
pub const OS_REFUSED_FILE: &str = "os-update-refused.json";
/// The list keeps the newest this many refusals (older ones name builds the feeds have moved past).
pub const OS_REFUSED_KEEP: usize = 20;

/// OS-REFUSED-1: one refused build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsRefused {
    pub version: String,
    /// The build: sha256 (hex) of its installer signature ([`os_build_id`]).
    pub build: String,
    /// [`OsUpdate::source`]: the local repo folder, or the feed url.
    pub source: String,
    #[serde(default)]
    pub from_local_repo: bool,
    /// sha256 (hex) of the OS key it was refused under ([`os_key`]).
    pub key: String,
    /// The real reason, for the log and the person.
    #[serde(default)]
    pub reason: String,
}

#[derive(Serialize, Deserialize, Default)]
struct OsRefusedFile {
    builds: Vec<OsRefused>,
}

/// OS-REFUSED-1: the identity of one build: sha256 (hex) of its installer signature (an Android APK has no signature: its
/// sha256 is the identity). Two builds of the same version have two signatures, so two ids.
pub fn os_build_id(upd: &OsUpdate) -> String {
    if upd.signature.trim().is_empty() {
        return format!("apk:{}", upd.sha256);
    }
    sha256_hex(upd.signature.trim().as_bytes())
}

/// OS-REFUSED-1: is `upd` one of the `refused` builds (same version, same build)?
pub fn os_is_refused(refused: &[OsRefused], upd: &OsUpdate) -> bool {
    let id = os_build_id(upd);
    refused.iter().any(|r| r.version == upd.version && r.build == id)
}

fn os_refused_path(paths: &Paths) -> PathBuf {
    paths.root().join(OS_REFUSED_FILE)
}

/// sha256 (hex) of the OS key this device trusts now; an unreadable pin reads as the build's key (a stored refusal is then
/// kept only while that key is the one it was refused under).
fn os_key_id(paths: &Paths, feed: &OsFeed) -> String {
    sha256_hex(os_key(paths, feed).unwrap_or_else(|_| feed.pubkey.trim().to_string()).trim().as_bytes())
}

/// SIG-ROT-OS-1: `<home>/os-key.json`: the OS's Ed25519 key (its base64 line) once a rotation moved it away from the key the
/// build carries. Written only after an installer verified under it; never removed, never moved back by a rollback.
pub const OS_KEY_PIN_FILE: &str = "os-key.json";

#[derive(Serialize, Deserialize)]
struct OsKeyPin {
    key: String,
}

/// SIG-ROT-OS-1: the OS key this device trusts: the rotated key it pinned, else the build's (`feed.pubkey`, base64 of a
/// minisign `.pub` file). An unreadable pin file is an error (an update is refused, never checked against a guess).
pub fn os_key(paths: &Paths, feed: &OsFeed) -> Result<String> {
    match store::read_json::<OsKeyPin>(&paths.root().join(OS_KEY_PIN_FILE))? {
        Some(p) if !p.key.trim().is_empty() => Ok(p.key.trim().to_string()),
        _ => decode_text(&feed.pubkey, "the OS key"),
    }
}

fn pin_os_key(paths: &Paths, key: &str) -> Result<()> {
    store::write_json(&paths.root().join(OS_KEY_PIN_FILE), &OsKeyPin { key: sig::key_index(key) })?;
    Ok(())
}

/// OS-LOCAL-CHANNEL-1: an `http:` url whose host is exactly `127.0.0.1` or `[::1]` (any port). Stricter than
/// [`is_loopback_http`]: no `localhost` (a name, resolved by whatever the machine's resolver says), no user info, never a LAN
/// address. The only plain-http url the `local` channel reads, in every build.
pub fn is_strict_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.contains('@') {
        return false;
    }
    let (host, port) = match auth.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((h, p)) if p.is_empty() => (h, None),
            Some((h, p)) => match p.strip_prefix(':') {
                Some(p) => (h, Some(p)),
                None => return false,
            },
            None => return false,
        },
        None => match auth.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (auth, None),
        },
    };
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()));
    port_ok && matches!(host, "127.0.0.1" | "::1")
}

/// OS-LOCAL-CHANNEL-1: what the `local` channel downloads with: a `file:` url, or a strict loopback `http:` url
/// ([`is_strict_loopback_http`]) with no redirect followed (a loopback server cannot send the OS anywhere else). Anything else
/// is refused, whatever the developer setting says.
struct LocalOsFetcher {
    timeout_ms: u64,
}

impl Fetcher for LocalOsFetcher {
    fn open(&self, url: &str) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        self.open_sized(url).map(|(r, _)| r)
    }

    fn open_sized(&self, url: &str) -> std::io::Result<(Box<dyn std::io::Read + Send>, u64)> {
        if let Some(p) = file_url_path(url) {
            let f = std::fs::File::open(p)?;
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            return Ok((Box::new(f), len));
        }
        if !is_strict_loopback_http(url) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "the local OS channel reads only files in a local repo and loopback http (127.0.0.1, ::1)"));
        }
        let t = std::time::Duration::from_millis(self.timeout_ms);
        let agent = crate::tls::agent_builder().timeout_connect(t).timeout_read(t).redirects(0).build();
        let resp = agent.get(url).call().map_err(|e| std::io::Error::other(e.to_string()))?;
        if resp.status() != 200 {
            return Err(std::io::Error::other(format!("{url} answered {} (the local OS channel follows no redirect)", resp.status())));
        }
        let len = resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0);
        Ok((Box::new(resp.into_reader()), len))
    }
}

/// OS-LOCAL-CHANNEL-1: the installer url of a local feed as the local channel reads it. A path relative to the feed's folder or a
/// `file:` url must name a file inside the repo folder (no `..` way out); a strict loopback `http:` url is kept as is. Anything
/// else (https, a LAN or remote http host, another scheme, an absolute path) is refused.
fn local_package_url(repo: &Path, feed_dir: &Path, url: &str) -> Result<String> {
    let url = url.trim();
    if is_strict_loopback_http(url) {
        return Ok(url.to_string());
    }
    let refuse = |why: &str| ArmoryError::Feed(format!("local OS feed: installer url '{url}' {why}"));
    let path = match file_url_path(url) {
        Some(p) => p,
        None if url.contains("://") || url.starts_with("http:") || url.starts_with("https:") => {
            return Err(refuse("is not a file in the local repo or a loopback (127.0.0.1, ::1) http url"));
        }
        None => {
            let rel = Path::new(url);
            if url.is_empty() || rel.is_absolute() || rel.has_root() {
                return Err(refuse("must be a path relative to the feed, a file: url in the repo, or loopback http"));
            }
            feed_dir.join(rel)
        }
    };
    let root = std::fs::canonicalize(repo).map_err(|e| refuse(&format!("cannot be checked: the repo folder: {e}")))?;
    let file = std::fs::canonicalize(&path).map_err(|e| refuse(&format!("names no readable file: {e}")))?;
    if !file.starts_with(&root) || !file.is_file() {
        return Err(refuse("is not a file inside the local repo"));
    }
    Ok(file_url(&file))
}

/// PHONE-LOCAL-UPD-2: the APK url of an Android feed read from `feed_url`. A paired PC's feed (`pc://<id>/v1/...`) may name
/// only a file of that same PC: a path rooted at `/v1/` (what the PC writes) or one relative to the feed's folder; anything
/// else (another PC, `https:`, a `..` segment) is refused. Any other feed may not name a `pc://` url (only the PC's own may).
pub(crate) fn apk_url(feed_url: &str, url: &str) -> Result<String> {
    let url = url.trim();
    let Some(rest) = feed_url.strip_prefix(pcsource::PC_SCHEME) else {
        if url.starts_with(pcsource::PC_SCHEME) {
            return Err(ArmoryError::Feed("OS feed: the APK url names a paired PC; only that PC's own feed may".into()));
        }
        return Ok(url.to_string());
    };
    let host = rest.split('/').next().unwrap_or_default();
    let own = format!("{}{host}/v1/", pcsource::PC_SCHEME);
    let resolved = if let Some(p) = url.strip_prefix("/v1/") {
        format!("{own}{p}")
    } else if pcsource::plain_relative(url) {
        let cut = feed_url.rfind('/').unwrap_or(feed_url.len() - 1);
        format!("{}{url}", &feed_url[..=cut])
    } else {
        url.to_string()
    };
    let tail = resolved.strip_prefix(&own).unwrap_or_default();
    if tail.is_empty() || tail.contains(['?', '#', '\\', '%', ':']) || tail.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return Err(ArmoryError::Feed(format!("OS feed: the APK url {url} is not a file on your PC; refused")));
    }
    Ok(resolved)
}

/// The minisign key id (as minisign prints it: 16 upper-case hex digits) of a `.pub` text or key line, or of a signature's
/// `.minisig` text: bytes 2..10 of the first base64 line that is not a comment.
fn minisign_key_id(text: &str) -> Option<String> {
    use base64::Engine;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("untrusted comment") && !l.starts_with("trusted comment"))?;
    let raw = base64::engine::general_purpose::STANDARD.decode(line).ok()?;
    let id: [u8; 8] = raw.get(2..10)?.try_into().ok()?;
    Some(format!("{:016X}", u64::from_le_bytes(id)))
}

/// UPDATE-CHANNELS-2: two checks of one channel side by side (the channel's own and an extra source): the newer offer wins (the
/// first on a tie); what either could not read is a problem; an error only when both failed.
pub(crate) fn merge_checks(a: Result<LocalOsCheck>, b: Result<LocalOsCheck>) -> Result<LocalOsCheck> {
    match (a, b) {
        (Ok(a), Ok(b)) => {
            let offer = match (a.offer, b.offer) {
                (Some(x), Some(y)) => Some(if net::os_newer(&y.version, &x.version).unwrap_or(false) { y } else { x }),
                (x, y) => x.or(y),
            };
            Ok(LocalOsCheck { offer, problems: a.problems.into_iter().chain(b.problems).collect() })
        }
        (Ok(mut a), Err(e)) => {
            a.problems.push(e.to_string());
            Ok(a)
        }
        (Err(e), Ok(mut b)) => {
            b.problems.insert(0, e.to_string());
            Ok(b)
        }
        (Err(e), Err(f)) => Err(ArmoryError::Feed(format!("{e}; {f}"))),
    }
}

/// UPDATE-CHANNELS-2: one source of the phone's OS update. `required` = its failure is shown (the channel's own feed); an
/// optional one (a paired PC's feed on stable) is quiet when it has nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApkSource {
    pub feed: ApkFeed,
    pub required: bool,
}

/// UPDATE-CHANNELS-2: the paired PC feed names the phone reads (`/v1/os/<name>`): its main feed and its nightly one.
pub const PC_APK_FEED: &str = "android.json";
pub const PC_APK_NIGHTLY_FEED: &str = "android-nightly.json";

/// UPDATE-CHANNELS-2: the phone's sources for `channel`, the desktop's rules on the phone:
/// - `stable`: the release feed (required) and each paired PC's main feed (optional: a PC with no build says nothing);
/// - `prerelease`: stable's, plus the pre-release feed (required);
/// - `nightly`: prerelease's, plus each paired PC's nightly feed (required);
/// - `local`: only the paired PCs' main feeds (required).
pub fn apk_sources(channel: &str, stable: &ApkFeed, prerelease: Option<&ApkFeed>, pc_main: &[ApkFeed], pc_nightly: &[ApkFeed]) -> Vec<ApkSource> {
    let req = |f: &ApkFeed| ApkSource { feed: f.clone(), required: true };
    let opt = |f: &ApkFeed| ApkSource { feed: f.clone(), required: false };
    if channel == OS_LOCAL_CHANNEL {
        return pc_main.iter().map(req).collect();
    }
    let mut v: Vec<ApkSource> = pc_main.iter().map(opt).collect();
    v.push(req(stable));
    if channel == "prerelease" || channel == OS_NIGHTLY_CHANNEL {
        v.extend(prerelease.map(req));
    }
    if channel == OS_NIGHTLY_CHANNEL {
        v.extend(pc_nightly.iter().map(req));
    }
    v
}

/// UPDATE-CHANNELS-2: the key id the phone's refusals are stored under (an APK has no OS key; Android checks its certificate).
pub const APK_REFUSAL_KEY: &str = "android-apk";

fn decode_text(b64: &str, what: &str) -> Result<String> {
    use base64::Engine;
    let raw = base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|e| ArmoryError::BadSignature(format!("{what} is not base64: {e}")))?;
    String::from_utf8(raw).map_err(|_| ArmoryError::BadSignature(format!("{what} is not text")))
}

impl Armory {
    /// Is a newer BattalionOS offered? `Ok(None)`: same or older. An error (no feed, 404, offline, a broken file) is the caller's to
    /// keep quiet about: the Armory works without it.
    pub fn os_check(&self, feed: &OsFeed, current: &str) -> Result<Option<OsUpdate>> {
        let latest = self.os_read_latest(&feed.url)?;
        Self::os_offer(latest, feed, current, &os_skipped_versions(&self.paths))
    }

    fn os_read_latest(&self, url: &str) -> Result<Latest> {
        let bytes = self.fetch_small(url, MAX_OS_FEED, "OS feed")?;
        serde_json::from_slice(&bytes).map_err(|e| ArmoryError::Feed(format!("OS feed: {e}")))
    }

    fn os_offer(latest: Latest, feed: &OsFeed, current: &str, skipped: &[String]) -> Result<Option<OsUpdate>> {
        let newer = net::os_newer(&latest.version, current)?;
        if !newer {
            return Ok(None);
        }
        // BOS-P0-2: a version this OS rolled back from is not offered again.
        if skipped.iter().any(|v| v == latest.version.trim().trim_start_matches('v')) {
            return Ok(None);
        }
        let plat = latest.platforms.get(&format!("{}-msi", feed.platform)).or_else(|| latest.platforms.get(&feed.platform)).ok_or_else(|| ArmoryError::NoPlatform(feed.platform.clone()))?;
        Ok(Some(OsUpdate {
            version: latest.version,
            notes: latest.notes,
            url: plat.url.clone(),
            signature: plat.signature.clone(),
            sha256: String::new(),
            sig_alg: plat.sig_alg.clone(),
            signature_pq: plat.signature_pq.clone(),
            intro: latest.public_key_pq,
            rotations: latest.public_key_pq_rotations,
            ed_rotations: latest.public_key_rotations,
            from_local_repo: false,
            source: feed.url.clone(),
        }))
    }

    /// BOS-NIGHTLY-CHANNEL-1: the check on the `prerelease` channel. `releases` is a release list in the GitHub releases API
    /// shape (`[{tag_name, prerelease, draft, assets: [{name, browser_download_url}]}]`, read without a token); the newest
    /// pre-release `v<version>` that carries a `latest.json` is read, and so is the stable feed, and the higher of the two by
    /// the OS version compare is the one offered (a stable release that passed the pre-release wins). Either read may fail
    /// alone; both failing is the error. The installer is checked against the same pinned key as on stable.
    pub fn os_check_prerelease(&self, feed: &OsFeed, releases: &str, current: &str) -> Result<Option<OsUpdate>> {
        self.os_check_prerelease_detail(feed, releases, current).map(|c| c.offer)
    }

    /// UPDATE-CHANNELS-2: [`Armory::os_check_prerelease`] that says what it could not read. A release list or pre-release feed
    /// that fails while the stable feed answers is a problem the OS row shows ("showing the stable answer"), never a silent
    /// stable answer; so is a list that names no desktop release at all on the pages read.
    pub fn os_check_prerelease_detail(&self, feed: &OsFeed, releases: &str, current: &str) -> Result<LocalOsCheck> {
        let stable = self.os_read_latest(&feed.url);
        let pre = self.os_newest_prerelease(releases).and_then(|url| match url {
            Some(u) => self.os_read_latest(&u).map(Some),
            None => Ok(None),
        });
        let mut problems = Vec::new();
        let latest = match (stable, pre) {
            (Ok(s), Ok(Some(p))) => {
                if net::os_newer(&p.version, &s.version).unwrap_or(false) {
                    p
                } else {
                    s
                }
            }
            (Ok(s), Ok(None)) => s,
            (Ok(s), Err(e)) => {
                problems.push(format!("Could not read the pre-release builds ({e}); showing the stable channel's answer"));
                s
            }
            (Err(e), Ok(Some(p))) => {
                problems.push(format!("Could not read the stable feed: {e}"));
                p
            }
            (Err(e), Ok(None)) => return Err(e),
            (Err(e), Err(p)) => return Err(ArmoryError::Feed(format!("{e}; pre-release builds: {p}"))),
        };
        let offer = Self::os_offer(latest, feed, current, &os_skipped_versions(&self.paths))?;
        Ok(LocalOsCheck { offer, problems })
    }

    /// The `latest.json` URL of the newest non-draft pre-release `v<major.minor.patch[-pre]>` in the release list (`None`: the
    /// list names desktop releases but no newer pre-release). UPDATE-CHANNELS-2: an http list is read page by page until a
    /// stable desktop release is seen ([`OS_RELEASE_LIST_PAGES`]); a list with no desktop release at all is an error.
    fn os_newest_prerelease(&self, releases: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Asset {
            name: String,
            browser_download_url: String,
        }
        #[derive(Deserialize)]
        struct Release {
            tag_name: String,
            #[serde(default)]
            prerelease: bool,
            #[serde(default)]
            draft: bool,
            #[serde(default)]
            assets: Vec<Asset>,
        }
        let paged = (releases.starts_with("http://") || releases.starts_with("https://")) && releases.contains("per_page=");
        let per_page = releases.split("per_page=").nth(1).and_then(|s| s.split('&').next()).and_then(|n| n.parse::<usize>().ok()).unwrap_or(30);
        let mut list: Vec<Release> = Vec::new();
        for page in 1..=OS_RELEASE_LIST_PAGES {
            let url = if page == 1 { releases.to_string() } else { format!("{releases}&page={page}") };
            let bytes = self.fetch_small(&url, MAX_OS_RELEASE_LIST, "OS release list")?;
            let one: Vec<Release> = serde_json::from_slice(&bytes).map_err(|e| ArmoryError::Feed(format!("OS release list: {e}")))?;
            let n = one.len();
            let stable_seen = one.iter().any(|r| !r.prerelease && !r.draft && r.tag_name.starts_with('v'));
            list.extend(one);
            if !paged || stable_seen || n < per_page {
                break;
            }
        }
        if !list.iter().any(|r| !r.draft && r.tag_name.strip_prefix('v').is_some_and(|v| net::os_newer(v, "0.0.0").is_ok())) {
            return Err(ArmoryError::Feed(format!("the release list names no BattalionOS desktop release in its first {} entries (other builds fill it)", list.len())));
        }
        let mut best: Option<(String, String)> = None;
        for r in list.into_iter().filter(|r| r.prerelease && !r.draft) {
            let Some(v) = r.tag_name.strip_prefix('v') else { continue };
            let Some(a) = r.assets.into_iter().find(|a| a.name == "latest.json") else { continue };
            let better = match &best {
                None => net::os_newer(v, "0.0.0").is_ok(),
                Some((bv, _)) => net::os_newer(v, bv).unwrap_or(false),
            };
            if better {
                best = Some((v.to_string(), a.browser_download_url));
            }
        }
        Ok(best.map(|(_, u)| u))
    }

    /// UPDATE-CHANNELS-2: does `upd` (a local repo's offer) name the key this device pins? A LocalTest build does not: it can
    /// never install, so the check passes over it with this reason (the same words [`Armory::os_download_local`] refuses with).
    fn os_local_key_check(&self, feed: &OsFeed, upd: &OsUpdate) -> Result<()> {
        let sig_text = decode_text(&upd.signature, "the installer signature")?;
        let pinned = os_key(&self.paths, feed)?;
        if let (Some(signed), Some(trusted)) = (minisign_key_id(&sig_text), minisign_key_id(&pinned)) {
            if signed != trusted {
                return Err(ArmoryError::BadSignature(format!(
                    "BattalionOS {} from the local repo is signed by key {signed}, not by the BattalionOS release key this OS trusts ({trusted}). A local repo never brings its own key, so a LocalTest build cannot update this BattalionOS: publish a release-signed installer.",
                    upd.version
                )));
            }
        }
        Ok(())
    }

    /// OS-LOCAL-CHANNEL-1: the check on the `local` channel. Every local repo's [`OS_LOCAL_FEED`] is read (from disk; a repo
    /// without one is skipped) and the newest version is the one offered, by the same compare and skip list as stable. Its
    /// installer url must be a file inside that repo or a strict loopback http url ([`local_package_url`]). The feed's key
    /// records (`publicKeyPq`, `publicKeyPqRotations`, `publicKeyRotations`) are dropped: a local feed never brings a key, so
    /// the installer must verify under the OS key this device already pins (`os-key.json`, else the build's).
    pub fn os_check_local(&self, feed: &OsFeed, current: &str) -> Result<Option<OsUpdate>> {
        self.os_check_local_detail(feed, current, &[]).map(|c| c.offer)
    }

    /// OS-LOCAL-CHANNEL-2: [`Armory::os_check_local`] that passes over a bad feed: the repos' feeds are tried newest first and
    /// the first valid offer wins, so one repo with a broken feed or a refused installer url never blocks the others. An offer
    /// whose installer signature is in `refused` (one this OS already refused to install) is passed over too, so the next newest
    /// valid one is offered instead. OS-REFUSED-1: so is a build in the stored refusals ([`Armory::os_refused`], kept across
    /// restarts); a stored refusal whose repo now holds another build of that version is dropped. An error only when no feed
    /// gave a valid answer.
    pub fn os_check_local_detail(&self, feed: &OsFeed, current: &str, refused: &[String]) -> Result<LocalOsCheck> {
        self.os_check_local_named(feed, current, refused, OS_LOCAL_FEED)
    }

    /// UPDATE-CHANNELS-2: [`Armory::os_check_local_detail`] over the local repos' feed at `feed_name` (`os/latest.json` for
    /// `local`, [`OS_NIGHTLY_FEED`] for `nightly`). The same trust rules: the pinned key decides, a local feed never brings one.
    fn os_check_local_named(&self, feed: &OsFeed, current: &str, refused: &[String], feed_name: &str) -> Result<LocalOsCheck> {
        let mut found: Vec<(Latest, PathBuf, PathBuf, String)> = Vec::new();
        let mut problems: Vec<String> = Vec::new();
        for r in self.local_repos() {
            let path = r.dir.join(feed_name);
            if !path.is_file() {
                continue;
            }
            let read = net::fetch_small(&LocalOsFetcher { timeout_ms: self.settings.http_timeout_ms }, &file_url(&path), MAX_OS_FEED, "OS feed")
                .and_then(|b| serde_json::from_slice::<Latest>(&b).map_err(|e| ArmoryError::Feed(format!("OS feed: {e}"))))
                .and_then(|l| net::os_newer(&l.version, "0.0.0").map(|_| l));
            match read {
                Ok(l) => {
                    let dir = path.parent().map(Path::to_path_buf).unwrap_or_else(|| r.dir.clone());
                    found.push((l, r.dir.clone(), dir, r.name.clone()));
                }
                Err(e) => problems.push(format!("{}: {e}", r.name)),
            }
        }
        if found.is_empty() {
            let why = if problems.is_empty() { format!("no local repo holds {feed_name}") } else { problems.join("; ") };
            return Err(ArmoryError::Feed(format!("local OS channel: {why}")));
        }
        // Newest first (a stable sort: two repos with the same version keep the list's order).
        found.sort_by(|a, b| match (net::os_newer(&a.0.version, &b.0.version), net::os_newer(&b.0.version, &a.0.version)) {
            (Ok(true), _) => std::cmp::Ordering::Less,
            (_, Ok(true)) => std::cmp::Ordering::Greater,
            _ => std::cmp::Ordering::Equal,
        });
        let skipped = os_skipped_versions(&self.paths);
        // OS-REFUSED-1: the refusals stored before (kept across restarts), with the ones whose repo now holds another build of
        // that version dropped as the feeds are read.
        let mut stored = self.os_refused(feed);
        let stored_len = stored.len();
        let mut answered = false;
        for (latest, repo, dir, name) in found {
            // Nothing below a version that is not newer can be newer: the OS is up to date on this channel.
            if !net::os_newer(&latest.version, current)? {
                answered = true;
                break;
            }
            let offer = Self::os_offer(latest, feed, current, &skipped).and_then(|o| match o {
                Some(mut upd) => {
                    upd.url = local_package_url(&repo, &dir, &upd.url)?;
                    Ok(Some(upd))
                }
                None => Ok(None),
            });
            match offer {
                Ok(Some(mut upd)) => {
                    upd.source = repo.display().to_string();
                    let id = os_build_id(&upd);
                    stored.retain(|r| !(r.from_local_repo && r.source == upd.source && r.version == upd.version && r.build != id));
                    if refused.iter().any(|s| s == &upd.signature) || os_is_refused(&stored, &upd) {
                        problems.push(format!("{name}: BattalionOS {} was refused before; passed over", upd.version));
                        continue;
                    }
                    // UPDATE-CHANNELS-2: a build signed by another key than the one this device pins (a LocalTest build) can
                    // never install here: it is passed over at check time with the reason, never offered and refused at the tap.
                    if let Err(e) = self.os_local_key_check(feed, &upd) {
                        problems.push(format!("{name}: {e}; passed over"));
                        continue;
                    }
                    upd.intro = None;
                    upd.rotations.clear();
                    upd.ed_rotations.clear();
                    upd.from_local_repo = true;
                    self.os_refused_save_if(stored_len, &stored);
                    return Ok(LocalOsCheck { offer: Some(upd), problems });
                }
                // A version this OS rolled back from: a lower one may still be newer than the running one.
                Ok(None) => answered = true,
                Err(e) => problems.push(format!("{name}: {e}")),
            }
        }
        self.os_refused_save_if(stored_len, &stored);
        if answered || problems.iter().all(|p| p.ends_with("passed over")) {
            return Ok(LocalOsCheck { offer: None, problems });
        }
        Err(ArmoryError::Feed(format!("local OS channel: {}", problems.join("; "))))
    }

    /// OS-LOCAL-OFFER-1: what the local repos offer on their own, whatever the channel (files only, no network). `Ok` with no
    /// offer and no problems when no local repo holds [`OS_LOCAL_FEED`].
    /// UPDATE-CHANNELS-2: the `nightly` channel: the newest of what `prerelease` offers (`pre`, the channel's own check) and the
    /// local repos' [`OS_NIGHTLY_FEED`]. No nightly feed yet is said in plain words (a problem), never a lost channel answer.
    pub fn os_check_nightly(&self, pre: Result<LocalOsCheck>, feed: &OsFeed, current: &str, refused: &[String]) -> Result<LocalOsCheck> {
        let has = self.local_repos().iter().any(|r| r.dir.join(OS_NIGHTLY_FEED).is_file());
        let nightly = if has {
            self.os_check_local_named(feed, current, refused, OS_NIGHTLY_FEED)
        } else {
            Err(ArmoryError::Feed(format!("No nightly builds yet: no local repo holds {OS_NIGHTLY_FEED}")))
        };
        merge_checks(pre, nightly)
    }

    pub fn os_local_offer(&self, feed: &OsFeed, current: &str, refused: &[String]) -> Result<LocalOsCheck> {
        if !self.local_repos().iter().any(|r| r.dir.join(OS_LOCAL_FEED).is_file()) {
            return Ok(LocalOsCheck::default());
        }
        self.os_check_local_detail(feed, current, refused)
    }

    /// OS-LOCAL-OFFER-1: a `stable` or `prerelease` check (`channel`) with the local repos' OS feeds beside it, so the person
    /// never has to pick `local` to see a newer build there. The newer of the two is offered; the channel's own on a tie. A
    /// local feed that cannot be used is a problem to show, never a lost channel answer; a channel feed that cannot be read
    /// (offline) does not hide a local build. The pinned key still decides what installs, as on `local`.
    pub fn os_with_local(&self, channel: Result<Option<OsUpdate>>, feed: &OsFeed, current: &str, refused: &[String]) -> Result<LocalOsCheck> {
        let local = self.os_local_offer(feed, current, refused);
        match (channel, local) {
            (Ok(c), Ok(l)) => {
                let c = c.filter(|u| !refused.contains(&u.signature));
                let offer = match (c, l.offer) {
                    (Some(c), Some(l)) => Some(if net::os_newer(&l.version, &c.version)? { l } else { c }),
                    (c, l) => c.or(l),
                };
                Ok(LocalOsCheck { offer, problems: l.problems })
            }
            (Ok(c), Err(e)) => Ok(LocalOsCheck { offer: c.filter(|u| !refused.contains(&u.signature)), problems: vec![e.to_string()] }),
            (Err(e), Ok(mut l)) if l.offer.is_some() => {
                l.problems.push(e.to_string());
                Ok(l)
            }
            (Err(e), _) => Err(e),
        }
    }

    /// OS-REFUSED-1: the builds this device refused before (stored across restarts), less the ones that no longer apply: refused
    /// under another OS key than the one trusted now (`feed` names the build's key; the device pin wins), or from a local repo
    /// that is gone. The dropped ones are removed from the file. An unreadable file reads as none: it never stops a check.
    pub fn os_refused(&self, feed: &OsFeed) -> Vec<OsRefused> {
        let all = store::read_json::<OsRefusedFile>(&os_refused_path(&self.paths)).ok().flatten().map(|f| f.builds).unwrap_or_default();
        if all.is_empty() {
            return all;
        }
        let key = os_key_id(&self.paths, feed);
        let repos: Vec<String> = self.local_repos().into_iter().map(|r| r.dir.display().to_string()).collect();
        // UPDATE-CHANNELS-2: the phone's APK refusals share the file; they are kept as they are.
        let kept: Vec<OsRefused> = all.iter().filter(|r| r.key == APK_REFUSAL_KEY || (r.key == key && (!r.from_local_repo || repos.contains(&r.source)))).cloned().collect();
        if kept.len() != all.len() {
            let _ = store::write_json(&os_refused_path(&self.paths), &OsRefusedFile { builds: kept.clone() });
        }
        kept
    }

    /// OS-REFUSED-1: remember that this device refused to install `upd` (its signature, its key or its hash), so no check offers
    /// that build again, also after a restart. A newer refusal of the same source and version replaces the older one.
    pub fn os_refuse(&self, feed: &OsFeed, upd: &OsUpdate, reason: &str) -> std::io::Result<()> {
        let mut list = self.os_refused(feed);
        list.retain(|r| !(r.source == upd.source && r.version == upd.version));
        list.push(OsRefused {
            version: upd.version.clone(),
            build: os_build_id(upd),
            source: upd.source.clone(),
            from_local_repo: upd.from_local_repo,
            key: os_key_id(&self.paths, feed),
            reason: reason.to_string(),
        });
        let drop = list.len().saturating_sub(OS_REFUSED_KEEP);
        list.drain(..drop);
        store::write_json(&os_refused_path(&self.paths), &OsRefusedFile { builds: list })
    }

    /// Write the stored refusals back when a check dropped some (a build replaced in its repo).
    fn os_refused_save_if(&self, before: usize, list: &[OsRefused]) {
        if list.len() != before {
            let _ = store::write_json(&os_refused_path(&self.paths), &OsRefusedFile { builds: list.to_vec() });
        }
    }

    fn os_channel_path(&self) -> PathBuf {
        self.paths.root().join("os-channel.json")
    }

    /// BOS-NIGHTLY-CHANNEL-1: the OS's update channel, one of [`OS_CHANNELS`] (the same names as an app's channels). `stable`
    /// unless the person picked another.
    pub fn os_channel(&self) -> String {
        match store::read_json::<OsChannel>(&self.os_channel_path()) {
            Ok(Some(c)) if self.os_channels().contains(&c.channel.as_str()) => c.channel,
            // OS-LOCAL-CHANNEL-2: left on `local` with no local repo now: the fallback is stored, so a repo added later never
            // moves the device back to `local` without the person picking it.
            Ok(Some(c)) if c.channel == OS_LOCAL_CHANNEL => self.os_channel_fall_back(c.before),
            _ => OS_CHANNELS[0].to_string(),
        }
    }

    /// OS-LOCAL-CHANNEL-2: the channel a device left on `local` goes back to once its last local repo is gone (the one it was on
    /// before, else the default), written to `os-channel.json`. Called when a local repo is removed and when the channel is read.
    pub fn os_channel_settle(&self) {
        if let Ok(Some(c)) = store::read_json::<OsChannel>(&self.os_channel_path()) {
            if c.channel == OS_LOCAL_CHANNEL && !self.has_local_source() {
                self.os_channel_fall_back(c.before);
            }
        }
    }

    fn os_channel_fall_back(&self, before: Option<String>) -> String {
        let to = before.filter(|b| OS_CHANNELS.contains(&b.as_str())).unwrap_or_else(|| OS_CHANNELS[0].to_string());
        let _ = store::write_json(&self.os_channel_path(), &OsChannel { channel: to.clone(), before: None });
        to
    }

    /// OS-LOCAL-CHANNEL-1: the channels the OS row offers now: [`OS_CHANNELS`], then [`OS_LOCAL_CHANNEL`] while at least one local
    /// repo is added. A device whose last local repo was removed reads as `stable` again ([`Armory::os_channel`]).
    pub fn os_channels(&self) -> Vec<&'static str> {
        let mut v = OS_CHANNELS.to_vec();
        if self.has_local_source() {
            v.push(OS_LOCAL_CHANNEL);
        }
        v
    }

    /// UPDATE-CHANNELS-2: a source the `local` channel reads: a local repo (desktop) or a paired PC (phone).
    pub fn has_local_source(&self) -> bool {
        !self.local_repos().is_empty() || !self.pc_sources().is_empty()
    }

    pub fn set_os_channel(&self, channel: &str) -> Result<()> {
        if !self.os_channels().contains(&channel) {
            return Err(ArmoryError::NoChannel { id: "battalionos".into(), channel: channel.into() });
        }
        // OS-LOCAL-CHANNEL-2: moving to `local` remembers where the device came from (its fallback when the last repo goes).
        let before = if channel == OS_LOCAL_CHANNEL {
            match store::read_json::<OsChannel>(&self.os_channel_path()) {
                Ok(Some(c)) if c.channel == OS_LOCAL_CHANNEL => c.before,
                _ => Some(self.os_channel()).filter(|c| c != OS_LOCAL_CHANNEL),
            }
        } else {
            None
        };
        store::write_json(&self.os_channel_path(), &OsChannel { channel: channel.into(), before })?;
        Ok(())
    }

    /// Download the installer into `<home>/staging` and check its signature against the pinned key. A bad signature, a short
    /// download or a connection that dies leaves no file and nothing else touched. `on_bytes(got, total)`: total is 0 while unknown.
    pub fn os_stage(&self, feed: &OsFeed, upd: &OsUpdate, on_bytes: &mut dyn FnMut(u64, u64)) -> Result<PathBuf> {
        let dir = self.paths.staging();
        std::fs::create_dir_all(&dir)?;
        let safe = net::safe_name(&upd.version);
        let dest = dir.join(format!("BattalionOS-{safe}.msi"));
        let r = self.os_download(feed, upd, &dest, on_bytes);
        if r.is_err() {
            let _ = std::fs::remove_file(&dest);
        }
        r.map(|_| dest)
    }

    /// Stream `url` into `dest` (capped at `MAX_OS_PACKAGE`); returns the sha256 (hex) of what was written.
    /// BOS-UPDATE-1: the announced size gives the bar a percent (0 = unknown, the bar stays indeterminate).
    fn os_fetch_to(&self, fetcher: &dyn Fetcher, url: &str, dest: &Path, what: &'static str, on_bytes: &mut dyn FnMut(u64, u64)) -> Result<String> {
        net::fetch_to(fetcher, url, dest, net::Size::AtMost(MAX_OS_PACKAGE, what), None, on_bytes)
    }

    fn os_download(&self, feed: &OsFeed, upd: &OsUpdate, dest: &Path, on_bytes: &mut dyn FnMut(u64, u64)) -> Result<()> {
        if upd.from_local_repo {
            return self.os_download_local(feed, upd, dest, on_bytes);
        }
        self.os_fetch_to(&*self.fetcher, &upd.url, dest, "installer", on_bytes)?;
        self.os_verify(feed, upd, dest)
    }

    /// OS-LOCAL-CHANNEL-1: the `local` channel's download. Before a byte is read, the signature must name the key this device
    /// pins: one made by any other key (the local repo's LocalTest key) is refused with a message that says so. Then the
    /// installer comes through [`LocalOsFetcher`] (a file, or loopback http with no redirect) and is verified as on stable.
    fn os_download_local(&self, feed: &OsFeed, upd: &OsUpdate, dest: &Path, on_bytes: &mut dyn FnMut(u64, u64)) -> Result<()> {
        if upd.intro.is_some() || !upd.rotations.is_empty() || !upd.ed_rotations.is_empty() {
            return Err(ArmoryError::BadSignature("a local OS feed never brings a key".into()));
        }
        if file_url_path(&upd.url).is_none() && !is_strict_loopback_http(&upd.url) {
            return Err(ArmoryError::Feed(format!("local OS feed: installer url '{}' is not a file in the local repo or a loopback (127.0.0.1, ::1) http url", upd.url)));
        }
        let sig_text = decode_text(&upd.signature, "the installer signature")?;
        let pinned = os_key(&self.paths, feed)?;
        if let (Some(signed), Some(trusted)) = (minisign_key_id(&sig_text), minisign_key_id(&pinned)) {
            if signed != trusted {
                return Err(ArmoryError::BadSignature(format!(
                    "BattalionOS {} from the local repo is signed by key {signed}, not by the BattalionOS release key this OS trusts ({trusted}). A local repo never brings its own key, so a LocalTest build cannot update this BattalionOS: publish a release-signed installer.",
                    upd.version
                )));
            }
        }
        let fetcher = LocalOsFetcher { timeout_ms: self.settings.http_timeout_ms };
        self.os_fetch_to(&fetcher, &upd.url, dest, "installer", on_bytes)?;
        self.os_verify(feed, upd, dest)
    }

    fn os_verify(&self, feed: &OsFeed, upd: &OsUpdate, dest: &Path) -> Result<()> {
        let sig_text = decode_text(&upd.signature, "the installer signature")?;
        // SIG-ROT-OS-1: the installer is checked under the end of the Ed25519 rotation chain from the OS key this device trusts
        // (that key itself when no record continues it). Any other key fails the signature check.
        let from = os_key(&self.paths, feed)?;
        let key = sig::ed_chain_end(&self.paths, &from, &upd.ed_rotations)?.key;
        // PQ-SIG-1: both signatures once the OS key has a post-quantum key (pinned, or introduced by this feed).
        let sigs = sig::PackageSigs { sig_alg: upd.sig_alg.as_deref(), signature: &sig_text, signature_pq: upd.signature_pq.as_deref(), intro: upd.intro.as_ref(), rotations: &upd.rotations };
        sig::verify_rotated(&self.paths, dest, &sigs, &key, Some(sig::EdRotation { from: &from, rotations: &upd.ed_rotations }))?;
        // The pin moves only now, after the installer verified under the new key.
        if sig::key_index(&key) != sig::key_index(&from) {
            pin_os_key(&self.paths, &key)?;
        }
        Ok(())
    }

    fn apk_fetcher(&self, feed: &ApkFeed) -> Arc<dyn Fetcher> {
        if feed.allow_loopback_http {
            Arc::new(DefaultFetcher { timeout_ms: self.settings.http_timeout_ms, allow_loopback_http: true })
        } else {
            self.fetcher.clone()
        }
    }

    /// BOS-AND-SELFUPDATE-1: is a newer BattalionOS for Android offered? `Ok(None)`: same or older. An error (no feed, 404,
    /// offline, a broken file) is the caller's to keep quiet about, as with [`Armory::os_check`].
    pub fn os_check_apk(&self, feed: &ApkFeed, current: &str) -> Result<Option<OsUpdate>> {
        let bytes = net::fetch_small(&*self.apk_fetcher(feed), &feed.url, MAX_OS_FEED, "OS feed")?;
        let latest: ApkLatest = serde_json::from_slice(&bytes).map_err(|e| ArmoryError::Feed(format!("OS feed: {e}")))?;
        let newer = net::os_newer(&latest.version, current)?;
        // The feed's versionCode must be strictly above the installed one. UPDATE-CHANNELS-2: the code encodes dev.N
        // ([`version_code`]), so X.Y.Z-dev.2 is above dev.1 and the release X.Y.Z is above its dev builds.
        let code_ok = latest.version_code.is_none_or(|l| code_above(l, current));
        if !newer || !code_ok {
            return Ok(None);
        }
        let sha = latest.sha256.trim().to_ascii_lowercase();
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ArmoryError::Feed("OS feed: sha256 is not 64 hex digits".into()));
        }
        let url = apk_url(&feed.url, &latest.url)?;
        Ok(Some(OsUpdate { version: latest.version, notes: String::new(), url, signature: String::new(), sha256: sha, sig_alg: None, signature_pq: None, intro: None, rotations: Vec::new(), ed_rotations: Vec::new(), from_local_repo: false, source: feed.url.clone() }))
    }

    /// PHONE-LOCAL-UPD-2: [`Armory::os_check_apk`] over several feeds (a paired PC's first, the release feed after it): the
    /// highest version offered wins, the earlier feed on a tie. Its [`OsUpdate::source`] names the feed it came from, so the
    /// install reads the APK from the same place. One feed failing (a PC offline, GitHub unreachable) never hides another's
    /// offer; an error only when every feed failed.
    pub fn os_check_apk_any(&self, feeds: &[ApkFeed], current: &str) -> Result<Option<OsUpdate>> {
        let mut best: Option<OsUpdate> = None;
        let mut first_err = None;
        let mut answered = false;
        for f in feeds {
            match self.os_check_apk(f, current) {
                Ok(found) => {
                    answered = true;
                    if let Some(u) = found {
                        let better = match &best {
                            None => true,
                            Some(b) => net::os_newer(&u.version, &b.version).unwrap_or(false),
                        };
                        if better {
                            best = Some(u);
                        }
                    }
                }
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
        }
        match (answered, first_err) {
            (false, Some(e)) => Err(e),
            _ => Ok(best),
        }
    }

    /// UPDATE-CHANNELS-2: the phone's check over its channel's sources: the highest offer wins (the earlier source on a tie);
    /// a required source that fails is a problem the OS row shows; a build this phone refused before (stored with
    /// [`Armory::os_refuse_apk`]) is passed over. An error only when no source answered.
    pub fn os_check_apk_detail(&self, sources: &[ApkSource], current: &str) -> Result<LocalOsCheck> {
        let refused = self.os_refused_apk();
        let mut best: Option<OsUpdate> = None;
        let mut problems = Vec::new();
        let mut first_err = None;
        let mut answered = false;
        for s in sources {
            match self.os_check_apk(&s.feed, current) {
                Ok(found) => {
                    answered = true;
                    let Some(u) = found else { continue };
                    if os_is_refused(&refused, &u) {
                        problems.push(format!("BattalionOS {} was refused before; passed over", u.version));
                        continue;
                    }
                    if best.as_ref().is_none_or(|b| net::os_newer(&u.version, &b.version).unwrap_or(false)) {
                        best = Some(u);
                    }
                }
                Err(e) => {
                    if s.required {
                        problems.push(e.to_string());
                    }
                    first_err.get_or_insert(e);
                }
            }
        }
        match (answered, first_err) {
            (false, Some(e)) => Err(e),
            _ => Ok(LocalOsCheck { offer: best, problems }),
        }
    }

    /// UPDATE-CHANNELS-2: the APK builds this phone refused (Android refused it: another certificate, not newer, a wrong hash),
    /// kept across restarts in the same file as the desktop's ([`OS_REFUSED_FILE`]).
    pub fn os_refused_apk(&self) -> Vec<OsRefused> {
        let all = store::read_json::<OsRefusedFile>(&os_refused_path(&self.paths)).ok().flatten().map(|f| f.builds).unwrap_or_default();
        all.into_iter().filter(|r| r.key == APK_REFUSAL_KEY).collect()
    }

    /// UPDATE-CHANNELS-2: remember that Android refused APK `upd`, so no check offers that build again (a new build of the same
    /// version, another sha256, is offered as usual).
    pub fn os_refuse_apk(&self, upd: &OsUpdate, reason: &str) -> std::io::Result<()> {
        let mut list = store::read_json::<OsRefusedFile>(&os_refused_path(&self.paths)).ok().flatten().map(|f| f.builds).unwrap_or_default();
        list.retain(|r| !(r.key == APK_REFUSAL_KEY && r.source == upd.source && r.version == upd.version));
        list.push(OsRefused { version: upd.version.clone(), build: os_build_id(upd), source: upd.source.clone(), from_local_repo: false, key: APK_REFUSAL_KEY.into(), reason: reason.to_string() });
        let drop = list.len().saturating_sub(OS_REFUSED_KEEP);
        list.drain(..drop);
        store::write_json(&os_refused_path(&self.paths), &OsRefusedFile { builds: list })
    }

    /// Download the APK into `<home>/staging` and check it against the feed's sha256. A wrong hash, a short download or a
    /// connection that dies leaves no file. Nothing is stopped here: the caller stops the apps once the APK is good.
    pub fn os_stage_apk(&self, feed: &ApkFeed, upd: &OsUpdate, on_bytes: &mut dyn FnMut(u64, u64)) -> Result<PathBuf> {
        let dir = self.paths.staging();
        std::fs::create_dir_all(&dir)?;
        // One staged APK at a time: an older one left by a cancelled update goes.
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().ends_with(".apk") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let safe = net::safe_name(&upd.version);
        let dest = dir.join(format!("BattalionOS-{safe}.apk"));
        let r = self.os_fetch_to(&*self.apk_fetcher(feed), &upd.url, &dest, "APK", on_bytes).and_then(|got| {
            if got == upd.sha256 {
                Ok(())
            } else {
                Err(ArmoryError::BadSignature(format!("the downloaded BattalionOS {} does not match the update feed (sha256 {got}, expected {})", upd.version, upd.sha256)))
            }
        });
        if r.is_err() {
            let _ = std::fs::remove_file(&dest);
        }
        r.map(|_| dest)
    }

    /// Download + verify, and only then stop the apps. Returns the installer and the apps that were running (to start again).
    pub fn os_prepare(&self, feed: &OsFeed, upd: &OsUpdate, on_bytes: &mut dyn FnMut(u64, u64)) -> Result<(PathBuf, Vec<String>)> {
        let msi = self.os_stage(feed, upd, on_bytes)?;
        match self.os_stop_for_update() {
            Ok(apps) => Ok((msi, apps)),
            Err(e) => {
                let _ = std::fs::remove_file(&msi);
                Err(e)
            }
        }
    }

    fn resume_path(&self) -> PathBuf {
        self.paths.root().join("os-update-resume.json")
    }

    /// Ids of the apps that are running now.
    pub fn os_running_apps(&self) -> Vec<String> {
        self.installed().map(|l| l.into_iter().filter(|a| a.state == "running").map(|a| a.id).collect()).unwrap_or_default()
    }

    /// Running apps that report work in flight (the confirm names them).
    pub fn os_busy_apps(&self) -> Vec<BusyApp> {
        if !self.settings.check_busy {
            return Vec::new();
        }
        let list = self.installed().map(|l| l.into_iter().collect::<Vec<_>>()).unwrap_or_default();
        list.iter()
            .filter(|a| a.state == "running")
            .filter_map(|a| {
                let n = self.sup.health(&a.id).ok()?.busy.filter(|n| *n > 0)?;
                Some(BusyApp { id: a.id.clone(), name: a.name.clone().unwrap_or_else(|| a.id.clone()), busy: n })
            })
            .collect()
    }

    /// The point of no return: stop every running app the normal way, the resume list written first. When an app cannot be
    /// stopped, the ones already stopped are started again and the update is refused: nothing changed.
    pub fn os_stop_for_update(&self) -> Result<Vec<String>> {
        let running = self.os_running_apps();
        store::write_json(&self.resume_path(), &Resume { apps: running.clone() })?;
        let failed = self.sup.stop_all();
        if let Some((id, why)) = failed.into_iter().next() {
            self.os_resume_apps();
            return Err(ArmoryError::WrongState(format!("could not stop app '{id}': {why}")));
        }
        Ok(running)
    }

    /// Start again the apps the resume list names (after an update, or after an installer that was cancelled), then drop the
    /// list. Returns (id, error) of an app that did not start.
    pub fn os_resume_apps(&self) -> Vec<(String, String)> {
        let path = self.resume_path();
        let Ok(Some(r)) = store::read_json::<Resume>(&path) else { return Vec::new() };
        let _ = std::fs::remove_file(&path);
        r.apps.into_iter().filter_map(|id| self.sup.start(&id).err().map(|e| (id, e.to_string()))).collect()
    }

    /// BOS-P0-1, safe mode: drop the resume list without starting anything (an app on it may be what stopped the OS from
    /// starting). Returns the ids it held, for the log.
    pub fn os_drop_resume(&self) -> Vec<String> {
        let path = self.resume_path();
        let Ok(Some(r)) = store::read_json::<Resume>(&path) else { return Vec::new() };
        let _ = std::fs::remove_file(&path);
        r.apps
    }

    /// Is there a resume list waiting?
    pub fn os_resume_pending(&self) -> bool {
        self.resume_path().is_file()
    }
}

#[cfg(test)]
mod version_code_tests {
    use super::{code_above, legacy_version_code, version_code};

    #[test]
    fn the_legacy_version_code_follows_the_old_release_formula() {
        assert_eq!(legacy_version_code("0.1.14"), Some(114));
        assert_eq!(legacy_version_code("0.1.15-dev"), Some(115));
        assert_eq!(legacy_version_code("1.2.3"), Some(10_203));
        assert_eq!(legacy_version_code("x"), None);
    }

    /// UPDATE-CHANNELS-2 (docs/versions.md): dev.N is in the code; the release is above its dev builds.
    #[test]
    fn version_code_encodes_dev_builds_and_orders_them_before_their_release() {
        assert_eq!(version_code("0.1.27-dev.1"), Some(12_701));
        assert_eq!(version_code("0.1.27-dev.2"), Some(12_702));
        assert_eq!(version_code("0.1.27"), Some(12_799));
        assert_eq!(version_code("0.1.28-dev.1"), Some(12_801));
        assert_eq!(version_code("1.2.3"), Some(1_020_399));
        assert_eq!(version_code("0.1.27-rc"), Some(12_700));
        assert_eq!(version_code("0.100.0"), None);
        let order = ["0.1.26", "0.1.27-dev.1", "0.1.27-dev.2", "0.1.27-dev.10", "0.1.27", "0.1.28-dev.1"];
        for w in order.windows(2) {
            assert!(version_code(w[1]) > version_code(w[0]), "{} > {}", w[1], w[0]);
        }
        // An old-rule feed (code 122) against an old-rule install, and a new-rule feed over a phone on 0.1.22 (legacy code 122).
        assert!(code_above(123, "0.1.22") && !code_above(122, "0.1.22"));
        assert!(code_above(12_701, "0.1.22") && code_above(12_799, "0.1.27-dev.2") && !code_above(12_701, "0.1.27-dev.1"));
    }
    /// PHONE-LOCAL-UPD-2: a paired PC's feed names only that PC's files; no other feed names a PC.
    #[test]
    fn a_pc_feeds_apk_url_stays_on_that_pc() {
        use crate::armory::osupdate::apk_url;
        let f = "pc://abc/v1/os/android.json";
        assert_eq!(apk_url(f, "/v1/repos/dev/os/a/B.apk").unwrap(), "pc://abc/v1/repos/dev/os/a/B.apk");
        assert_eq!(apk_url(f, "android/B.apk").unwrap(), "pc://abc/v1/os/android/B.apk");
        assert_eq!(apk_url(f, "pc://abc/v1/os/B.apk").unwrap(), "pc://abc/v1/os/B.apk");
        for bad in ["https://example.com/B.apk", "pc://other/v1/os/B.apk", "/v1/os/../x.apk", "../x.apk", "/etc/x.apk", "/v1/", "android/B.apk?x=1"] {
            assert!(apk_url(f, bad).is_err(), "{bad}");
        }
        let gh = "https://github.com/o/r/releases/download/t/bos-android.json";
        assert_eq!(apk_url(gh, "https://github.com/o/r/B.apk").unwrap(), "https://github.com/o/r/B.apk");
        assert!(apk_url(gh, "pc://abc/v1/os/B.apk").is_err());
    }
}
