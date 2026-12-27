// SPDX-License-Identifier: MPL-2.0
//! ARMORY-LOCAL-2: install an app from a folder or a package file on this machine ("Install from folder…").
//!
//! ```text
//! pick    a .bosapp file | a folder with app.json (an unpacked app) | a folder holding a .bosapp for this platform
//!         (also in its out/ or dist/: the template project's folder works, its package script writes out/) | else the
//!         project's dist-app/ (the template's built, unpacked app)
//! check   size cap -> signature when a .minisig is beside it (a bad one is refused) -> unpack (same limits)
//!         -> manifest (same checks as a catalog install) -> pages-only check where it applies
//! ask     unsigned, or signed with a key this OS does not already trust: NeedsConfirm(Unsigned) until confirmed
//!         installed from a catalog: NeedsConfirm(ReplacesCatalog) until confirmed
//! place   new app: like a catalog install (journaled, init).  Installed: a newer version goes through the
//!         update switch (stop, switch, start, rolled back when it never gets ready); the same version is replaced
//! ```
//!
//! Trusted key: this device's local key, or the key the catalog lists for that app id. A key that ships in the
//! same folder as the package proves only that the files match each other, so it counts as unsigned.
//! What was installed this way is remembered in `apps/<id>/local.json`; the Armory marks such an app "Local".

use super::update::ApplyOptions;
use super::*;
use crate::journal::Journal;
use crate::state::{AppState, Current};
use crate::supervisor::platform_key;
use battalion_app_api::Manifest;

/// How a folder package is signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Signing {
    /// Verified with this device's local key or the catalog's key for the app.
    Trusted,
    /// Verified, but with a key only the folder vouches for (a throwaway key).
    OwnKey,
    /// No signature.
    Unsigned,
}

/// What an install from a folder needs the person to agree to first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    /// The package is unsigned or signed with a key this OS does not trust.
    Unsigned { id: String, version: String, signing: Signing },
    /// The app is installed from a catalog; the local one would replace it.
    ReplacesCatalog { id: String, installed: String },
    /// KEY-MISMATCH-UPDATE-1: a switch to another source replaces the app's publisher key with the one of this fingerprint.
    ReplacesPublisher { id: String, source: String, fingerprint: String },
    /// APP-COMPAT-1: the first update from a local repo whose key is not the app's: trust that repo (this fingerprint) as a
    /// developer source, once. Later builds from it apply like any update. `keeps`: the privileged permissions the app keeps.
    TrustsSource { id: String, source: String, fingerprint: String, keeps: Vec<String> },
    /// TRUST-1: the app is not signed by BattalionOS's own key (another repo or key, or none): accept it from that source. `source`
    /// is empty when the caller fills it in ([`ArmoryError::from_source`]); `fingerprint` is the key's, or
    /// [`super::trust::UNSIGNED`]. `powers`: the privileged permissions it asks for, named in plain words in the prompt; accepting
    /// grants exactly these to that app under that key.
    DifferentSource { id: String, source: String, fingerprint: String, powers: Vec<String> },
}

