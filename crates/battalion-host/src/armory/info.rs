// SPDX-License-Identifier: MPL-2.0
//! What a list shows of an app: its name, its icon and the version on offer. Reads only local
//! files (the installed manifest, the cached feed); `offered` is the one call that may touch the
//! network, and only for a catalog entry the caller is already listing.

use super::*;
use battalion_app_api::manifest::{safe_rel_path, valid_id};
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

/// CATALOG-FIELDS-1: the screenshots the shell may show, under the icon's rule (inline image or https), at most `max`.
pub fn catalog_screenshots(shots: Option<&[String]>, max: usize) -> Vec<String> {
    shots.unwrap_or_default().iter().filter_map(|s| catalog_icon(Some(s))).take(max).collect()
}

/// CATALOG-FIELDS-1: a homepage the shell may link to (https only).
pub fn catalog_homepage(url: Option<&str>) -> Option<String> {
    url.map(str::trim).filter(|u| u.starts_with("https://")).map(str::to_string)
}

/// The icon file `rel` of an app folder `dir` as a `data:` url; `None` when it is not a safe relative path inside `dir`,
/// not an image, or too large.
pub(crate) fn icon_data_url(dir: &Path, rel: &str) -> Option<String> {
    image_data_url(dir, rel, MAX_ICON_BYTES)
}

/// CATALOG-FIELDS-1: the image file `rel` of `dir` as a `data:` url, under the same rules as an icon with the cap `max`.
pub(crate) fn image_data_url(dir: &Path, rel: &str, max: u64) -> Option<String> {
    if !safe_rel_path(rel) {
        return None;
    }
    let mime = mime_of(rel)?;
    let file = dir.join(rel);
    // The file must really live under the folder (no link out of it).
    let real = file.canonicalize().ok()?;
    if !real.starts_with(dir.canonicalize().ok()?) || std::fs::metadata(&real).ok()?.len() > max {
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
            return (Offer { unavailable: Some(not_available_here()), ..Offer::default() }, None);
        }
        match self.feed(&e.app, channel) {
            Ok((f, _)) => {
                let unavailable = (!f.platforms.contains_key(&here)).then(not_available_here);
                // CATALOG-FIELDS-1: the feed's notes, and the size of the package this device would download.
                let mine = f.platforms.get(&here);
                let size = mine.map(|p| p.size);
                // BOS-CATALOG-TOOLS-1: what the package ships, before any download. A feed is outside input: only well-formed
                // names and the kinds this OS knows reach a page.
                let tool_only = mine.and_then(|p| p.tool_only);
                let cli = mine.and_then(|p| p.cli.as_ref()).map(|t| t.iter().filter(|t| valid_id(&t.name) && matches!(t.kind.as_str(), "cli" | "mcp")).cloned().collect());
                let compat = f.compat(&self.os_version, battalion_app_api::OS_APIS);
                (Offer { version: Some(f.version), unavailable, notes: f.notes.filter(|n| !n.trim().is_empty()), size, tool_only, cli }, Some(compat))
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
    /// CATALOG-FIELDS-1: the feed's release notes for `version`.
    pub notes: Option<String>,
    /// CATALOG-FIELDS-1: the bytes of this device's package (its feed's `size`); `None` when there is none for it.
    pub size: Option<u64>,
    /// BOS-CATALOG-TOOLS-1: this device's package ships tools only; `None` when the feed does not say.
    pub tool_only: Option<bool>,
    /// BOS-CATALOG-TOOLS-1: the tools this device's package ships; `None` when the feed does not say.
    pub cli: Option<Vec<battalion_app_api::catalog::FeedTool>>,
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
    #[test]
    fn screenshots_and_homepage_pass_only_what_the_page_may_load() {
        let shots: Vec<String> = ["data:image/png;base64,AA==", "https://x.example/a.png", "file:///c:/b.png", "shots/c.png", "http://127.0.0.1/d.png", "https://x.example/e.png"].map(String::from).into();
        assert_eq!(catalog_screenshots(Some(&shots), 8), ["data:image/png;base64,AA==", "https://x.example/a.png", "https://x.example/e.png"]);
        assert_eq!(catalog_screenshots(Some(&shots), 1).len(), 1, "capped");
        assert!(catalog_screenshots(None, 8).is_empty());
        assert_eq!(catalog_homepage(Some(" https://x.example ")).as_deref(), Some("https://x.example"));
        assert!(catalog_homepage(Some("javascript:alert(1)")).is_none());
        assert!(catalog_homepage(Some("http://x.example")).is_none());
    }
    #[test]
    fn a_screenshot_file_is_inlined_only_inside_its_folder_and_under_the_cap() {
        let d = std::env::temp_dir().join(format!("bos-shot-{}", std::process::id()));
        std::fs::create_dir_all(d.join("shots")).unwrap();
        std::fs::write(d.join("shots/a.png"), [1u8, 2, 3, 4]).unwrap();
        std::fs::write(d.join("shots/a.txt"), b"x").unwrap();
        assert_eq!(image_data_url(&d, "shots/a.png", 4).as_deref(), Some("data:image/png;base64,AQIDBA=="));
        assert!(image_data_url(&d, "shots/a.png", 3).is_none(), "over the cap");
        assert!(image_data_url(&d, "shots/a.txt", 99).is_none(), "not an image");
        assert!(image_data_url(&d, "../a.png", 99).is_none(), "outside the folder");
        assert!(image_data_url(&d, "shots/missing.png", 99).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
