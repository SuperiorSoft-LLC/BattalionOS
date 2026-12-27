// SPDX-License-Identifier: MPL-2.0
//! PEER-UPDATE-1: an app package that crosses a pairing link (docs/pairing.md section 14). The near side ([`Armory::offer_for`],
//! [`Armory::fetch_offer`]) finds the newest version its own catalogs have for the OTHER computer's platform and downloads it, checked
//! as for an install here. The far side ([`Armory::install_sent`]) installs the bytes it was sent.
//!
//! The far side trusts nothing the link says: the package must verify with a key THIS computer already trusts for that app (the OS
//! publisher key, the key pinned when the app was installed, or a catalog key its person accepted for that app before). No key travels
//! with a package, there is no "install anyway", and only a newer version than the installed one is taken.

use super::*;
use battalion_app_api::{FeedPlatform, KeyIntro, KeyRotation};

/// The channel an app installed this way is on when it was not installed before.
const SENT_CHANNEL: &str = "stable";

/// The signatures of one package, as they cross the link: text only, and the key records that may move a pin this computer holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SentSigs {
    /// The `.minisig` text (an app), or its base64 as `latest.json` holds it (the OS).
    pub signature: String,
    pub sig_alg: Option<String>,
    pub signature_pq: Option<String>,
    pub public_key_pq: Option<KeyIntro>,
    pub public_key_pq_rotations: Vec<KeyRotation>,
    pub public_key_rotations: Vec<KeyRotation>,
}

impl SentSigs {
    pub fn of_os(u: &osupdate::OsUpdate) -> SentSigs {
        SentSigs { signature: u.signature.clone(), sig_alg: u.sig_alg.clone(), signature_pq: u.signature_pq.clone(), public_key_pq: u.intro.clone(), public_key_pq_rotations: u.rotations.clone(), public_key_rotations: u.ed_rotations.clone() }
    }
    pub fn to_os(&self, version: &str) -> osupdate::OsUpdate {
        osupdate::OsUpdate {
            version: version.to_string(),
            signature: self.signature.clone(),
            sig_alg: self.sig_alg.clone(),
            signature_pq: self.signature_pq.clone(),
            intro: self.public_key_pq.clone(),
            rotations: self.public_key_pq_rotations.clone(),
            ed_rotations: self.public_key_rotations.clone(),
            ..Default::default()
        }
    }
}

/// The newest version of an app this computer's catalogs have for one platform.
#[derive(Debug, Clone)]
pub struct AppOffer {
    pub id: String,
    pub name: String,
    pub version: String,
    pub key: String,
    pub platform: String,
    pub sigs: SentSigs,
    plat: FeedPlatform,
}