impl std::fmt::Display for Confirm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Confirm::Unsigned { id, version, signing: Signing::OwnKey } => write!(f, "unsigned local app: '{id}' {version} is signed with a key this OS does not know; install it only if you built it"),
            Confirm::Unsigned { id, version, .. } => write!(f, "unsigned local app: '{id}' {version} has no signature; install it only if you built it"),
            Confirm::ReplacesCatalog { id, installed } => write!(f, "'{id}' {installed} is installed from the catalog; installing the local one replaces it"),
            Confirm::ReplacesPublisher { id, source, fingerprint } => write!(f, "'{id}' from {source} is signed by another publisher (key {fingerprint}); switching replaces the installed app's publisher, confirm that fingerprint"),
            Confirm::TrustsSource { id, source, fingerprint, keeps } if keeps.is_empty() => write!(f, "'{id}' from {source} is a local build signed by key {fingerprint}; trust {source} as a developer source on this device (asked once), then its builds update like any update"),
            Confirm::TrustsSource { id, source, fingerprint, keeps } => write!(f, "'{id}' from {source} is a local build signed by key {fingerprint}; trust {source} as a developer source on this device (asked once). The app keeps its {} permission", keeps.join(", ")),
            Confirm::DifferentSource { id, source, fingerprint, powers } => {
                let key = if fingerprint == super::trust::UNSIGNED { "unsigned".to_string() } else { format!("key {fingerprint}") };
                let from = if source.is_empty() { key } else { format!("{source}, {key}") };
                match super::trust::powers_text(powers) {
                    Some(wants) => write!(f, "'{id}' comes from a different source ({from}) and wants to {wants}. Accept?"),
                    None => write!(f, "'{id}' comes from a different source ({from}). Accept it?"),
                }
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FolderOptions {
    /// The person agreed to install an unsigned (or own-key) local app.
    pub allow_unsigned: bool,
    /// The person agreed to replace an app installed from a catalog.
    pub replace_catalog: bool,
}

/// `apps/<id>/local.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalInstall {
    /// The folder or file it was installed from (picked again by "Reinstall from folder").
    pub path: String,
    pub signing: Signing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderInstalled {
    pub id: String,
    pub version: String,
    /// The version it replaced, when it was installed already.
    pub from: Option<String>,
    pub signing: Signing,
}

fn local_path(paths: &Paths, id: &str) -> Result<PathBuf> {
    Ok(paths.app_dir(id)?.join(super::remove::LOCAL_MARKER))
}

/// The package a picked path names, and what signs it. `zipped` = made from an unpacked folder (a staging file).
pub(super) struct Picked {
    pub(super) package: PathBuf,
    pub(super) signature: Option<String>,
    pub(super) key: Option<String>,
    pub(super) zipped: bool,
}

/// What a picked package's signature needs (REF-PICK-1). `Strict`: a signature with no key beside it is refused (a
/// folder install). `Optional`: it is skipped (a personal app, which the OS signs again with its own key).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum KeyRule {
    Strict,
    Optional,
}

/// A picked package that passed [`Armory::check_picked`]: unpacked in `dir`, its manifest, and the key that verified it.
pub(super) struct Checked {
    pub(super) dir: PathBuf,
    pub(super) manifest: Manifest,
    pub(super) key: Option<String>,
}

impl Armory {
    /// The `local.json` of an installed app, when it came from a folder.
    pub fn local_install(&self, id: &str) -> Option<LocalInstall> {
        store::read_json(&local_path(&self.paths, id).ok()?).ok().flatten()
    }

    /// Install (or reinstall) the app at `path`. Returns `Err(NeedsConfirm)` when the person has to agree first;
    /// call again with that option set.
    pub fn install_from_path(&self, path: &Path, opts: &FolderOptions) -> Result<FolderInstalled> {
        let picked = self.pick(path)?;
        let r = self.install_picked(path, &picked, opts);
        if picked.zipped {
            let _ = std::fs::remove_file(&picked.package);
        }
        r
    }

    fn pick(&self, path: &Path) -> Result<Picked> {
        self.pick_to(path, &self.paths.staging().join(format!("local-{}.zip", std::process::id())))
    }

