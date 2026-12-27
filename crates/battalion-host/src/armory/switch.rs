// SPDX-License-Identifier: MPL-2.0
//! KEY-MISMATCH-UPDATE-1: one app, several sources, several publishers.
//!
//! ```text
//! entries of id  ──  same key as pinned  ──>  "Update X"       (update(): the pinned key, as always)
//!                └─  another key         ──>  "Test version X from <source>" / "Switch source"
//!                                             switch_source(id, source, fingerprint): confirm, re-pin, data kept
//! ```
//! An update only ever comes from a source signed by the key pinned at install. A version under another key is offered as an
//! explicit switch: the person sees that key's fingerprint and agrees that it replaces the app's publisher; the switch hands
//! that fingerprint back, so a key that changed in between is refused. The app's state is kept. Switching back to the release
//! source is the same call. Local repos have no channels: the entry's default channel is used, the channel picker is not.

use super::install::schema_of;
use super::update::{ApplyOptions, KeyPolicy};
use super::*;

/// The channel an entry is offered on when none is chosen: `stable`, else its first one (a local repo's prerelease-only app).
pub fn default_channel(app: &battalion_app_api::CatalogApp) -> &str {
    if app.channels.contains_key("stable") { "stable" } else { app.channels.keys().next().map(String::as_str).unwrap_or("stable") }
}

/// One source's offer for an installed app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceOffer {
    pub source: String,
    pub from_local_repo: bool,
    pub channel: String,
    /// The version its feed offers; `None` when the feed cannot be read.
    pub version: Option<String>,
    /// Newer than the installed version.
    pub newer: bool,
    /// Signed by the key pinned at install (an update source); `false` = a switch to another publisher.
    pub same_key: bool,
    /// The fingerprint of the source's publisher key ([`key_fingerprint`]), for the confirm.
    pub fingerprint: Option<String>,
    /// Set when this device cannot install it: the reason in words.
    pub unavailable: Option<String>,
    /// APP-COMPAT-1: the offered version judged against this OS (`None` when its feed cannot be read).
    pub compat: Option<battalion_app_api::Compat>,
    /// APP-COMPAT-1: the same key, or a developer source this device trusts with this key: it applies with no confirm.
    pub trusted: bool,
}

/// APP-COMPAT-1: why an installed app moves to another source's version ([`Armory::move_to`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Move {
    /// KEY-MISMATCH-UPDATE-1: an explicit switch (newer or older), confirmed by key fingerprint.
    Switch,
    /// A newer local build (newer only).
    LocalUpdate,
    /// Back to the release a local build replaced (newer or older).
    Back,
}

impl Armory {
    /// The entry an installed app updates from (signed by its pinned key), or the listed one when no source carries that key.
    pub fn update_entry(&self, id: &str) -> Result<CatalogEntry> {
        let cur = self.load_current(id)?.ok_or_else(|| ArmoryError::NotInstalled(id.into()))?;
        self.find_pinned(id, &cur.public_key)
    }

    /// Every source's offer for installed app `id` (reads each entry's feed; the cache when offline).
    pub fn source_offers(&self, id: &str) -> Result<Vec<SourceOffer>> {
        let cur = self.load_current(id)?.ok_or_else(|| ArmoryError::NotInstalled(id.into()))?;
        Ok(self.entries_of(id)?.iter().map(|e| self.source_offer(e, &cur.version, &cur.public_key)).collect())
    }

    /// For each installed app, every source's offer in `l` (a listing just read), the listed entry and the shadowed ones. Each
    /// entry's feed is read, so the pinned publisher's offer is cached (and the app's `available` is right) even when another
    /// source's entry is the listed one. An offer with `same_key` false is never an update: the shell offers it as a switch.
    /// Apps with no key pinned, or not listed, are absent.
    pub fn installed_offers(&self, l: &Listing) -> std::collections::BTreeMap<String, Vec<SourceOffer>> {
        let mut out = std::collections::BTreeMap::new();
        for app in self.installed().unwrap_or_default() {
            let Ok(Some(cur)) = self.load_current(&app.id) else { continue };
            if cur.public_key.trim().is_empty() {
                continue;
            }
            let offers: Vec<SourceOffer> = l.apps.iter().chain(&l.others).filter(|e| e.app.id == app.id).map(|e| self.source_offer(e, &cur.version, &cur.public_key)).collect();
            if !offers.is_empty() {
                out.insert(app.id, offers);
            }
        }
        out
    }

    fn source_offer(&self, e: &CatalogEntry, installed: &str, pinned: &str) -> SourceOffer {
        let channel = default_channel(&e.app).to_string();
        let (o, compat) = self.offer_full(e, &channel);
        let newer = match (o.version.as_deref().and_then(Version::parse), Version::parse(installed)) {
            (Some(n), Some(i)) => n > i,
            _ => false,
        };
        let same_key = e.app.public_key.trim() == pinned.trim();
        let fingerprint = key_fingerprint(&e.app.public_key);
        let trusted = same_key || fingerprint.as_deref().is_some_and(|fp| self.is_trusted_source(&e.source, fp));
        SourceOffer { source: e.source.clone(), from_local_repo: e.from_local_repo, channel, version: o.version, newer, same_key, fingerprint, unavailable: o.unavailable, compat, trusted }
    }

