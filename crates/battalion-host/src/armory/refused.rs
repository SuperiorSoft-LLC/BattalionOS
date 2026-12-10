// SPDX-License-Identifier: MPL-2.0
//! UPDATE-CHANNELS-2: an app build this device refused to install is remembered, like an OS build (OS-REFUSED-1).
//!
//! ```text
//! update  feed -> plan -> refused before (same version, same package sha256)? -> refused at once, nothing downloaded
//!                      -> download + check -> BadSignature / ShaMismatch / KeyChanged -> <app>/refused.json
//! list    the cached offer is the refused build -> no "Update", the reason instead (InstalledApp::refused)
//! ```
//! A NEW build of the same version (another sha256) is offered as usual; an update that works clears the record.

use super::*;

/// The file in the app's folder.
pub const APP_REFUSED_FILE: &str = "refused.json";

/// One refused build of an app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRefused {
    pub version: String,
    /// sha256 (hex) of this platform's package, as its feed names it.
    pub sha256: String,
    /// The catalog source it was offered by.
    #[serde(default)]
    pub source: String,
    /// The real reason, for the person.
    #[serde(default)]
    pub reason: String,
}

/// UPDATE-CHANNELS-2: the channel whose feed an installed app's offer is read from: its own, except a folder install
/// (channel `local`) whose entry has no `local` channel: that entry's default channel (`stable`, else its first).
pub fn feed_channel_of(channel: Option<&str>, listed: &[String]) -> Option<String> {
    match channel {
        // A source whose catalog is not cached by url (a paired PC) lists no channels here: its entry's default is `stable`.
        Some(c) if c == folder::LOCAL_CHANNEL && listed.is_empty() => Some("stable".into()),
        Some(c) if c == folder::LOCAL_CHANNEL && !listed.iter().any(|l| l == c) => {
            Some(if listed.iter().any(|l| l == "stable") { "stable".into() } else { listed[0].clone() })
        }
        c => c.map(str::to_string),
    }
}

/// Is `e` the outcome that makes a build refused (not a download or a disk problem)?
pub fn is_refusal(e: &ArmoryError) -> bool {
    matches!(e, ArmoryError::BadSignature(_) | ArmoryError::ShaMismatch | ArmoryError::KeyChanged)
}

impl Armory {
    fn refused_path(&self, id: &str) -> Option<PathBuf> {
        self.paths.app_dir(id).ok().map(|d| d.join(APP_REFUSED_FILE))
    }

    /// The build of `id` this device refused, if any (an unreadable file reads as none).
    pub fn app_refused(&self, id: &str) -> Option<AppRefused> {
        store::read_json::<AppRefused>(&self.refused_path(id)?).ok().flatten()
    }

    /// Remember that the build `version` (package `sha256`) of `id` was refused.
    pub(crate) fn refuse_app(&self, id: &str, version: &str, sha256: &str, source: &str, reason: &str) {
        if let Some(p) = self.refused_path(id) {
            let _ = store::write_json(&p, &AppRefused { version: version.into(), sha256: sha256.trim().to_ascii_lowercase(), source: source.into(), reason: reason.into() });
        }
    }

    /// An update went in: nothing refused stands any more.
    pub(crate) fn clear_app_refusal(&self, id: &str) {
        if let Some(p) = self.refused_path(id) {
            let _ = std::fs::remove_file(p);
        }
    }

    /// The refusal that applies to a build `version` with package `sha256`.
    pub(crate) fn refusal_for(&self, id: &str, version: &str, sha256: &str) -> Option<AppRefused> {
        self.app_refused(id).filter(|r| r.version == version && r.sha256.eq_ignore_ascii_case(sha256.trim()))
    }

    /// The refusal that applies to the cached offer of `id` on `channel` (no network).
    pub(crate) fn cached_refusal(&self, id: &str, channel: Option<&str>, key: &str) -> Option<AppRefused> {
        let r = self.app_refused(id)?;
        let feed = battalion_app_api::Feed::parse(&std::fs::read_to_string(self.feed_cache(id, channel.unwrap_or("stable"), key)).ok()?).ok()?;
        let sha = feed.platforms.get(&crate::supervisor::platform_key()).map(|p| p.sha256.clone())?;
        (r.version == feed.version && r.sha256.eq_ignore_ascii_case(sha.trim())).then_some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::feed_channel_of;

    #[test]
    fn a_folder_install_reads_its_entrys_default_channel() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(feed_channel_of(Some("local"), &l(&["nightly", "stable"])).as_deref(), Some("stable"));
        assert_eq!(feed_channel_of(Some("local"), &l(&["prerelease"])).as_deref(), Some("prerelease"));
        assert_eq!(feed_channel_of(Some("local"), &[]).as_deref(), Some("stable"));
        assert_eq!(feed_channel_of(Some("local"), &l(&["local"])).as_deref(), Some("local"));
        assert_eq!(feed_channel_of(Some("nightly"), &l(&["stable"])).as_deref(), Some("nightly"));
        assert_eq!(feed_channel_of(None, &[]), None);
    }
}
