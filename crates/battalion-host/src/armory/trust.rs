// SPDX-License-Identifier: MPL-2.0
//! BOS-ARMORY-APP-1: who may hold a privileged permission (`armory.manage`, [`PRIVILEGED_PERMISSIONS`]).
//!
//! Only an app whose package verified against the **OS publisher key** (the key BattalionOS's own updates are signed with:
//! `tauri.conf.json` `plugins.updater.pubkey`, given here by the host with [`Armory::trust_os_key`]). Checked:
//!
//! - at install, in the one manifest check of every path: a catalog install or update ([`Armory::fetch_and_check`]), a folder
//!   or package file, a personal app and a bundled copy ([`Armory::check_picked`]). Any other key, or none, is refused;
//! - at every call, by the host ([`Armory::holds_privileged`]): the installed manifest asks for it and the key pinned in
//!   `current.json` is the OS key. A dev app (`--dev-app`) pins no key, so it never holds one.

use super::*;
use battalion_app_api::manifest::PRIVILEGED_PERMISSIONS;
use battalion_app_api::Manifest;

/// The base64 key line of a minisign public key given as the line itself, a whole `.pub` file, or the base64 of a whole
/// `.pub` file (the form of `tauri.conf.json`'s updater key). `None` for an empty text.
pub fn key_line(key: &str) -> Option<String> {
    use base64::Engine;
    let k = key.trim();
    if k.is_empty() {
        return None;
    }
    if k.contains('\n') {
        return localrepo::device_key_line(k);
    }
    if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(k) {
        if let Ok(text) = String::from_utf8(raw) {
            if text.trim_start().starts_with("untrusted comment") {
                return localrepo::device_key_line(&text);
            }
        }
    }
    Some(k.to_string())
}

impl Armory {
    /// Trust `key` (any form [`key_line`] reads) as the OS publisher's. The host calls this once at start.
    pub fn trust_os_key(&self, key: &str) {
        if let Some(line) = key_line(key) {
            let mut keys = self.os_keys.write().unwrap_or_else(|p| p.into_inner());
            if !keys.contains(&line) {
                keys.push(line);
            }
        }
    }

    /// UPDATE-CHANNELS-2: trust `key` as THE OS publisher key, ahead of any trusted before (a proof build's test key, so its
    /// carried apps verify; only a `test-update` build calls this).
    pub fn trust_os_key_first(&self, key: &str) {
        if let Some(line) = key_line(key) {
            let mut keys = self.os_keys.write().unwrap_or_else(|p| p.into_inner());
            keys.retain(|k| k != &line);
            keys.insert(0, line);
        }
    }

    /// The OS publisher key line, when the host gave one.
    pub fn os_key(&self) -> Option<String> {
        self.os_keys.read().unwrap_or_else(|p| p.into_inner()).first().cloned()
    }

    /// Is `key` (any form) the OS publisher's?
    pub fn is_os_key(&self, key: &str) -> bool {
        key_line(key).is_some_and(|l| self.os_keys.read().unwrap_or_else(|p| p.into_inner()).contains(&l))
    }

    /// The install gate: an app asking for a privileged permission must have verified against the OS key (`key`: the key
    /// its package verified with; `None` = unsigned). APP-COMPAT-1: `carry` = the privileged permissions an OS-owned app
    /// already holds and keeps across a move the person accepted (same app id); a permission not in it is still refused.
    pub(crate) fn check_privileged(&self, m: &Manifest, key: Option<&str>, carry: &[String]) -> Result<()> {
        if key.is_some_and(|k| self.is_os_key(k)) {
            return Ok(());
        }
        // SVC-APP-2: an optional permission this OS knows is granted like the others, so it is gated like them.
        match m.granted_permissions().into_iter().find(|p| PRIVILEGED_PERMISSIONS.contains(&p.as_str()) && !carry.contains(p)) {
            None => Ok(()),
            Some(p) => Err(ArmoryError::Privileged { id: m.id.clone(), permission: p }),
        }
    }

    /// The call gate: installed app `id` asks for `permission` in its manifest, and its pinned key is the OS key, or (APP-COMPAT-1)
    /// it is an OS-owned app that kept that permission when the person moved it to a source they trust.
    pub fn holds_privileged(&self, id: &str, permission: &str) -> bool {
        let Ok(Some(cur)) = self.load_current(id) else { return false };
        if !self.is_os_key(&cur.public_key) {
            let kept = self.load_meta(id).is_some_and(|m| m.os_owned && m.kept_privileges.iter().any(|p| p == permission));
            if !kept {
                return false;
            }
        }
        self.installed_manifest(id, &cur.version).is_some_and(|m| m.granted_permissions().iter().any(|p| p == permission))
    }

    /// The manifest of installed version `version` of `id`, when its files are whole.
    pub(crate) fn installed_manifest(&self, id: &str, version: &str) -> Option<Manifest> {
        let dir = self.paths.content_dir(id, version).ok()?;
        let text = std::fs::read_to_string(dir.join("app.json")).ok()?;
        Manifest::parse(&text, &crate::supervisor::platform_key(), battalion_app_api::CONTRACT).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_reads_in_each_of_its_three_forms() {
        let line = "RWR+I3Q4C9+Kb539H99ssUTgn4LPGxp+iptKLj9977kqzGfssbARIQwf";
        let pub_file = format!("untrusted comment: minisign public key: 6F8ADF0B3874237E\n{line}\n");
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&pub_file);
        assert_eq!(key_line(line).as_deref(), Some(line));
        assert_eq!(key_line(&pub_file).as_deref(), Some(line));
        assert_eq!(key_line(&b64).as_deref(), Some(line));
        assert_eq!(key_line("  "), None);
    }
}
