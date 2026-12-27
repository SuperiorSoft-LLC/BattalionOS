// SPDX-License-Identifier: MPL-2.0
//! APP-COMPAT-1: where each installed app came from, and updates from a local build.
//!
//! ```text
//! origin    apps/<id>/armory.json  origin  {kind, source, version, integrity: "sha256-<hex>", fingerprint}
//!           written by every install, update and switch; an update follows it (a remote catalog updates from its origin only)
//! local     for each installed app, every linked local repo's entry of the same id is compared: a newer, compatible build is
//!           "Update x (local build: <repo>)" -> update_from(id, source, fingerprint)
//!             same key as installed  -> a plain update
//!             another key            -> once per repo: Confirm::TrustsSource (that repo's key fingerprint), then trusted
//!                                       (armory-trust.json); later builds apply with no confirm
//!           the origin becomes the local repo; the remote origin it replaced is kept as `release`
//! release   back_to_release(id): the release source again (its key was the app's before, so no confirm), data kept
//! keep      an OS-owned app (installed under the OS key) keeps the privileged permissions it held when the person moves it
//!           to a source they trust (same app id); see `Meta::kept_privileges` and `Armory::holds_privileged`
//! ```
//! A local repo has no channels: its entry's default channel is used. Nothing here names an app or a repo.

use super::switch::{default_channel, Move};
use super::update::UpdateOptions;
use super::*;
use battalion_app_api::{CatalogApp, Feed, FeedPlatform};

/// Where an installed version came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OriginKind {
    /// A remote catalog (`https:`, or a `file:` catalog listed in `armory.sources`).
    Catalog,
    /// A local repo on this machine (`local:<name>`).
    Local,
    /// A paired PC (`pc:<id>`).
    Pc,
    /// A folder or package file picked on this machine.
    File,
}

impl OriginKind {
    /// Of a catalog entry's source.
    pub fn of_source(source: &str, from_local_repo: bool) -> OriginKind {
        if from_local_repo || source.starts_with("local:") {
            OriginKind::Local
        } else if source.starts_with(super::pcsource::PC_SOURCE_PREFIX) {
            OriginKind::Pc
        } else {
            OriginKind::Catalog
        }
    }
    /// A source the app is released from (not built on this machine).
    pub fn is_release(self) -> bool {
        matches!(self, OriginKind::Catalog | OriginKind::Pc)
    }
}

/// `apps/<id>/armory.json` `origin` (and `release`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Origin {
    pub kind: OriginKind,
    /// The catalog url, `local:<repo>`, `pc:<id>`, or the picked path.
    pub source: String,
    pub version: String,
    /// `sha256-<hex>` of the package that was verified (the feed's sha256, checked on download); `None` when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<String>,
    /// The fingerprint of the publisher key it was verified with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

impl Origin {
    /// The local repo's name (`local:Dev` -> `Dev`).
    pub fn repo(&self) -> Option<&str> {
        (self.kind == OriginKind::Local).then(|| self.source.strip_prefix("local:").unwrap_or(&self.source))
    }
}

/// One developer source the person trusted (`<home>/armory-trust.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedSource {
    pub source: String,
    pub fingerprint: String,
    /// Unix seconds.
    pub since: u64,
}

/// TRUST-1: one app the person accepted from a source other than BattalionOS's own (`<home>/armory-trust.json` `apps`): app `id`
/// signed by the key of `fingerprint` (or [`super::trust::UNSIGNED`]). `source` is what the prompt named. `powers`: the privileged
/// permissions the prompt named and the person accepted for it ([`Armory::holds_privileged`] grants only these).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedApp {
    pub id: String,
    pub source: String,
    pub fingerprint: String,
    #[serde(default)]
    pub powers: Vec<String>,
    /// Unix seconds.
    pub since: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default)]
    sources: Vec<TrustedSource>,
    #[serde(default)]
    apps: Vec<AcceptedApp>,
}

/// A newer build a local repo offers for an installed app.
pub type LocalBuild = super::SourceOffer;

