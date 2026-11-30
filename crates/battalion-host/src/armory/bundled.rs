// SPDX-License-Identifier: MPL-2.0
//! BOS-ARMORY-APP-1: the apps BattalionOS carries in its own install folder: `bundled/` beside the executable (laid down by
//! the MSI), each `<id>-<version>-<platform>.bosapp` with its `.minisig`, signed with the OS publisher key ([`super::trust`]).
//!
//! ```text
//! ensure  at every start: an app that is missing, broken (failed, its files gone or unreadable) or older than the bundled
//!         copy is installed from it; a newer one (updated from the catalog since) is kept
//! repair  the bundled copy replaces whatever is installed ("Repair Armory"); the app's data stays
//! ```
//!
//! The copy is checked like a package file (size, signature against the OS key only, unpack limits, manifest, the privileged
//! gate) and placed like a catalog install on the `stable` channel, so it updates from its catalog entry afterwards (that
//! entry's key must be the OS key too: the key is pinned, a different one is refused as `KeyChanged`).

use super::folder::{KeyRule, Picked};
use super::*;
use crate::state::AppState;
use crate::supervisor::platform_key;

/// The folder beside the OS executable that holds the bundled packages.
pub const BUNDLED_DIR: &str = "bundled";
/// The channel a bundled app is installed on (its catalog entry's).
pub const BUNDLED_CHANNEL: &str = "stable";

/// One bundled package for this platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundled {
    pub id: String,
    pub version: String,
    pub package: PathBuf,
}

/// What [`Armory::ensure_bundled`] or [`Armory::repair_bundled`] did for one app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundledOutcome {
    pub id: String,
    pub version: String,
    /// `installed` (it was missing), `replaced` (broken, older, or a repair), `kept` (whole and as new or newer).
    pub action: &'static str,
    /// The version that was there before, when one was.
    pub from: Option<String>,
}

/// `<id>-<version>-<platform>.bosapp` -> (id, version). The id is a valid app id and the version parses; ids hold dashes,
/// so the first split that gives both wins.
pub fn parse_name(name: &str, platform: &str) -> Option<(String, String)> {
    let stem = name.strip_suffix(".bosapp")?.strip_suffix(platform)?.strip_suffix('-')?;
    stem.match_indices('-').find_map(|(i, _)| {
        let (id, version) = (&stem[..i], &stem[i + 1..]);
        (battalion_app_api::manifest::valid_id(id) && battalion_app_api::Version::parse(version).is_some()).then(|| (id.to_string(), version.to_string()))
    })
}

