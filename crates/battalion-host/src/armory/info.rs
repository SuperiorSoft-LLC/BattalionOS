// SPDX-License-Identifier: MPL-2.0
//! What a list shows of an app: its name, its icon and the version on offer. Reads only local
//! files (the installed manifest, the cached feed); `offered` is the one call that may touch the
//! network, and only for a catalog entry the caller is already listing.

use super::*;
use battalion_app_api::manifest::safe_rel_path;
use crate::supervisor::platform_key;
use battalion_app_api::{Feed, Version};

/// An icon larger than this is not inlined (a list of data urls must stay small).
pub const MAX_ICON_BYTES: u64 = 256 * 1024;

fn mime_of(path: &str) -> Option<&'static str> {
    match path.rsplit('.').next()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "svg" => Some("image/svg+xml"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

pub fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// A catalog icon the shell may show as it is: an inline image or an https url. Anything else
/// (a relative path, `file:`, `javascript:`) is dropped.
pub fn catalog_icon(icon: Option<&str>) -> Option<String> {
    let i = icon?.trim();
    (i.starts_with("data:image/") || i.starts_with("https://")).then(|| i.to_string())
}

/// The icon file `rel` of an app folder `dir` as a `data:` url; `None` when it is not a safe relative path inside `dir`,
/// not an image, or too large.
pub(crate) fn icon_data_url(dir: &Path, rel: &str) -> Option<String> {
    if !safe_rel_path(rel) {
        return None;
    }
    let mime = mime_of(rel)?;
    let file = dir.join(rel);
    // The file must really live under the folder (no link out of it).
    let real = file.canonicalize().ok()?;
    if !real.starts_with(dir.canonicalize().ok()?) || std::fs::metadata(&real).ok()?.len() > MAX_ICON_BYTES {
        return None;
    }
    Some(format!("data:{mime};base64,{}", base64(&std::fs::read(real).ok()?)))
}

impl Armory {
    /// (name, icon data url) of the installed version, from its `app.json`.
    pub(crate) fn card_of(&self, id: &str, version: &str) -> (Option<String>, Option<String>) {
        #[derive(Deserialize)]
        struct Card {
            name: Option<String>,
            icon: Option<String>,
        }
        let Ok(vdir) = self.paths.content_dir(id, version) else { return (None, None) };
        let Some(card) = std::fs::read_to_string(vdir.join("app.json")).ok().and_then(|t| serde_json::from_str::<Card>(&t).ok()) else { return (None, None) };
        let icon = card.icon.as_deref().and_then(|rel| icon_data_url(&vdir, rel));
        (card.name.filter(|n| !n.trim().is_empty()), icon)
    }

    /// The version the cached feed of the app's channel offers, when newer than `installed`. KEY-MISMATCH-UPDATE-1: only the
    /// feed of a source signed by `key` (the pinned one) counts.
    /// APP-COMPAT-1: a newer version this OS cannot run is no update (see [`Armory::cached_needs`]).
    pub(crate) fn cached_newer(&self, id: &str, installed: &str, channel: Option<&str>, key: &str) -> Option<String> {
        let feed = Feed::parse(&std::fs::read_to_string(self.feed_cache(id, channel.unwrap_or("stable"), key)).ok()?).ok()?;
        (Version::parse(&feed.version)? > Version::parse(installed)? && feed.compat(&self.os_version, battalion_app_api::OS_APIS).is_ok()).then_some(feed.version)
    }

    /// APP-COMPAT-1: what a newer cached version needs that this OS lacks ("Needs bos.net 2.0.0"), so the list shows that in
    /// place of an Update; `None` when there is no newer version or it runs here.
    pub(crate) fn cached_needs(&self, id: &str, installed: &str, channel: Option<&str>, key: &str) -> Option<String> {
        let feed = Feed::parse(&std::fs::read_to_string(self.feed_cache(id, channel.unwrap_or("stable"), key)).ok()?).ok()?;
        if Version::parse(&feed.version)? <= Version::parse(installed)? {
            return None;
        }
        feed.compat(&self.os_version, battalion_app_api::OS_APIS).text()
    }

    /// The version the cached feed of the app's channel names, newer or not (no network).
    pub(crate) fn cached_version(&self, id: &str, channel: Option<&str>, key: &str) -> Option<String> {
        Some(Feed::parse(&std::fs::read_to_string(self.feed_cache(id, channel.unwrap_or("stable"), key)).ok()?).ok()?.version)
    }

    /// The version a catalog entry offers on `channel`: read from its feed (the cache when
    /// offline). `None` when no feed can be read; that is not an error for a list.
    pub fn offered(&self, e: &CatalogEntry, channel: &str) -> Option<String> {
        self.feed(&e.app, channel).ok().map(|(f, _)| f.version)
    }

    /// AND-2: what a list shows for a catalog entry on this device: the version on offer and, when this device
    /// cannot install it, the plain reason. The catalog's optional `platforms` decides first (no feed read);
    /// without it the feed's packages decide. A feed that cannot be read says nothing either way.
    pub fn offer(&self, e: &CatalogEntry, channel: &str) -> Offer {
        self.offer_full(e, channel).0
    }

    /// [`Armory::offer`] and (APP-COMPAT-1) the offered version judged against this OS (`None` when its feed cannot be read).
    pub fn offer_full(&self, e: &CatalogEntry, channel: &str) -> (Offer, Option<battalion_app_api::Compat>) {
        let here = platform_key();
        if e.app.platforms.as_ref().is_some_and(|p| !p.iter().any(|x| *x == here)) {
            return (Offer { version: None, unavailable: Some(not_available_here()) }, None);
        }
        match self.feed(&e.app, channel) {
            Ok((f, _)) => {
                let unavailable = (!f.platforms.contains_key(&here)).then(not_available_here);
                let compat = f.compat(&self.os_version, battalion_app_api::OS_APIS);
                (Offer { version: Some(f.version), unavailable }, Some(compat))
            }
            Err(_) => (Offer::default(), None),
        }
    }
}

/// See [`Armory::offer`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Offer {
    pub version: Option<String>,
    /// Set when this device cannot install the app: the reason in words.
    pub unavailable: Option<String>,
}

/// The plain reason an app is not offered on this device.
pub fn not_available_here() -> String {
    let p = platform_key();
    if p.starts_with("android-") { "Not available on phones yet.".into() } else { format!("Not available for {p} yet.") }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
    #[test]
    fn only_inline_or_https_catalog_icons_pass() {
        assert!(catalog_icon(Some("data:image/png;base64,AA==")).is_some());
        assert!(catalog_icon(Some("https://x.example/i.png")).is_some());
        assert!(catalog_icon(Some("file:///c:/x.png")).is_none());
        assert!(catalog_icon(Some("javascript:alert(1)")).is_none());
        assert!(catalog_icon(Some("icons/a.png")).is_none());
        assert!(catalog_icon(None).is_none());
    }
}