/// What the Details page shows about an installed app's origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginView {
    pub origin: Option<Origin>,
    /// Set when the origin is a local build and the release it replaced is still listed: "Back to release (<source> x.y.z)".
    pub release: Option<ReleaseOffer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseOffer {
    pub source: String,
    pub version: Option<String>,
    pub fingerprint: Option<String>,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Armory {
    fn trust_path(&self) -> PathBuf {
        self.paths.armory_trust_file()
    }

    /// The developer sources this device trusts.
    pub fn trusted_sources(&self) -> Vec<TrustedSource> {
        store::read_json::<TrustFile>(&self.trust_path()).ok().flatten().unwrap_or_default().sources
    }

    /// Is `source` trusted with the key of fingerprint `fp`? A repo whose key changed is not.
    pub fn is_trusted_source(&self, source: &str, fp: &str) -> bool {
        self.trusted_sources().iter().any(|t| t.source == source && t.fingerprint.eq_ignore_ascii_case(fp))
    }

    pub(crate) fn trust_source(&self, source: &str, fp: &str) -> Result<()> {
        let mut f = store::read_json::<TrustFile>(&self.trust_path()).ok().flatten().unwrap_or_default();
        f.sources.retain(|t| t.source != source);
        f.sources.push(TrustedSource { source: source.into(), fingerprint: fp.into(), since: now_secs() });
        store::write_json(&self.trust_path(), &f)?;
        Ok(())
    }

    /// TRUST-1: did the person accept app `id` signed by the key of `fp` (from a source other than BattalionOS's own)?
    pub fn accepted_source(&self, id: &str, fp: &str) -> bool {
        self.accepted_app(id, fp).is_some()
    }

    /// TRUST-1: the person's acceptance of app `id` under the key of `fp`, with the powers they accepted.
    pub fn accepted_app(&self, id: &str, fp: &str) -> Option<AcceptedApp> {
        store::read_json::<TrustFile>(&self.trust_path()).ok().flatten().unwrap_or_default().apps.into_iter().find(|a| a.id == id && a.fingerprint.eq_ignore_ascii_case(fp.trim()))
    }

    /// TRUST-1: remember that the person accepted app `id` from `source`, signed by the key of `fp`, with the privileged `powers`
    /// the prompt named (added to what they accepted before for it). The next install or update of that app under that key asks
    /// nothing unless it wants a power not accepted yet; another key asks again.
    pub fn accept_source(&self, id: &str, source: &str, fp: &str, powers: &[String]) -> Result<()> {
        use battalion_app_api::manifest::PRIVILEGED_PERMISSIONS;
        self.paths.app_dir(id)?;
        let fp = fp.trim();
        if fp.is_empty() {
            return Err(ArmoryError::WrongState("no key fingerprint to accept".into()));
        }
        let mut f = store::read_json::<TrustFile>(&self.trust_path()).ok().flatten().unwrap_or_default();
        let mut kept: Vec<String> = f.apps.iter().filter(|a| a.id == id && a.fingerprint.eq_ignore_ascii_case(fp)).flat_map(|a| a.powers.clone()).collect();
        for p in powers.iter().filter(|p| PRIVILEGED_PERMISSIONS.contains(&p.as_str())) {
            if !kept.contains(p) {
                kept.push(p.clone());
            }
        }
        f.apps.retain(|a| !(a.id == id && a.fingerprint.eq_ignore_ascii_case(fp)));
        f.apps.push(AcceptedApp { id: id.into(), source: source.into(), fingerprint: fp.into(), powers: kept, since: now_secs() });
        store::write_json(&self.trust_path(), &f)?;
        Ok(())
    }

    /// Stop trusting `source` (revocable: the next build from it asks again). `true` when it was trusted.
    pub fn untrust_source(&self, source: &str) -> Result<bool> {
        let mut f = store::read_json::<TrustFile>(&self.trust_path()).ok().flatten().unwrap_or_default();
        let before = f.sources.len();
        f.sources.retain(|t| t.source != source);
        if f.sources.len() == before {
            return Ok(false);
        }
        store::write_json(&self.trust_path(), &f)?;
        Ok(true)
    }

    /// The origin of a version `feed` offers from `entry`, verified with `plat`.
    pub(crate) fn origin_of(&self, entry: &CatalogEntry, feed: &Feed, plat: &FeedPlatform) -> Origin {
        origin_of_app(&entry.app, &entry.source, entry.from_local_repo, &feed.version, Some(plat))
    }

    /// The installed app's origin: the recorded one, else (an install from before APP-COMPAT-1) the listed entry signed by its
    /// pinned key, without integrity.
    pub(crate) fn current_origin(&self, id: &str, cur: &crate::state::Current, meta: &Meta) -> Option<Origin> {
        if let Some(o) = &meta.origin {
            return Some(o.clone());
        }
        if cur.public_key.trim().is_empty() {
            return None;
        }
        let e = self.find_pinned(id, &cur.public_key).ok()?;
        (e.app.public_key.trim() == cur.public_key.trim()).then(|| origin_of_app(&e.app, &e.source, e.from_local_repo, &cur.version, None))
    }

    /// PIN-FOLLOWS-SOURCE-1: the one-time fix-up of an app whose recorded origin and pinned key disagree (an app taken from
    /// another source whose key was never pinned: the source could never update it). The origin records the fingerprint of
    /// the key its version was verified with; when that is not the pinned key's and the origin's source still lists the app
    /// under a key with that fingerprint (and the pinned key does not rotate to it), that listed key signed the installed
    /// version, so it becomes the pin and the source's later versions are normal updates. Anything else is left alone (an
    /// unverifiable origin never moves a pin). Persisted best effort; `cur` comes back corrected either way.
    pub(crate) fn repaired_pin(&self, id: &str, mut cur: crate::state::Current, meta: Option<&Meta>) -> crate::state::Current {
        let pinned = cur.public_key.trim().to_string();
        let Some(o) = meta.and_then(|m| m.origin.as_ref()) else { return cur };
        let Some(fp) = o.fingerprint.as_deref() else { return cur };
        if pinned.is_empty() || !matches!(cur.state, crate::state::AppState::Stopped | crate::state::AppState::Running | crate::state::AppState::Installed) {
            return cur;
        }
        if key_fingerprint(&pinned).is_some_and(|p| p.eq_ignore_ascii_case(fp)) {
            return cur;
        }
        let Ok(entries) = self.entries_of(id) else { return cur };
        let Some(e) = entries.into_iter().find(|e| e.source == o.source && key_fingerprint(&e.app.public_key).is_some_and(|k| k.eq_ignore_ascii_case(fp))) else { return cur };
        if self.key_rotates_to(&pinned, &e.app) {
            return cur;
        }
        cur.public_key = e.app.public_key.trim().to_string();
        if let Ok(path) = self.paths.current_json(id) {
            let _ = store::write_json(&path, &cur);
        }
        cur
    }

    /// APP-COMPAT-1: the offered version's compatibility, refused before anything is downloaded.
    pub(crate) fn check_feed_compat(&self, id: &str, feed: &Feed) -> Result<()> {
        let c = feed.compat(&self.os_version, battalion_app_api::OS_APIS);
        match c.text() {
            Some(needs) => Err(ArmoryError::Incompatible { id: id.into(), needs }),
            None => Ok(()),
        }
    }

    /// The version string of this OS (what `engines.battalionos` is judged against).
    pub fn os_version_text(&self) -> String {
        let p = &self.os_version.parts;
        match &self.os_version.pre {
            Some(pre) => format!("{}.{}.{}-{pre}", p[0], p[1], p[2]),
            None => format!("{}.{}.{}", p[0], p[1], p[2]),
        }
    }

    /// The privileged permissions installed app `id` holds now (what an OS-owned app keeps across a move).
    pub(crate) fn held_privileged(&self, id: &str, cur: &crate::state::Current, meta: &Meta) -> Vec<String> {
        use battalion_app_api::manifest::PRIVILEGED_PERMISSIONS;
        if self.is_os_key(&cur.public_key) {
            return self.installed_manifest(id, &cur.version).map(|m| m.granted_permissions().into_iter().filter(|p| PRIVILEGED_PERMISSIONS.contains(&p.as_str())).collect()).unwrap_or_default();
        }
        if meta.os_owned {
            meta.kept_privileges.clone()
        } else {
            Vec::new()
        }
    }

    /// For each installed app, the newer builds every linked local repo offers (from `l`, a listing just read), compatible or
    /// not (`compat` says). The UI offers a compatible one as "Update x (local build: <repo>)".
    pub fn local_builds(&self, l: &Listing) -> std::collections::BTreeMap<String, Vec<LocalBuild>> {
        self.installed_offers(l)
            .into_iter()
            .map(|(id, o)| (id, o.into_iter().filter(|o| o.from_local_repo && o.newer).collect::<Vec<_>>()))
            .filter(|(_, o)| !o.is_empty())
            .collect()
    }

    /// The origin of installed app `id` and, when it runs a local build, the release to go back to (with what `l` offers).
    pub fn origin_view(&self, id: &str, l: &Listing) -> Option<OriginView> {
        let cur = self.load_current(id).ok()??;
        let meta = self.load_meta(id).unwrap_or(Meta::default_for("stable"));
        let origin = self.current_origin(id, &cur, &meta);
        let release = match (&origin, &meta.release) {
            (Some(o), Some(r)) if o.kind == OriginKind::Local => {
                let e = l.apps.iter().chain(&l.others).find(|e| e.app.id == id && e.source == r.source);
                e.map(|e| ReleaseOffer { source: r.source.clone(), version: self.offer(e, default_channel(&e.app)).version, fingerprint: key_fingerprint(&e.app.public_key) })
            }
            _ => None,
        };
        Some(OriginView { origin, release })
    }

    /// "Update x (local build: <repo>)": install the newer version local repo `source` offers for installed app `id`, in place,
    /// data kept. A build signed by the app's own key is a plain update. Under another key the repo must be trusted as a developer
    /// source: the first time (no trust yet) the answer is `NeedsConfirm(TrustsSource)` with that key's fingerprint and nothing
    /// changes; called again with that `fingerprint`, the repo is trusted from then on. Incompatible builds are refused before any
    /// download. The origin becomes the repo; the release it replaced is kept for [`Armory::back_to_release`].
    pub fn update_from(&self, id: &str, source: &str, fingerprint: Option<&str>, opts: &UpdateOptions) -> Result<Updated> {
        self.paths.app_dir(id)?;
        let _lock = self.lock_app(id)?;
        let cur = self.load_current(id)?.ok_or_else(|| ArmoryError::NotInstalled(id.into()))?;
        let entry = self.entries_of(id)?.into_iter().find(|e| e.source == source).ok_or_else(|| ArmoryError::NotInCatalog(format!("{id} (from {source})")))?;
        if !entry.from_local_repo {
            return Err(ArmoryError::LocalRepo(format!("{source} is not a local repo; a release updates with Update, another publisher with Switch source")));
        }
        // Judged before the person is asked anything: an incompatible build is never offered.
        let (feed, _) = self.feed(&entry.app, default_channel(&entry.app))?;
        self.check_feed_compat(id, &feed)?;
        let key = entry.app.public_key.trim().to_string();
        let fp = key_fingerprint(&key).ok_or_else(|| ArmoryError::BadSignature(format!("{source} lists '{id}' with a publisher key that is not a key")))?;
        let same_key = key == cur.public_key.trim();
        let confirmed = fingerprint.is_some_and(|f| f.trim().eq_ignore_ascii_case(&fp));
        if !same_key && !self.is_trusted_source(source, &fp) && !confirmed {
            let meta = self.load_meta(id).unwrap_or(Meta::default_for("stable"));
            let keeps = if meta.os_owned || self.is_os_key(&cur.public_key) { self.held_privileged(id, &cur, &meta) } else { Vec::new() };
            return Err(ArmoryError::NeedsConfirm(Confirm::TrustsSource { id: id.into(), source: source.into(), fingerprint: fp, keeps }));
        }
        let r = self.move_to(id, cur, entry, Move::LocalUpdate, opts)?;
        if !same_key && !self.is_trusted_source(source, &fp) {
            self.trust_source(source, &fp)?;
        }
        Ok(r)
    }

    /// "Back to release": install the version the release source (the remote origin a local build replaced) offers, in place,
    /// data kept, under that release's key again (it was the app's key before, so no confirm; a release key that changed since
    /// is a switch, which asks). Newer or older both go.
    pub fn back_to_release(&self, id: &str, opts: &UpdateOptions) -> Result<Updated> {
        self.paths.app_dir(id)?;
        let _lock = self.lock_app(id)?;
        let cur = self.load_current(id)?.ok_or_else(|| ArmoryError::NotInstalled(id.into()))?;
        let meta = self.load_meta(id).unwrap_or(Meta::default_for("stable"));
        let release = meta.release.clone().ok_or_else(|| ArmoryError::WrongState(format!("'{id}' runs its release already; there is no local build to leave")))?;
        let entry = self.entries_of(id)?.into_iter().find(|e| e.source == release.source).ok_or_else(|| ArmoryError::NotInCatalog(format!("{id} (from {})", release.source)))?;
        let fp = key_fingerprint(&entry.app.public_key);
        if release.fingerprint.is_some() && fp != release.fingerprint {
            return Err(ArmoryError::NeedsConfirm(Confirm::ReplacesPublisher { id: id.into(), source: release.source.clone(), fingerprint: fp.unwrap_or_default() }));
        }
        self.move_to(id, cur, entry, Move::Back, opts)
    }
}

pub(crate) fn origin_of_app(app: &CatalogApp, source: &str, from_local_repo: bool, version: &str, plat: Option<&FeedPlatform>) -> Origin {
    Origin {
        kind: OriginKind::of_source(source, from_local_repo),
        source: source.to_string(),
        version: version.to_string(),
        integrity: plat.map(|p| format!("sha256-{}", p.sha256.to_ascii_lowercase())),
        fingerprint: key_fingerprint(&app.public_key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_names_its_kind() {
        assert_eq!(OriginKind::of_source("local:Dev", true), OriginKind::Local);
        assert_eq!(OriginKind::of_source("pc:abc", false), OriginKind::Pc);
        assert_eq!(OriginKind::of_source("https://raw.githubusercontent.com/o/r/main/catalog.json", false), OriginKind::Catalog);
        assert!(OriginKind::Catalog.is_release() && OriginKind::Pc.is_release() && !OriginKind::Local.is_release());
        let o = Origin { kind: OriginKind::Local, source: "local:Dev".into(), version: "1.0.0".into(), integrity: None, fingerprint: None };
        assert_eq!(o.repo(), Some("Dev"));
    }
}