impl Armory {
    /// The newest version of app `id` any of this computer's catalogs (and local repos) has for `platform`. `Ok(None)`: the app is
    /// known, but no source has a package for that platform, or the app is in no catalog.
    pub fn offer_for(&self, id: &str, platform: &str) -> Result<Option<AppOffer>> {
        let entries = match self.entries_of(id) {
            Ok(e) => e,
            Err(ArmoryError::NotInCatalog(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut best: Option<AppOffer> = None;
        for e in entries {
            let Ok((feed, _)) = self.feed(&e.app, default_channel(&e.app)) else { continue };
            let Some(plat) = feed.platforms.get(platform) else { continue };
            if best.as_ref().is_some_and(|b| !net::os_newer(&feed.version, &b.version).unwrap_or(false)) {
                continue;
            }
            best = Some(AppOffer {
                id: id.to_string(),
                name: e.app.name.clone(),
                version: feed.version.clone(),
                key: e.app.public_key.clone(),
                platform: platform.to_string(),
                sigs: SentSigs {
                    signature: plat.signature.clone(),
                    sig_alg: plat.sig_alg.clone(),
                    signature_pq: plat.signature_pq.clone(),
                    public_key_pq: e.app.public_key_pq.clone(),
                    public_key_pq_rotations: e.app.public_key_pq_rotations.clone(),
                    public_key_rotations: e.app.public_key_rotations.clone(),
                },
                plat: plat.clone(),
            });
        }
        Ok(best)
    }

    /// Download the package of `o` to `dest` (size, sha256) and check its signature under the catalog's key.
    pub fn fetch_offer(&self, o: &AppOffer, dest: &Path) -> Result<()> {
        self.download(&o.plat, dest, (&o.id, "send"))?;
        let r = self.verify_signature(dest, &o.sigs.package_sigs(), &o.key);
        if r.is_err() {
            let _ = std::fs::remove_file(dest);
        }
        r
    }

    /// The keys this computer already trusts for app `id` (see the module text).
    fn sent_keys(&self, id: &str) -> Vec<String> {
        let mut keys: Vec<String> = self.os_key().into_iter().collect();
        keys.extend(self.load_current(id).ok().flatten().map(|c| c.public_key));
        keys.extend(self.entries_of(id).unwrap_or_default().into_iter().map(|e| e.app.public_key).filter(|k| self.accepted_source(id, &trust::source_fingerprint(Some(k)))));
        keys.retain(|k| !k.trim().is_empty());
        keys
    }

    /// Install (or update) app `id` from the package `file` a paired computer sent. Returns the version and the one it replaced. An
    /// update goes through the one update switch (stop, switch, start): a version that does not start is put back.
    pub fn install_sent(&self, file: &Path, id: &str, sigs: &SentSigs) -> Result<(String, Option<String>)> {
        self.paths.app_dir(id)?;
        let mut refused = ArmoryError::BadSignature(format!("this computer trusts no publisher key for '{id}'"));
        let mut good = None;
        for from in self.sent_keys(id) {
            let r = sig::ed_chain_end(&self.paths, &from, &sigs.public_key_rotations).and_then(|end| {
                sig::verify_rotated(&self.paths, file, &sigs.package_sigs(), &end.key, Some(sig::EdRotation { from: &from, rotations: &sigs.public_key_rotations })).map(|()| end.key)
            });
            match r {
                Ok(k) => {
                    good = Some(k);
                    break;
                }
                Err(e) => refused = e,
            }
        }
        let Some(key) = good else { return Err(refused) };
        // Signed and trusted: the same size, unpack, manifest and permission checks as every other install.
        let dir = self.paths.staging().join(format!("sent-{id}-{}.dir", std::process::id()));
        let _ = remove_tree(&dir);
        let r = (|| {
            let checked = self.check_unpacked(file, Some(key.clone()), &dir)?;
            let m = &checked.manifest;
            if m.id != id {
                return Err(ArmoryError::IdMismatch { expected: id.into(), got: m.id.clone() });
            }
            let lock = self.lock_app(id)?;
            let cur = self.load_current(id)?;
            let from = cur.as_ref().map(|c| c.version.clone());
            if let Some(v) = &from {
                if !net::os_newer(&m.version, v)? {
                    return Err(ArmoryError::WrongState(format!("'{id}' {v} is installed already; {} is not newer", m.version)));
                }
            }
            let r = match cur {
                None => self.local_fresh(&checked.dir, m, key.clone(), SENT_CHANNEL),
                Some(c) => {
                    let channel = self.load_meta(id).map_or_else(|| SENT_CHANNEL.to_string(), |x| x.channel);
                    self.local_replace(&checked.dir, m, c, key.clone(), &channel)
                }
            };
            drop(lock);
            if r.is_err() {
                self.tidy_empty_app_dir(id);
            }
            r.map(|_| (m.version.clone(), from))
        })();
        let _ = remove_tree(&dir);
        r
    }
}

impl SentSigs {
    fn package_sigs(&self) -> sig::PackageSigs<'_> {
        sig::PackageSigs { sig_alg: self.sig_alg.as_deref(), signature: &self.signature, signature_pq: self.signature_pq.as_deref(), intro: self.public_key_pq.as_ref(), rotations: &self.public_key_pq_rotations }
    }
}
