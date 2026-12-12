// SPDX-License-Identifier: MPL-2.0
//! BOS-SDK-LIGHT-1: the OS's own `.bosapp` writer, next to the reader ([`super::package`]) so the two cannot drift. It writes
//! what `templates/page-app/scripts/package.mjs` writes, with no Node:
//!
//! ```text
//! <out>/<id>-<version>-<platform>.bosapp (+ .minisig)   one per platform; the same zip for each (a page app is the same everywhere)
//! <out>/feed.json                                        version, contract, stateSchema, per platform: url, signature, sha256, size
//! <out>/catalog-entry.json                               id, name, publisher, publicKey, contract, channels, platforms
//!                                                        (+ category, description, screenshots, keywords, docs when app.json has them)
//! <out>/<screenshot path>                                each screenshot file app.json names, served beside the feed
//! <out>/public.key                                       the base64 line of the signing key's .pub
//! ```
//!
//! The zip: files only, in the order package.mjs walks them (names sorted, depth first), `/` names, deflate, one fixed time.
//! `app.json` is checked with the OS's own [`Manifest::parse`] for each platform packed, every name with the unpack rules
//! the Armory applies, and an `android-*` package with the pages-only check. The signature is minisign prehashed (`ED`),
//! made by [`DeviceKey::sign_with`], the signer the OS uses for personal apps. The written feed and catalog entry are read
//! back with [`Feed::parse`] and [`battalion_app_api::Catalog::parse`] before the call returns.
//! [`Armory::zip_folder`] (an install from an unpacked folder) uses the same zip writer.

use super::devicekey::DeviceKey;
use super::*;
use battalion_app_api::manifest::{safe_rel_path, ManifestError};
use battalion_app_api::{Feed, Manifest, CONTRACT};
use std::io::Write;

/// The platforms packed when none are named (what package.mjs packs).
pub const DEFAULT_PLATFORMS: &[&str] = &["windows-x86_64", "android-aarch64", "linux-x86_64"];

#[derive(Debug, Clone)]
pub struct PackOptions {
    /// The unpacked app: a folder with `app.json` at its root.
    pub app: PathBuf,
    /// Where the files go. When it is inside `app`, it is left out of the package.
    pub out: PathBuf,
    /// Where the packages will be served (`https://.../`). None: `file:` urls of `out`.
    pub base_url: Option<String>,
    pub platforms: Vec<String>,
    pub channel: String,
    /// Unix time in ms: the zip entries' time and the signature's timestamp.
    pub now_ms: u64,
    /// The entry count and byte caps (the Armory's `maxEntries` and `maxPackageBytes`).
    pub max_entries: usize,
    pub max_bytes: u64,
}

