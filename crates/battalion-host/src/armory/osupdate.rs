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

/// versionCode = major*10000 + minor*100 + patch (the rule in `.github/workflows/android-release.yml`).
pub(crate) fn version_code(v: &str) -> Option<u64> {
    let mut it = v.split('-').next()?.split('.').map(|p| p.parse::<u64>().ok());
    Some(it.next()?? * 10_000 + it.next()?? * 100 + it.next()??)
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

/// BOS-NIGHTLY-CHANNEL-1: the channels the OS row offers; the first is the default.
pub const OS_CHANNELS: [&str; 2] = ["stable", "prerelease"];

#[derive(Serialize, Deserialize)]
struct OsChannel {
    channel: String,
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
        }))
    }

    /// BOS-NIGHTLY-CHANNEL-1: the check on the `prerelease` channel. `releases` is a release list in the GitHub releases API
    /// shape (`[{tag_name, prerelease, draft, assets: [{name, browser_download_url}]}]`, read without a token); the newest
    /// pre-release `v<version>` that carries a `latest.json` is read, and so is the stable feed, and the higher of the two by
    /// the OS version compare is the one offered (a stable release that passed the pre-release wins). Either read may fail
    /// alone; both failing is the error. The installer is checked against the same pinned key as on stable.
    pub fn os_check_prerelease(&self, feed: &OsFeed, releases: &str, current: &str) -> Result<Option<OsUpdate>> {
        let stable = self.os_read_latest(&feed.url);
        let pre = self.os_newest_prerelease(releases).and_then(|url| self.os_read_latest(&url));
        let latest = match (stable, pre) {
            (Ok(s), Ok(p)) => {
                if net::os_newer(&p.version, &s.version).unwrap_or(false) {
                    p
                } else {
                    s
                }
            }
            (Ok(s), Err(_)) => s,
            (Err(_), Ok(p)) => p,
            (Err(e), Err(_)) => return Err(e),
        };
        Self::os_offer(latest, feed, current, &os_skipped_versions(&self.paths))
    }

    /// The `latest.json` URL of the newest non-draft pre-release `v<major.minor.patch[-pre]>` in the release list.
    fn os_newest_prerelease(&self, releases: &str) -> Result<String> {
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
        let bytes = self.fetch_small(releases, MAX_OS_RELEASE_LIST, "OS release list")?;
        let list: Vec<Release> = serde_json::from_slice(&bytes).map_err(|e| ArmoryError::Feed(format!("OS release list: {e}")))?;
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
        best.map(|(_, u)| u).ok_or_else(|| ArmoryError::Feed("OS release list: no pre-release with a latest.json".into()))
    }

    fn os_channel_path(&self) -> PathBuf {
        self.paths.root().join("os-channel.json")
    }

    /// BOS-NIGHTLY-CHANNEL-1: the OS's update channel, one of [`OS_CHANNELS`] (the same names as an app's channels). `stable`
    /// unless the person picked another.
    pub fn os_channel(&self) -> String {
        match store::read_json::<OsChannel>(&self.os_channel_path()) {
            Ok(Some(c)) if OS_CHANNELS.contains(&c.channel.as_str()) => c.channel,
            _ => OS_CHANNELS[0].to_string(),
        }
    }

    pub fn set_os_channel(&self, channel: &str) -> Result<()> {
        if !OS_CHANNELS.contains(&channel) {
            return Err(ArmoryError::NoChannel { id: "battalionos".into(), channel: channel.into() });
        }
        store::write_json(&self.os_channel_path(), &OsChannel { channel: channel.into() })?;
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
        self.os_fetch_to(&*self.fetcher, &upd.url, dest, "installer", on_bytes)?;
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
                // The feed's versionCode must also be strictly above the installed one: an equal or lower code is never offered.
        let code_ok = match (latest.version_code, version_code(current)) {
            (Some(l), Some(c)) => l > c,
            _ => true,
        };
        if !newer || !code_ok {
            return Ok(None);
        }
        let sha = latest.sha256.trim().to_ascii_lowercase();
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ArmoryError::Feed("OS feed: sha256 is not 64 hex digits".into()));
        }
        Ok(Some(OsUpdate { version: latest.version, notes: String::new(), url: latest.url, signature: String::new(), sha256: sha, sig_alg: None, signature_pq: None, intro: None, rotations: Vec::new(), ed_rotations: Vec::new() }))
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
    use super::version_code;

    #[test]
    fn version_code_follows_the_release_formula() {
        assert_eq!(version_code("0.1.14"), Some(114));
        assert_eq!(version_code("0.1.15-dev"), Some(115));
        assert_eq!(version_code("1.2.3"), Some(10_203));
        assert_eq!(version_code("x"), None);
    }
}