    /// [`Self::pick`], zipping an unpacked folder into `zip` (PERSONAL-APPS-1 keeps its own staging file).
    pub(super) fn pick_to(&self, path: &Path, zip: &Path) -> Result<Picked> {
        let bad = |m: String| ArmoryError::Io(m);
        if path.is_file() {
            return Ok(self.picked_file(path, path.parent().unwrap_or(path)));
        }
        if !path.is_dir() {
            return Err(bad(format!("{} is not a folder or a package file", path.display())));
        }
        let unpacked = |dir: &Path| -> Result<Picked> {
            self.zip_folder(dir, zip)?;
            Ok(Picked { package: zip.to_path_buf(), signature: None, key: None, zipped: true })
        };
        if path.join("app.json").is_file() {
            return unpacked(path);
        }
        for dir in [path.to_path_buf(), path.join("out"), path.join("dist")] {
            let plat = platform_key();
            let mut found: Vec<PathBuf> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "bosapp"))
                .collect();
            // A packer names one file per platform; prefer this platform's, then any single one.
            let mine: Vec<PathBuf> = found.iter().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().contains(&plat))).cloned().collect();
            if !mine.is_empty() {
                found = mine;
            }
            found.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
            if let Some(p) = found.pop() {
                return Ok(self.picked_file(&p, &dir));
            }
        }
        if path.join("dist-app").join("app.json").is_file() {
            return unpacked(&path.join("dist-app"));
        }
        Err(bad(format!("no app found in {}: pick a folder with app.json, a folder holding a .bosapp package, or the .bosapp file", path.display())))
    }

    fn picked_file(&self, file: &Path, dir: &Path) -> Picked {
        let mut sig_path = file.as_os_str().to_owned();
        sig_path.push(".minisig");
        let signature = std::fs::read_to_string(PathBuf::from(sig_path)).ok();
        // The key a packer writes beside the package: public.key, or catalog-entry.json's publicKey.
        let key = std::fs::read_to_string(dir.join("public.key")).ok().or_else(|| {
            let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("catalog-entry.json")).ok()?).ok()?;
            v.get("publicKey")?.as_str().map(str::to_string)
        });
        Picked { package: file.to_path_buf(), signature, key, zipped: false }
    }

    /// Zip an unpacked app folder (no links, the entry and size limits apply). BOS-SDK-LIGHT-1: the one writer of
    /// [`super::pack`], the one `bos-pack` uses.
    pub(super) fn zip_folder(&self, dir: &Path, dest: &Path) -> Result<()> {
        std::fs::create_dir_all(self.paths.staging())?;
        let files = super::pack::app_files(dir, None, self.settings.max_entries, self.settings.max_package_bytes)?;
        super::pack::write_zip(&files, dest, 0)
    }

    fn install_picked(&self, path: &Path, picked: &Picked, opts: &FolderOptions) -> Result<FolderInstalled> {
        let dir = self.paths.staging().join(format!("local-{}.dir", std::process::id()));
        let _ = remove_tree(&dir);
        let checked = match self.check_picked(picked, KeyRule::Strict, &dir) {
            Ok(c) => c,
            Err(e) => {
                let _ = remove_tree(&dir);
                return Err(e.from_source(&path.display().to_string()));
            }
        };
        let r = self.place_local(path, &checked.dir, &checked.manifest, checked.key, opts);
        let _ = remove_tree(&dir);
        r
    }

    /// The one check of a picked package (REF-PICK-1): size cap first, then the signature by `rule`, then the unpack into
    /// `dir` and the manifest (id, contract, pages-only). The caller owns `dir` and removes it on an error.
    pub(super) fn check_picked(&self, picked: &Picked, rule: KeyRule, dir: &Path) -> Result<Checked> {
        let size = std::fs::metadata(&picked.package)?.len();
        if size > self.settings.max_package_bytes {
            return Err(ArmoryError::TooLarge { what: "package", limit: self.settings.max_package_bytes });
        }
        // A signature that is there must hold, whatever the key.
        let key = match (&picked.signature, &picked.key) {
            (Some(sig), Some(key)) => {
                // PQ-SIG-1: a folder package carries the minisign signature only; a key with a pinned post-quantum key
                // refuses it as a downgrade.
                self.verify_signature(&picked.package, &sig::PackageSigs { signature: sig, ..Default::default() }, key)?;
                // A whole .pub file holds a comment line; the key is its base64 line (what catalogs and pins carry).
                let line = localrepo::device_key_line(key).unwrap_or_else(|| key.trim().to_string());
                Some(line)
            }
            (Some(_), None) if rule == KeyRule::Strict => {
                return Err(ArmoryError::BadSignature("the package has a signature but no public.key or catalog-entry.json beside it".into()))
            }
            _ => None,
        };
        self.check_unpacked(&picked.package, key, dir)
    }

    /// The rest of [`Armory::check_picked`], for a package whose signature was checked (`key`: the key it verified with): unpack
    /// into `dir`, the manifest, the privileged gate.
    pub(super) fn check_unpacked(&self, package: &Path, key: Option<String>, dir: &Path) -> Result<Checked> {
        let size = std::fs::metadata(package)?.len();
        if size > self.settings.max_package_bytes {
            return Err(ArmoryError::TooLarge { what: "package", limit: self.settings.max_package_bytes });
        }
        self.unpack(package, dir)?;
        let text = std::fs::read_to_string(dir.join("app.json")).map_err(|e| ArmoryError::Manifest(format!("app.json: {e}")))?;
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| ArmoryError::Manifest(e.to_string()))?;
        let (id, version) = (v.get("id").and_then(|x| x.as_str()).unwrap_or(""), v.get("version").and_then(|x| x.as_str()).unwrap_or(""));
        self.paths.app_dir(id)?;
        let manifest = self.check_manifest(dir, id, version)?;
        self.check_privileged(&manifest, key.as_deref(), &[])?;
        if self.settings.pages_only {
            package::pages_only_check(dir, &manifest)?;
        }
        Ok(Checked { dir: dir.to_path_buf(), manifest, key })
    }

    fn place_local(&self, path: &Path, dir: &Path, m: &Manifest, key: Option<String>, opts: &FolderOptions) -> Result<FolderInstalled> {
        let id = m.id.as_str();
        let trusted = key.as_deref().map(str::trim).is_some_and(|k| {
            localrepo::device_key(&self.paths).as_deref().map(str::trim) == Some(k) || self.catalog().ok().and_then(|l| l.apps.into_iter().find(|e| e.app.id == id)).is_some_and(|e| e.app.public_key.trim() == k)
        });
        let signing = match (&key, trusted) {
            (Some(_), true) => Signing::Trusted,
            (Some(_), false) => Signing::OwnKey,
            (None, _) => Signing::Unsigned,
        };
        if signing != Signing::Trusted && !opts.allow_unsigned {
            return Err(ArmoryError::NeedsConfirm(Confirm::Unsigned { id: id.into(), version: m.version.clone(), signing }));
        }
        let lock = self.lock_app(id)?;
        let cur = self.load_current(id)?;
        if let Some(c) = &cur {
            if self.local_install(id).is_none() && !opts.replace_catalog {
                return Err(ArmoryError::NeedsConfirm(Confirm::ReplacesCatalog { id: id.into(), installed: c.version.clone() }));
            }
        }
        let local = LocalInstall { path: path.display().to_string(), signing };
        let r = match cur {
            None => self.local_fresh(dir, m, key.unwrap_or_default(), LOCAL_CHANNEL),
            Some(c) => self.local_replace(dir, m, c, key.unwrap_or_default(), LOCAL_CHANNEL),
        };
        let r = r.and_then(|from| {
            store::write_json(&local_path(&self.paths, id)?, &local)?;
            Ok(FolderInstalled { id: id.into(), version: m.version.clone(), from, signing })
        });
        drop(lock);
        if r.is_err() {
            self.tidy_empty_app_dir(id);
        }
        r
    }

    /// A new app: the catalog install's place and init (`place_new`), journaled, undone on failure, with the same
    /// crash points (REF-NEW-2).
    /// BOS-ARMORY-APP-1: `channel` is [`LOCAL_CHANNEL`] for a folder, the catalog channel for a bundled copy.
    pub(super) fn local_fresh(&self, dir: &Path, m: &Manifest, key: String, channel: &str) -> Result<Option<String>> {
        let id = m.id.as_str();
        let (j, tx): (Journal, u64) = self.begin_tx(id, "install", &m.version)?;
        let r = (|| -> Result<()> {
            let cur_path = self.paths.current_json(id)?;
            let mut cur = Current { version: m.version.clone(), previous: None, state: AppState::Absent, public_key: key, owner: None };
            // Downloaded and verified already (the picked file was checked before this): same states as a catalog install.
            cur.transition(&cur_path, AppState::Downloading)?;
            cur.transition(&cur_path, AppState::Verifying)?;
            self.place_new(&j, tx, &mut cur, dir, m, channel, install::Place::Copy)
        })();
        self.end_new(&j, tx, id, &m.version, r).map(|()| None)
    }

    /// Installed already: a different version goes through the update switch (rollback keeps working); the same
    /// version is replaced in place.
    pub(super) fn local_replace(&self, dir: &Path, m: &Manifest, cur: Current, key: String, channel: &str) -> Result<Option<String>> {
        let id = m.id.as_str();
        if !matches!(cur.state, AppState::Stopped | AppState::Running | AppState::Installed | AppState::Failed(_)) {
            return Err(ArmoryError::WrongState(format!("app '{id}' is {}; it must be stopped or running to reinstall", cur.state.name())));
        }
        let cur_path = self.paths.current_json(id)?;
        let old = cur.version.clone();
        let was_running = cur.state == AppState::Running;
        let meta = self.load_meta(id).unwrap_or(Meta::default_for(channel));
        let meta = Meta { channel: channel.into(), ..meta };
        if old == m.version {
            let (j, tx) = self.begin_tx(id, "update", &format!("{old}|{}", m.version))?;
            // REF-SAME-1: the live version folder is never written into. The new files go to `<v>.reinstall` first, then
            // one rename swap replaces the live folder; recovery finishes or drops a swap a crash cut short.
            let (staged, replaced) = reinstall_dirs(&self.paths, id, &old)?;
            let r = (|| -> Result<()> {
                self.step(&j, tx, "place")?;
                remove_tree(&staged)?;
                copy_tree(dir, &staged)?;
                self.step(&j, tx, "stop")?;
                if was_running {
                    self.sup.stop(id).map_err(|e| ArmoryError::WrongState(format!("could not stop the app: {e}")))?;
                }
                self.step(&j, tx, "switch")?;
                swap_in(&self.paths.version_dir(id, &old)?, &staged, &replaced, |n| self.point(n))?;
                let c = self.load_current(id)?.unwrap_or(cur.clone());
                store::write_json(&cur_path, &Current { public_key: key.clone(), state: AppState::Stopped, ..c })?;
                store::write_json(&meta_path(&self.paths, id)?, &Meta { state_schema: install::schema_of(m), ..meta.clone() })?;
                if was_running {
                    self.step(&j, tx, "start")?;
                    self.sup.start(id).map_err(|e| ArmoryError::UpdateFailed { reason: e.to_string(), rolled_back: false })?;
                }
                Ok(())
            })();
            let _ = remove_tree(&staged);
            return match r {
                Ok(()) => {
                    j.commit(tx)?;
                    Ok(Some(old))
                }
                Err(e) => {
                    let _ = j.abort(tx, &e.to_string());
                    Err(e)
                }
            };
        }
        // REF-UPD-2: a different version goes through the one update sequence, with today's folder rules.
        let u = self.apply_version(id, cur, key, &m.version, meta, &ApplyOptions::folder(), &mut |j, tx, vdir| {
            let placed = (|| -> Result<()> {
                self.step(j, tx, "place")?;
                remove_tree(vdir)?;
                copy_tree(dir, vdir)
            })();
            if let Err(e) = placed {
                let _ = remove_tree(vdir);
                return Err(e);
            }
            Ok(m.clone())
        })?;
        Ok(Some(u.from))
    }
}