impl PackOptions {
    pub fn new(app: impl Into<PathBuf>, out: impl Into<PathBuf>) -> PackOptions {
        let s = Settings::default();
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        PackOptions {
            app: app.into(),
            out: out.into(),
            base_url: None,
            platforms: DEFAULT_PLATFORMS.iter().map(|p| p.to_string()).collect(),
            channel: "stable".into(),
            now_ms,
            max_entries: s.max_entries,
            max_bytes: s.max_package_bytes,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Packed {
    pub out_dir: PathBuf,
    pub manifest: Manifest,
    /// The `.bosapp` files written, one per platform.
    pub packages: Vec<PathBuf>,
    pub public_key: String,
    pub feed: Feed,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FeedOut<'a> {
    version: &'a str,
    contract: u32,
    state_schema: u32,
    platforms: serde_json::Map<String, serde_json::Value>,
    /// APP-COMPAT-1: copied from app.json so a device judges the version before it downloads it.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    requires: &'a [battalion_app_api::ApiRequire],
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    engines: &'a std::collections::BTreeMap<String, String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EntryOut<'a> {
    id: &'a str,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher: Option<&'a str>,
    public_key: &'a str,
    contract: &'a battalion_app_api::manifest::ContractRange,
    channels: serde_json::Map<String, serde_json::Value>,
    platforms: &'a [String],
    /// CATALOG-FIELDS-1: from app.json when it has them.
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    screenshots: Vec<String>,
    /// OS-CATALOG-META-1: from app.json when it has them.
    #[serde(skip_serializing_if = "Option::is_none")]
    keywords: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    docs: Option<String>,
}

/// OS-CATALOG-META-1: app.json's optional `keywords` (an array of strings) and `docs` (a string), as written. Their rules
/// (count, length, https) are the catalog's own [`battalion_app_api::CatalogApp::check_meta`], which the written entry is
/// parsed with, so a pack that breaks them is refused with that reason.
fn meta_fields(text: &str) -> Result<(Option<Vec<String>>, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| ArmoryError::Manifest(e.to_string()))?;
    let keywords = match v.get("keywords") {
        None | Some(serde_json::Value::Null) => None,
        Some(k) => Some(serde_json::from_value::<Vec<String>>(k.clone()).map_err(|_| ArmoryError::Manifest("keywords: an array of strings".into()))?),
    };
    let docs = match v.get("docs") {
        None | Some(serde_json::Value::Null) => None,
        Some(d) => Some(d.as_str().ok_or_else(|| ArmoryError::Manifest("docs: an https url".into()))?.to_string()),
    };
    Ok((keywords, docs))
}

/// CATALOG-FIELDS-1: app.json's optional store fields: `category`, `description` and `screenshots` (each an https url, or an
/// image file of the app folder by a plain relative path). A file is copied to the same path under `out_dir` and named by its
/// url under `base`, so it is served beside the feed. A path that is not a safe image file of the folder is refused.
fn store_fields(text: &str, app: &Path, out_dir: &Path, base: &str) -> Result<(Option<String>, Option<String>, Vec<String>)> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| ArmoryError::Manifest(e.to_string()))?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty()).map(str::to_string);
    let mut shots = Vec::new();
    for x in v.get("screenshots").and_then(|x| x.as_array()).map(Vec::as_slice).unwrap_or_default() {
        let Some(rel) = x.as_str().map(str::trim) else { return Err(ArmoryError::Manifest("screenshots: each is a string".into())) };
        if rel.starts_with("https://") {
            shots.push(rel.to_string());
            continue;
        }
        let image = matches!(rel.rsplit('.').next().map(str::to_ascii_lowercase).as_deref(), Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "svg"));
        let src = app.join(rel);
        if !safe_rel_path(rel) || !image || !src.is_file() {
            return Err(ArmoryError::Manifest(format!("screenshot '{rel}' is not an https url or an image file in {}", app.display())));
        }
        let dest = out_dir.join(rel);
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::copy(&src, &dest)?;
        shots.push(format!("{base}{rel}"));
    }
    Ok((s("category"), s("description"), shots))
}

/// The files of `dir` as package names, in package.mjs's order (sorted names, depth first). `skip` (the out folder) is left
/// out. Refused: a link, a name the unpack would refuse, two names that differ only in case, over the caps.
pub fn app_files(dir: &Path, skip: Option<&Path>, max_entries: usize, max_bytes: u64) -> Result<Vec<(String, PathBuf)>> {
    let skip = skip.and_then(|s| std::fs::canonicalize(s).ok());
    let mut out = Vec::new();
    let (mut total, mut seen) = (0u64, std::collections::BTreeSet::new());
    fn walk(d: &Path, root: &Path, skip: &Option<PathBuf>, out: &mut Vec<(String, PathBuf)>, total: &mut u64, seen: &mut std::collections::BTreeSet<String>, caps: (usize, u64)) -> Result<()> {
        let mut names: Vec<_> = std::fs::read_dir(d)?.flatten().collect();
        names.sort_by_key(|e| e.file_name());
        for e in names {
            let p = e.path();
            let ft = e.file_type()?;
            if ft.is_symlink() {
                return Err(ArmoryError::ZipPath(format!("{} (a link)", p.display())));
            }
            if ft.is_dir() {
                if skip.as_ref().is_some_and(|s| std::fs::canonicalize(&p).ok().as_ref() == Some(s)) {
                    continue;
                }
                walk(&p, root, skip, out, total, seen, caps)?;
                continue;
            }
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            if !safe_rel_path(&rel) || rel.split('/').any(|s| s.ends_with('.') || s.ends_with(' ')) {
                return Err(ArmoryError::ZipPath(rel));
            }
            if !seen.insert(rel.to_lowercase()) {
                return Err(ArmoryError::ZipPath(format!("{rel} (twice, by case)")));
            }
            *total += e.metadata()?.len();
            if out.len() + 1 > caps.0 || *total > caps.1 {
                return Err(ArmoryError::TooLarge { what: "app folder", limit: caps.1 });
            }
            out.push((rel, p));
        }
        Ok(())
    }
    walk(dir, dir, &skip, &mut out, &mut total, &mut seen, (max_entries, max_bytes))?;
    Ok(out)
}