    /// Install the version `source` offers for installed app `id` in place of the installed one, and pin that source's key.
    /// `fingerprint` is the key fingerprint the person confirmed: another one (or none) answers `NeedsConfirm` with the real
    /// one and changes nothing. APP-COMPAT-1: a developer source this device trusts with that key, and the release the app had
    /// before a local build, need no confirm. Newer or older both go (switching back to the release is this call), the same
    /// version does not. A version whose state schema is below the installed one is refused (the older app may not read newer
    /// state). The app's state folder is kept. A failed start rolls back to the installed version under its old key and channel.
    pub fn switch_source(&self, id: &str, source: &str, fingerprint: &str, opts: &UpdateOptions) -> Result<Updated> {
        self.paths.app_dir(id)?;
        let _lock = self.lock_app(id)?;
        let cur = self.load_current(id)?.ok_or_else(|| ArmoryError::NotInstalled(id.into()))?;
        let entry = self.entries_of(id)?.into_iter().find(|e| e.source == source).ok_or_else(|| ArmoryError::NotInCatalog(format!("{id} (from {source})")))?;
        let key = entry.app.public_key.trim().to_string();
        let fp = key_fingerprint(&key).ok_or_else(|| ArmoryError::BadSignature(format!("{source} lists '{id}' with a publisher key that is not a key")))?;
        let release_fp = self.load_meta(id).and_then(|m| m.release).filter(|r| r.source == source).and_then(|r| r.fingerprint);
        let known = self.is_trusted_source(source, &fp) || release_fp.is_some_and(|r| r.eq_ignore_ascii_case(&fp));
        if !known && !fingerprint.trim().eq_ignore_ascii_case(&fp) {
            return Err(ArmoryError::NeedsConfirm(Confirm::ReplacesPublisher { id: id.into(), source: source.into(), fingerprint: fp }));
        }
        self.move_to(id, cur, entry, Move::Switch, opts)
    }

    /// APP-COMPAT-1: the one sequence that puts another source's version of installed app `id` in place (switch, local build,
    /// back to release). The caller holds the app's lock and has settled the key question. The offered version must be
    /// compatible (checked before any download); its key replaces the pinned one; the origin follows the source, and moving
    /// from a release to a local build keeps that release for "Back to release". An OS-owned app keeps the privileged
    /// permissions it holds (same app id, a key the person accepted). The app's state folder is kept.
    pub(crate) fn move_to(&self, id: &str, cur: crate::state::Current, entry: CatalogEntry, why: Move, opts: &UpdateOptions) -> Result<Updated> {
        let key = entry.app.public_key.trim().to_string();
        let channel = default_channel(&entry.app).to_string();
        let (feed, _stale) = self.feed(&entry.app, &channel)?;
        self.check_feed_compat(id, &feed)?;
        let new = feed.version.clone();
        let source = entry.source.clone();
        if new == cur.version {
            return Err(ArmoryError::UpToDate(format!("{new}; {source} offers the same version, a switch needs another one")));
        }
        if why == Move::LocalUpdate && !matches!((Version::parse(&new), Version::parse(&cur.version)), (Some(n), Some(o)) if n > o) {
            return Err(ArmoryError::UpToDate(cur.version.clone()));
        }
        let plat = self.plan(&entry.app, &feed)?;
        let old_meta = self.load_meta(id).unwrap_or(Meta::default_for(&channel));
        let os_owned = old_meta.os_owned || self.is_os_key(&cur.public_key);
        let carry = if os_owned && !self.is_os_key(&key) { self.held_privileged(id, &cur, &old_meta) } else { Vec::new() };
        let origin = self.origin_of(&entry, &feed, &plat);
        let release = if origin.kind.is_release() {
            None
        } else {
            old_meta.release.clone().or_else(|| self.current_origin(id, &cur, &old_meta).filter(|o| o.kind.is_release()))
        };
        let meta = Meta { channel: channel.clone(), pending_update: None, origin: Some(origin), release, os_owned, kept_privileges: carry.clone(), ..old_meta.clone() };
        let aopts = ApplyOptions {
            require_newer: why == Move::LocalUpdate,
            key_policy: KeyPolicy::Replace,
            wait_ready: self.settings.check_busy && !opts.force,
            allow_failed: true,
            verb: match why {
                Move::Switch => "switch its source",
                Move::LocalUpdate => "update",
                Move::Back => "go back to the release",
            },
            update: opts.clone(),
        };
        let (old_version, old_key) = (cur.version.clone(), cur.public_key.clone());
        let have_schema = old_meta.state_schema;
        let op = if why == Move::LocalUpdate { "update" } else { "switch" };
        let r = self.apply_version(id, cur, key.clone(), &new, meta, &aopts, &mut |j, tx, vdir| {
            // Always fetched afresh: a folder of that version on disk may hold the other publisher's build.
            let (dir, manifest) = self.fetch_and_check(&entry.app, &feed, &plat, &key, None, op, &carry, &mut |s| self.step(j, tx, s))?;
            let schema = schema_of(&manifest);
            if schema < have_schema {
                let _ = remove_tree(&dir);
                return Err(ArmoryError::SchemaBump { from: have_schema, to: schema });
            }
            let placed = (|| -> Result<()> {
                self.step(j, tx, "place")?;
                remove_tree(vdir)?;
                std::fs::rename(&dir, vdir)?;
                Ok(())
            })();
            if let Err(e) = placed {
                let _ = remove_tree(&dir);
                return Err(e);
            }
            Ok(manifest)
        });
        if r.is_err() {
            // Still on the installed version: it keeps its publisher, channel, origin and permissions.
            if let Ok(Some(mut c)) = self.load_current(id) {
                if c.version == old_version {
                    c.public_key = old_key;
                    let _ = store::write_json(&self.paths.current_json(id)?, &c);
                    let _ = store::write_json(&meta_path(&self.paths, id)?, &old_meta);
                }
            }
        }
        r
    }
}