/// REF-SAME-1: a same-version reinstall's folders next to the live `<v>`: the new files (`<v>.reinstall`) and the old ones
/// during the swap (`<v>.replaced`). Neither name parses as a version, so pruning and the version list skip them.
pub(crate) fn reinstall_dirs(paths: &Paths, id: &str, version: &str) -> Result<(PathBuf, PathBuf)> {
    let app = paths.app_dir(id)?;
    Ok((app.join(format!("{version}.reinstall")), app.join(format!("{version}.replaced"))))
}

/// REF-SAME-1: the swap: live -> `replaced`, `staged` -> live, `replaced` deleted. Each step is one rename, so a crash leaves
/// either the old live folder, or no live folder with a whole `staged` (recovery moves it in), or the new live folder.
pub(crate) fn swap_in(live: &Path, staged: &Path, replaced: &Path, point: impl Fn(&str)) -> Result<()> {
    remove_tree(replaced)?;
    if live.exists() {
        std::fs::rename(live, replaced)?;
    }
    point("swap");
    std::fs::rename(staged, live)?;
    let _ = remove_tree(replaced);
    Ok(())
}

/// REF-SAME-1, recovery: settles a same-version reinstall a crash cut short. A live folder without `app.json` is replaced
/// by a whole `<v>.reinstall` (the swap is finished: "committed") or a whole `<v>.replaced` (put back: "undone"); the
/// spare folders go. Answers `None` when there was nothing to finish (the live folder is whole).
pub(crate) fn settle_reinstall(paths: &Paths, id: &str, version: &str) -> Result<Option<&'static str>> {
    let live = paths.version_dir(id, version)?;
    let (staged, replaced) = reinstall_dirs(paths, id, version)?;
    let whole = |d: &Path| d.join("app.json").is_file();
    let out = if whole(&live) {
        None
    } else if whole(&staged) {
        remove_tree(&live)?;
        std::fs::rename(&staged, &live)?;
        Some("committed")
    } else if whole(&replaced) {
        remove_tree(&live)?;
        std::fs::rename(&replaced, &live)?;
        Some("undone")
    } else {
        None
    };
    let _ = remove_tree(&staged);
    let _ = remove_tree(&replaced);
    Ok(out)
}

/// The channel name an app installed from a folder carries (no catalog feed has it, so a catalog update never
/// replaces it by accident).
pub const LOCAL_CHANNEL: &str = "local";

pub(super) fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let (p, t) = (e.path(), to.join(e.file_name()));
        if e.file_type()?.is_dir() {
            copy_tree(&p, &t)?;
        } else {
            std::fs::copy(&p, &t)?;
        }
    }
    Ok(())
}