/// The zip time of unix `ms` (UTC; before 1980 is 1980-01-01, the zip format's first day).
fn zip_time(ms: u64) -> zip::DateTime {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as u16;
    zip::DateTime::from_date_and_time(year, month, day, (rem / 3600) as u8, (rem % 3600 / 60) as u8, (rem % 60) as u8).unwrap_or_default()
}

/// BOS-LINUX-EXEC-1: whether the zip records `src` as a program: any execute bit. Windows has none, so never there.
#[cfg(unix)]
fn is_program(src: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    Ok(std::fs::metadata(src)?.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(_: &Path) -> std::io::Result<bool> {
    Ok(false)
}

/// Write `files` (package name, source) into the zip `dest`: deflate, one fixed time, in the order given.
pub fn write_zip(files: &[(String, PathBuf)], dest: &Path, now_ms: u64) -> Result<()> {
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    let mut w = zip::ZipWriter::new(std::fs::File::create(dest)?);
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).last_modified_time(zip_time(now_ms));
    for (name, src) in files {
        w.start_file(name.as_str(), o.unix_permissions(if is_program(src)? { 0o755 } else { 0o644 })).map_err(|e| ArmoryError::Zip(e.to_string()))?;
        w.write_all(&std::fs::read(src)?)?;
    }
    w.finish().map_err(|e| ArmoryError::Zip(e.to_string()))?.sync_all()?;
    Ok(())
}

/// Pack `o.app` and sign it with `key`: the author's key ([`DeviceKey::parse_secret`]), or a throwaway one
/// ([`DeviceKey::generate`]) for a local test, never for a release.
pub fn pack(o: &PackOptions, key: &DeviceKey) -> Result<Packed> {
    let text = std::fs::read_to_string(o.app.join("app.json")).map_err(|e| ArmoryError::Manifest(format!("{}: {e}", o.app.join("app.json").display())))?;
    if o.platforms.is_empty() {
        return Err(ArmoryError::Manifest("no platform to pack".into()));
    }
    let out_dir = std::path::absolute(&o.out)?;
    let files = app_files(&o.app, Some(&out_dir), o.max_entries, o.max_bytes)?;
    let has = |rel: &str| files.iter().any(|(n, _)| n == rel);
    let mut manifest = None;
    for plat in &o.platforms {
        let m = Manifest::parse(&text, plat, CONTRACT).map_err(|e| {
            let mut why = format!("app.json ({plat}): {e}");
            if e == ManifestError::NothingToRun {
                let fits: Vec<&str> = o.platforms.iter().map(String::as_str).filter(|p| Manifest::parse(&text, p, CONTRACT).is_ok()).collect();
                if !fits.is_empty() {
                    why += &format!("; to leave {plat} out, pass --platforms {}", fits.join(","));
                }
            }
            ArmoryError::Manifest(why)
        })?;
        if let Some(ui) = &m.ui {
            if !has(&ui.entry) {
                return Err(ArmoryError::Manifest(format!("ui.entry '{}' is not in {}", ui.entry, o.app.display())));
            }
        }
        if let Some(spec) = m.process_for(plat) {
            if !has(&spec.library) {
                return Err(ArmoryError::Manifest(format!("process library '{}' ({plat}) is not in {}", spec.library, o.app.display())));
            }
        }
        if plat.starts_with("android-") {
            if m.init.is_some() {
                return Err(ArmoryError::PagesOnly(format!("{plat}: the app runs a program at install (init); leave {plat} out of --platforms")));
            }
            for (rel, p) in &files {
                let mut head = [0u8; 8];
                let n = std::fs::File::open(p)?.read(&mut head)?;
                if let Some(kind) = package::native_kind(&head[..n]) {
                    return Err(ArmoryError::PagesOnly(format!("{plat}: the package holds native code ({kind}: {rel}); leave {plat} out of --platforms")));
                }
            }
        }
        manifest = Some(m);
    }
    let manifest = manifest.expect("one platform at least");

    std::fs::create_dir_all(&out_dir)?;
    let zip_tmp = out_dir.join(format!(".{}-{}.zip.part", manifest.id, std::process::id()));
    write_zip(&files, &zip_tmp, o.now_ms)?;
    let bytes = std::fs::read(&zip_tmp);
    let _ = std::fs::remove_file(&zip_tmp);
    let bytes = bytes?;

    let base = match &o.base_url {
        Some(b) if b.ends_with('/') => b.clone(),
        Some(b) => format!("{b}/"),
        None => {
            let u = file_url(&out_dir);
            if u.ends_with('/') { u } else { format!("{u}/") }
        }
    };
    let sha = sha256_hex(&bytes);
    let mut platforms = serde_json::Map::new();
    let mut packages = Vec::new();
    for plat in &o.platforms {
        let name = format!("{}-{}-{plat}.bosapp", manifest.id, manifest.version);
        let signature = key.sign_with(&bytes, &format!("timestamp:{}\tfile:{name}\thashed", o.now_ms / 1000), "signature from minisign secret key");
        store::write_atomic(&out_dir.join(&name), &bytes)?;
        store::write_atomic(&out_dir.join(format!("{name}.minisig")), signature.as_bytes())?;
        platforms.insert(plat.clone(), serde_json::json!({"url": format!("{base}{name}"), "signature": signature, "sha256": sha, "size": bytes.len(),
            "toolOnly": manifest.tool_only(plat), "cli": manifest.feed_tools(plat)}));
        packages.push(out_dir.join(name));
    }
    let feed = FeedOut { version: &manifest.version, contract: manifest.contract.max, state_schema: install::schema_of(&manifest), platforms, requires: &manifest.requires, engines: &manifest.engines };
    let feed_text = serde_json::to_string_pretty(&feed).map_err(|e| ArmoryError::Io(e.to_string()))? + "\n";
    let pub_line = key.public_line();
    let mut channels = serde_json::Map::new();
    channels.insert(o.channel.clone(), format!("{base}feed.json").into());
    let (category, description, screenshots) = store_fields(&text, &o.app, &out_dir, &base)?;
    let (keywords, docs) = meta_fields(&text)?;
    let entry = EntryOut { id: &manifest.id, name: &manifest.name, publisher: manifest.publisher.as_deref(), public_key: &pub_line, contract: &manifest.contract, channels, platforms: &o.platforms, category, description, screenshots, keywords, docs };
    let entry_text = serde_json::to_string_pretty(&entry).map_err(|e| ArmoryError::Io(e.to_string()))? + "\n";
    // The reader checks the writer: what the Armory would refuse is never written.
    let parsed = Feed::parse(&feed_text).map_err(|e| ArmoryError::Io(format!("the written feed does not parse: {e}")))?;
    battalion_app_api::Catalog::parse(&format!(r#"{{"schema":2,"apps":[{entry_text}]}}"#)).map_err(|e| ArmoryError::Io(format!("the written catalog entry does not parse: {e}")))?;
    store::write_atomic(&out_dir.join("feed.json"), feed_text.as_bytes())?;
    store::write_atomic(&out_dir.join("catalog-entry.json"), entry_text.as_bytes())?;
    store::write_atomic(&out_dir.join("public.key"), format!("{pub_line}\n").as_bytes())?;
    Ok(Packed { out_dir, manifest, packages, public_key: pub_line, feed: parsed })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_time_is_the_utc_date() {
        // 2026-11-29T12:34:56Z
        let t = zip_time(1_795_955_696_000);
        assert_eq!((t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second()), (2026, 11, 29, 12, 34, 56));
        assert_eq!(zip_time(0).year(), 1980);
    }
}