impl Armory {
    /// The bundled packages in `dir` for this platform: one per app id, the newest version.
    pub fn bundled_in(&self, dir: &Path) -> Vec<Bundled> {
        let plat = platform_key();
        let mut out: Vec<Bundled> = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            let Some((id, version)) = p.file_name().and_then(|n| parse_name(&n.to_string_lossy(), &plat)) else { continue };
            if !p.is_file() {
                continue;
            }
            match out.iter_mut().find(|b| b.id == id) {
                Some(b) if newer(&version, &b.version) => *b = Bundled { id, version, package: p },
                Some(_) => {}
                None => out.push(Bundled { id, version, package: p }),
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// The bundled package of app `id` in `dir`.
    pub fn bundled_of(&self, dir: &Path, id: &str) -> Option<Bundled> {
        self.bundled_in(dir).into_iter().find(|b| b.id == id)
    }

    /// Is installed app `id` whole: `current.json` readable, not failed or half removed, and its version's manifest parses?
    pub fn is_whole(&self, id: &str) -> bool {
        match self.load_current(id) {
            Ok(Some(cur)) => !matches!(cur.state, AppState::Failed(_) | AppState::Removing | AppState::Absent) && self.installed_manifest(id, &cur.version).is_some(),
            _ => false,
        }
    }

    /// At start: install each bundled app that is missing, broken or older than its bundled copy. One result per package;
    /// an error for one app does not stop the others.
    pub fn ensure_bundled(&self, dir: &Path) -> Vec<(String, Result<BundledOutcome>)> {
        self.bundled_in(dir)
            .into_iter()
            .map(|b| {
                let r = (|| {
                    let cur = self.load_current(&b.id)?;
                    let keep = match &cur {
                        Some(c) => self.is_whole(&b.id) && !newer(&b.version, &c.version),
                        None => false,
                    };
                    if keep {
                        let v = cur.map(|c| c.version).unwrap_or_default();
                        return Ok(BundledOutcome { id: b.id.clone(), version: v.clone(), action: "kept", from: Some(v) });
                    }
                    self.place_bundled(&b, false)
                })();
                (b.id.clone(), r)
            })
            .collect()
    }

    /// "Repair": the bundled copy of `id` (in `dir`) replaces whatever is installed, whole or not. The app's data stays.
    pub fn repair_bundled(&self, dir: &Path, id: &str) -> Result<BundledOutcome> {
        let b = self.bundled_of(dir, id).ok_or_else(|| ArmoryError::Io(format!("BattalionOS carries no copy of '{id}' to repair it from ({} has none)", dir.display())))?;
        self.place_bundled(&b, true)
    }

    /// Check the package (OS key only), then place it: an older whole install goes through the update switch (a rollback
    /// still works); a repair (`force`), a broken install or one pinned to another key is cleared first, then installed fresh.
    fn place_bundled(&self, b: &Bundled, force: bool) -> Result<BundledOutcome> {
        let key = self.os_key().ok_or_else(|| ArmoryError::BadSignature("this BattalionOS build has no publisher key to check its bundled apps with".into()))?;
        let mut sig = b.package.as_os_str().to_owned();
        sig.push(".minisig");
        let signature = std::fs::read_to_string(PathBuf::from(sig)).map_err(|e| ArmoryError::BadSignature(format!("the bundled {} has no signature: {e}", b.id)))?;
        let picked = Picked { package: b.package.clone(), signature: Some(signature), key: Some(key.clone()), zipped: false };
        let dir = self.paths.staging().join(format!("bundled-{}-{}.dir", b.id, std::process::id()));
        let _ = remove_tree(&dir);
        std::fs::create_dir_all(self.paths.staging())?;
        let r = (|| {
            let checked = self.check_picked(&picked, KeyRule::Strict, &dir)?;
            let m = &checked.manifest;
            if m.id != b.id {
                return Err(ArmoryError::IdMismatch { expected: b.id.clone(), got: m.id.clone() });
            }
            let mut cur = self.load_current(&b.id).ok().flatten();
            let from = cur.as_ref().map(|c| c.version.clone());
            // A repair, or an install the update switch cannot take (broken, another key), starts from nothing.
            if cur.is_some() && (force || !self.can_replace(&b.id)) {
                self.clear_install(&b.id)?;
                cur = None;
            }
            let lock = self.lock_app(&b.id)?;
            let r = match cur {
                None => self.local_fresh(&checked.dir, m, key.clone(), BUNDLED_CHANNEL).map(|_| "installed"),
                Some(c) => self.local_replace(&checked.dir, m, c, key.clone(), BUNDLED_CHANNEL).map(|_| "replaced"),
            };
            drop(lock);
            // Not "Local": it came from the OS, and it updates from its catalog entry.
            if let Ok(d) = self.paths.app_dir(&b.id) {
                let _ = std::fs::remove_file(d.join(super::remove::LOCAL_MARKER));
            }
            if r.is_err() {
                self.tidy_empty_app_dir(&b.id);
            }
            Ok(BundledOutcome { id: b.id.clone(), version: m.version.clone(), action: r?, from })
        })();
        let _ = remove_tree(&dir);
        r
    }

    /// Can the replace path take this install as it is (a state it switches from, and a pinned key that is the OS key)?
    fn can_replace(&self, id: &str) -> bool {
        matches!(self.load_current(id), Ok(Some(c)) if matches!(c.state, AppState::Stopped | AppState::Running | AppState::Installed) && self.is_os_key(&c.public_key) && self.installed_manifest(id, &c.version).is_some())
    }

    /// Drop an install the replace path cannot take: removed the normal way when it can be, else its files and
    /// `current.json` are deleted. Its data folder stays either way.
    fn clear_install(&self, id: &str) -> Result<()> {
        if self.remove(id, &RemoveOptions::default()).is_ok() {
            return Ok(());
        }
        let _ = self.sup.stop(id);
        let _lock = self.lock_app(id)?;
        self.delete_app_files(id, false)?;
        match std::fs::remove_file(self.paths.current_json(id)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

fn newer(a: &str, b: &str) -> bool {
    match (battalion_app_api::Version::parse(a), battalion_app_api::Version::parse(b)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundled_name_splits_into_id_and_version() {
        let p = "windows-x86_64";
        assert_eq!(parse_name("armory-1.0.0-windows-x86_64.bosapp", p), Some(("armory".into(), "1.0.0".into())));
        assert_eq!(parse_name("my-app-2.10.3-windows-x86_64.bosapp", p), Some(("my-app".into(), "2.10.3".into())));
        assert_eq!(parse_name("armory-1.0.0-android-aarch64.bosapp", p), None);
        assert_eq!(parse_name("armory-1.0.0-windows-x86_64.bosapp.minisig", p), None);
        assert_eq!(parse_name("armory-windows-x86_64.bosapp", p), None);
    }
}
