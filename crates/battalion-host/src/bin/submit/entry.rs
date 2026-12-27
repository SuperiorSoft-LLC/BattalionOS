// SPDX-License-Identifier: MPL-2.0
//! APPS-SUBMIT-1: `bos-pack submit`, the catalog entry of a released app and the pull request that lists it.
//!
//! ```text
//! app.json + the release (feed.json, packages; local folder or https)  ->  checks  ->  catalog entry  ->  pull request
//! ```
//!
//! The entry is built from the app's own `app.json` (id, name, publisher, license, icon, contract, permissions), the
//! release feed (version, platforms) and the signing key's public line. Before anything is written it is checked with the
//! rules of the catalog repository's `scripts/check_catalog.py` ([`check_entry`]) and with the OS's own
//! [`Catalog::parse`]; then every package the feed names is checked the way the Armory checks it before an install
//! (size, sha256, minisign against the entry's key, `app.json` inside the package equal to the entry and the feed).
//! A privileged permission ([`PRIVILEGED_PERMISSIONS`]) is refused: only BattalionOS itself may hold one.
//!
//! The pull request is a list of `gh` calls ([`pr_plan`]): fork the catalog repository, branch from its default branch,
//! put the merged `catalog.json` ([`merge_entry`]) on that branch, open the PR. Nothing here reads or writes a secret key.
//!
//! CORE-OUT-1: this is developer tooling, so it lives in the `bos-pack` binary, not in the battalion-host library the OS
//! links (`crates/battalion-desktop/tests/dev_tooling_guard.rs`). It uses only the library's public package-check pieces (the fetcher, the key line,
//! sha256, the catalog/feed/manifest readers).

use battalion_app_api::manifest::{ContractRange, PRIVILEGED_PERMISSIONS};
use battalion_app_api::{Catalog, CatalogApp, Feed, Manifest, CONTRACT};
use battalion_host::armory::{sha256_hex, trust, ArmoryError, DefaultFetcher, Fetcher, Result, Settings};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The catalog repository a submission goes to when none is named.
pub const DEFAULT_CATALOG_REPO: &str = "SuperiorSoft-LLC/battalionOS-apps";
/// The largest icon file embedded in the entry as a `data:` url (bytes); a larger one needs `--icon-url`.
pub const DEFAULT_ICON_MAX_BYTES: u64 = 64 * 1024;
/// A feed is a small json; a package is capped like the Armory caps it ([`Settings::max_package_bytes`]).
pub const MAX_FEED_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone)]
pub struct SubmitOptions {
    /// The unpacked app: a folder with `app.json` at its root.
    pub app: PathBuf,
    /// The folder `bos-pack` wrote (feed.json, packages, catalog-entry.json, public.key). When set, the release is read
    /// from here instead of over https (before it is uploaded, or for a dry run).
    pub release_dir: Option<PathBuf>,
    /// The https url of the channel's feed.json. Default: the channel url in `<release_dir>/catalog-entry.json`.
    pub feed_url: Option<String>,
    /// The signing key's public half (the base64 line, or a whole `.pub` file). Default: `<release_dir>/public.key`.
    pub public_key: Option<String>,
    pub channel: String,
    pub summary: Option<String>,
    pub homepage: Option<String>,
    /// An https icon url, used instead of embedding the manifest's icon file.
    pub icon_url: Option<String>,
    pub icon_max_bytes: u64,
    pub max_package_bytes: u64,
    pub http_timeout_ms: u64,
}

impl SubmitOptions {
    pub fn new(app: impl Into<PathBuf>) -> SubmitOptions {
        let s = Settings::default();
        SubmitOptions {
            app: app.into(),
            release_dir: None,
            feed_url: None,
            public_key: None,
            channel: "stable".into(),
            summary: None,
            homepage: None,
            icon_url: None,
            icon_max_bytes: DEFAULT_ICON_MAX_BYTES,
            max_package_bytes: s.max_package_bytes,
            http_timeout_ms: s.http_timeout_ms,
        }
    }
}

/// The catalog entry, in the field order `catalog.json` uses.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    pub public_key: String,
    pub contract: ContractRange,
    pub permissions: Vec<String>,
    pub channels: std::collections::BTreeMap<String, String>,
    pub platforms: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Submission {
    pub entry: Entry,
    /// The entry as pretty json (two-space indent, no trailing newline).
    pub entry_text: String,
    pub version: String,
    /// Each check that passed, `(check, detail)`, for the PR body and the console.
    pub passed: Vec<(String, String)>,
}

fn err(m: impl Into<String>) -> ArmoryError {
    ArmoryError::Io(m.into())
}

/// The rules of the catalog repository's `scripts/check_catalog.py` for one entry, plus the privileged-permission policy
/// of its PR check. `[]` = the entry is fine.
pub fn check_entry(a: &Entry) -> Vec<String> {
    let mut e = Vec::new();
    let tag = format!("app '{}'", a.id);
    if !battalion_app_api::manifest::valid_id(&a.id) {
        e.push(format!("{tag}: id is missing or not allowed (2-63 chars, a-z 0-9 -)"));
    }
    if a.name.trim().is_empty() {
        e.push(format!("{tag}: name is missing"));
    }
    if a.public_key.trim().is_empty() {
        e.push(format!("{tag}: has no public key"));
    }
    if !(0 < a.contract.min && a.contract.min <= a.contract.max) {
        e.push(format!("{tag}: contract needs integers 0 < min <= max"));
    }
    for p in &a.permissions {
        if !battalion_app_api::manifest::known_permission(p) {
            e.push(format!("{tag}: unknown permission '{p}'"));
        } else if PRIVILEGED_PERMISSIONS.contains(&p.as_str()) {
            e.push(format!("{tag}: permission '{p}' is privileged: only an app signed by BattalionOS itself may hold it"));
        }
    }
    if a.channels.is_empty() {
        e.push(format!("{tag}: has no channel"));
    }
    for (name, url) in &a.channels {
        if !url.starts_with("https://") {
            e.push(format!("{tag}: channel '{name}' url '{url}' is not https"));
        }
    }
    if a.homepage.as_deref().is_some_and(|h| !h.starts_with("https://")) {
        e.push(format!("{tag}: homepage is not https"));
    }
    if a.icon.as_deref().is_some_and(|i| !(i.starts_with("data:image/") || i.starts_with("https://"))) {
        e.push(format!("{tag}: icon must be a data:image/ url or an https url (the OS shows nothing else)"));
    }
    e
}

fn icon_data_url(app: &Path, rel: &str, max: u64) -> Result<String> {
    if !battalion_app_api::manifest::safe_rel_path(rel) {
        return Err(err(format!("icon '{rel}' is not a path inside the app")));
    }
    let mime = match rel.rsplit('.').next().map(str::to_ascii_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => return Err(err(format!("icon '{rel}' is not png, svg, jpg, webp or gif"))),
    };
    let p = app.join(rel);
    let len = std::fs::metadata(&p).map_err(|e| err(format!("icon {}: {e}", p.display())))?.len();
    if len > max {
        return Err(err(format!("icon {} is {len} bytes, over {max}; host it and pass --icon-url https://...", p.display())));
    }
    use base64::Engine;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(std::fs::read(&p)?)))
}

/// Where the release's files come from: the local folder bos-pack wrote, or https.
struct Release<'a> {
    dir: Option<&'a Path>,
    fetcher: DefaultFetcher,
}

impl Release<'_> {
    fn get(&self, url: &str, max: u64) -> Result<Vec<u8>> {
        let bytes = match self.dir {
            Some(d) => {
                let name = url.rsplit('/').next().unwrap_or("");
                if name.is_empty() || !battalion_app_api::manifest::safe_rel_path(name) {
                    return Err(err(format!("{url}: no file name to read from the release folder")));
                }
                let p = d.join(name);
                if std::fs::metadata(&p).map_err(|e| err(format!("{}: {e}", p.display())))?.len() > max {
                    return Err(ArmoryError::TooLarge { what: "release file", limit: max });
                }
                std::fs::read(&p)?
            }
            None => {
                if !url.starts_with("https://") {
                    return Err(err(format!("{url} is not https")));
                }
                let mut out = Vec::new();
                self.fetcher.open(url)?.take(max + 1).read_to_end(&mut out)?;
                if out.len() as u64 > max {
                    return Err(ArmoryError::TooLarge { what: "release file", limit: max });
                }
                out
            }
        };
        Ok(bytes)
    }
}

fn verify_package(bytes: &[u8], signature: &str, key: &str) -> Result<()> {
    use minisign_verify::{PublicKey, Signature};
    let bad = |e: minisign_verify::Error| ArmoryError::BadSignature(e.to_string());
    let key = key.trim();
    let pk = if key.contains('\n') { PublicKey::decode(key) } else { PublicKey::from_base64(key) }.map_err(bad)?;
    pk.verify(bytes, &Signature::decode(signature.trim()).map_err(bad)?, false).map_err(bad)
}

fn package_manifest(bytes: &[u8]) -> Result<serde_json::Value> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| ArmoryError::Zip(e.to_string()))?;
    let mut f = z.by_name("app.json").map_err(|e| ArmoryError::Zip(format!("app.json: {e}")))?;
    let mut text = String::new();
    f.read_to_string(&mut text)?;
    serde_json::from_str(&text).map_err(|e| err(format!("app.json in the package: {e}")))
}

/// Build and check the entry. Every refusal is an error; nothing is written.
pub fn prepare(o: &SubmitOptions) -> Result<Submission> {
    let mut passed = Vec::new();
    let text = std::fs::read_to_string(o.app.join("app.json")).map_err(|e| err(format!("{}: {e}", o.app.join("app.json").display())))?;

    // What bos-pack wrote next to the packages, when the release is read from its folder.
    let packed: Option<serde_json::Value> = match &o.release_dir {
        Some(d) => match std::fs::read(d.join("catalog-entry.json")) {
            Ok(b) => Some(serde_json::from_slice(&b).map_err(|e| err(format!("{}: {e}", d.join("catalog-entry.json").display())))?),
            Err(_) => None,
        },
        None => None,
    };
    let feed_url = match (&o.feed_url, &packed) {
        (Some(u), _) => u.clone(),
        (None, Some(p)) => p["channels"][&o.channel]
            .as_str()
            .ok_or_else(|| err(format!("catalog-entry.json has no '{}' channel; pass --feed <https url>", o.channel)))?
            .to_string(),
        (None, None) => return Err(err("no feed: pass --feed <https url of feed.json> (or --release-dir <bos-pack out folder>)")),
    };
    let key = match (&o.public_key, &o.release_dir) {
        (Some(k), _) => k.clone(),
        (None, Some(d)) => std::fs::read_to_string(d.join("public.key")).map_err(|e| err(format!("{}: {e}; pass --public-key <file>", d.join("public.key").display())))?,
        (None, None) => return Err(err("no public key: pass --public-key <the .pub file of your signing key>")),
    };
    let key = trust::key_line(&key).ok_or_else(|| err("the public key is empty"))?;

    let release = Release { dir: o.release_dir.as_deref(), fetcher: DefaultFetcher { timeout_ms: o.http_timeout_ms, allow_loopback_http: false } };
    let feed_text = release.get(&feed_url, MAX_FEED_BYTES)?;
    let feed = Feed::parse(&String::from_utf8_lossy(&feed_text)).map_err(|e| err(format!("{feed_url}: {e}")))?;
    passed.push(("feed".into(), format!("{feed_url} version {}", feed.version)));

    let platforms: Vec<String> = feed.platforms.keys().cloned().collect();
    let mut manifest: Option<Manifest> = None;
    for plat in &platforms {
        manifest = Some(Manifest::parse(&text, plat, CONTRACT).map_err(|e| err(format!("app.json ({plat}): {e}")))?);
    }
    let m = manifest.ok_or_else(|| err("the feed lists no platform"))?;
    if m.version != feed.version {
        return Err(err(format!("app.json version {} is not the feed's {}; publish the release first", m.version, feed.version)));
    }
    if !(m.contract.min <= feed.contract && feed.contract <= m.contract.max) {
        return Err(err(format!("feed contract {} is outside app.json's {}..{}", feed.contract, m.contract.min, m.contract.max)));
    }

    let icon = match (&o.icon_url, &m.icon) {
        (Some(u), _) => Some(u.clone()),
        (None, Some(rel)) => Some(icon_data_url(&o.app, rel, o.icon_max_bytes)?),
        (None, None) => None,
    };
    let mut perms = m.permissions.clone();
    perms.sort();
    let entry = Entry {
        id: m.id.clone(),
        name: m.name.clone(),
        publisher: m.publisher.clone(),
        license: m.license.clone(),
        summary: o.summary.clone(),
        icon,
        homepage: o.homepage.clone(),
        public_key: key.clone(),
        contract: m.contract.clone(),
        permissions: perms.clone(),
        channels: [(o.channel.clone(), feed_url.clone())].into_iter().collect(),
        platforms: platforms.clone(),
    };
    let problems = check_entry(&entry);
    if !problems.is_empty() {
        return Err(err(problems.join("\n")));
    }
    let entry_text = serde_json::to_string_pretty(&entry).map_err(|e| ArmoryError::Io(e.to_string()))?;
    let parsed: CatalogApp = Catalog::parse(&format!(r#"{{"schema":2,"apps":[{entry_text}]}}"#)).map_err(|e| err(format!("the OS would refuse the entry: {e}")))?.apps.remove(0);
    if parsed.id != entry.id {
        return Err(err("the entry does not read back"));
    }
    passed.push(("entry".into(), "catalog rules (check_catalog.py) and the OS's catalog reader".into()));
    passed.push(("permissions".into(), if perms.is_empty() { "(none)".into() } else { perms.join(", ") }));

    for (plat, p) in &feed.platforms {
        let bytes = release.get(&p.url, o.max_package_bytes)?;
        if bytes.len() as u64 != p.size {
            return Err(err(format!("{plat}: package is {} bytes, the feed says {}", bytes.len(), p.size)));
        }
        if sha256_hex(&bytes) != p.sha256.to_ascii_lowercase() {
            return Err(err(format!("{plat}: package sha256 is not the feed's")));
        }
        verify_package(&bytes, &p.signature, &key).map_err(|e| err(format!("{plat}: {e} (is --public-key the key that signed it?)")))?;
        let pm = package_manifest(&bytes)?;
        let mut pperms: Vec<String> = serde_json::from_value(pm["permissions"].clone()).unwrap_or_default();
        pperms.sort();
        let pc: Option<ContractRange> = serde_json::from_value(pm["contract"].clone()).ok();
        if pm["id"] != entry.id.as_str() || pm["version"] != feed.version.as_str() || pc.as_ref() != Some(&entry.contract) || pperms != perms {
            return Err(err(format!("{plat}: app.json in the package is not the app folder's (id, version, contract or permissions differ); pack again")));
        }
        passed.push((format!("{plat}: package"), format!("{} bytes, sha256, minisign with the entry's key, app.json", bytes.len())));
    }
    Ok(Submission { entry, entry_text, version: feed.version.clone(), passed })
}

/// The byte span of each element of the top-level `"apps"` array of `text` (a valid catalog). Strings and nesting are
/// followed so a brace inside a string is not counted.
fn app_spans(text: &str) -> Option<(Vec<(usize, usize)>, usize)> {
    let b = text.as_bytes();
    let key = text.find("\"apps\"")?;
    let mut i = key + 6 + text[key + 6..].find('[')? + 1;
    let (mut spans, mut depth, mut start, mut in_str) = (Vec::new(), 0usize, None, false);
    while i < b.len() {
        let c = b[i];
        if in_str {
            if c == b'\\' {
                i += 1;
            } else if c == b'"' {
                in_str = false;
            }
        } else {
            match c {
                b'"' => in_str = true,
                b'{' | b'[' => {
                    if depth == 0 {
                        start = Some(i);
                    }
                    depth += 1;
                }
                b'}' | b']' if depth == 0 => return Some((spans, i)),
                b'}' | b']' => {
                    depth -= 1;
                    if depth == 0 {
                        spans.push((start?, i + 1));
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// `catalog` with the entry added, or replacing the entry with the same id. Every other byte of the file is kept, so the
/// pull request's diff is the entry alone. Returns the new text and whether an entry was replaced.
pub fn merge_entry(catalog: &str, entry: &Entry) -> Result<(String, bool)> {
    let doc: Catalog = Catalog::parse(catalog).map_err(|e| err(format!("catalog.json: {e}")))?;
    let (spans, close) = app_spans(catalog).ok_or_else(|| err("catalog.json has no apps list"))?;
    if spans.len() != doc.apps.len() {
        return Err(err("catalog.json: the apps list could not be read element by element"));
    }
    let pretty = serde_json::to_string_pretty(entry).map_err(|e| ArmoryError::Io(e.to_string()))?;
    let indented = pretty.replace('\n', "\n    ");
    if let Some(i) = doc.apps.iter().position(|a| a.id == entry.id) {
        let (s, e) = spans[i];
        return Ok((format!("{}{}{}", &catalog[..s], indented, &catalog[e..]), true));
    }
    let out = match spans.last() {
        Some(&(_, e)) => format!("{},\n    {}{}", &catalog[..e], indented, &catalog[e..]),
        None => {
            let open = catalog[..close].rfind('[').ok_or_else(|| err("catalog.json has no apps list"))?;
            format!("{}[\n    {}\n  {}", &catalog[..open], indented, &catalog[close..])
        }
    };
    Catalog::parse(&out).map_err(|e| err(format!("the merged catalog does not parse: {e}")))?;
    Ok((out, false))
}

/// The pull request body: what the entry is and what was checked.
pub fn pr_body(s: &Submission) -> String {
    let mut out = format!(
        "Adds **{}** (`{}`) {} to the catalog.\n\nSubmitted with `bos-pack submit`. Checked before submitting:\n\n| Check | Detail |\n|---|---|\n",
        s.entry.name, s.entry.id, s.version
    );
    for (c, d) in &s.passed {
        out.push_str(&format!("| {c} | {} |\n", d.replace('|', "/")));
    }
    out.push_str("\nThe catalog check on this pull request verifies it again; a maintainer merges.\n");
    out
}

/// One `gh` call of the pull request: the arguments, and the file its `--input` reads (written before the call).
#[derive(Debug, Clone, PartialEq)]
pub struct GhCall {
    pub what: &'static str,
    pub args: Vec<String>,
}

fn gh(what: &'static str, args: &[&str]) -> GhCall {
    GhCall { what, args: args.iter().map(|s| s.to_string()).collect() }
}

/// The branch a submission goes on.
pub fn branch_name(e: &Entry, version: &str) -> String {
    format!("submit-{}-{}", e.id, version.replace(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'), "-"))
}

/// The `gh` calls that open the pull request, in order. `fork` is the fork's `owner/name` and `base_sha` the commit of
/// the catalog repository's default branch (both read by the earlier calls); `put_body` is the file holding the
/// contents-API body (message, base64 content, blob sha, branch); `pr_body` the PR text.
#[allow(clippy::too_many_arguments)]
pub fn pr_plan(repo: &str, default_branch: &str, fork: &str, base_sha: &str, branch: &str, put_body: &Path, title: &str, pr_body: &Path) -> Vec<GhCall> {
    let owner = fork.split('/').next().unwrap_or(fork);
    vec![
        gh("branch on your fork", &["api", "-X", "POST", &format!("repos/{fork}/git/refs"), "-f", &format!("ref=refs/heads/{branch}"), "-f", &format!("sha={base_sha}")]),
        gh("commit catalog.json on the branch", &["api", "-X", "PUT", &format!("repos/{fork}/contents/catalog.json"), "--input", &put_body.display().to_string()]),
        gh(
            "open the pull request",
            &["pr", "create", "--repo", repo, "--base", default_branch, "--head", &format!("{owner}:{branch}"), "--title", title, "--body-file", &pr_body.display().to_string()],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> Entry {
        Entry {
            id: id.into(),
            name: "Sample".into(),
            publisher: None,
            license: None,
            summary: None,
            icon: None,
            homepage: None,
            public_key: "RWQkey".into(),
            contract: ContractRange { min: 1, max: 1 },
            permissions: vec![],
            channels: [("stable".to_string(), "https://example.invalid/feed.json".to_string())].into_iter().collect(),
            platforms: vec!["windows-x86_64".into()],
        }
    }

    const CATALOG: &str = "{\n  \"schema\": 2,\n  \"apps\": [\n    {\n      \"id\": \"one\", \"name\": \"a } in [ a \\\" string\",\n      \"publicKey\": \"k\", \"contract\": { \"min\": 1, \"max\": 1 },\n      \"channels\": { \"stable\": \"https://x/feed.json\" }\n    }\n  ]\n}\n";

    #[test]
    fn a_new_entry_is_appended_and_the_rest_is_kept() {
        let (out, replaced) = merge_entry(CATALOG, &entry("sample")).unwrap();
        assert!(!replaced);
        assert!(out.starts_with(&CATALOG[..CATALOG.find("    }\n  ]").unwrap() + 5]), "{out}");
        let doc = Catalog::parse(&out).unwrap();
        assert_eq!(doc.apps.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["one", "sample"]);
        assert!(out.ends_with("  ]\n}\n"));
    }

    #[test]
    fn the_same_id_is_replaced_in_place() {
        let mut e = entry("one");
        e.name = "Renamed".into();
        let (out, replaced) = merge_entry(CATALOG, &e).unwrap();
        assert!(replaced);
        let doc = Catalog::parse(&out).unwrap();
        assert_eq!(doc.apps.len(), 1);
        assert_eq!(doc.apps[0].name, "Renamed");
    }

    #[test]
    fn an_empty_catalog_gets_its_first_entry() {
        let (out, _) = merge_entry("{\n  \"schema\": 2,\n  \"apps\": []\n}\n", &entry("first")).unwrap();
        assert_eq!(Catalog::parse(&out).unwrap().apps[0].id, "first");
    }

    #[test]
    fn the_catalog_rules_refuse_what_check_catalog_py_refuses() {
        assert!(check_entry(&entry("good-id")).is_empty());
        let mut e = entry("Bad_Id");
        e.permissions = vec!["armory.manage".into(), "nope".into()];
        e.channels.insert("beta".into(), "http://insecure/feed.json".into());
        e.icon = Some("icon.png".into());
        e.homepage = Some("http://x".into());
        e.contract = ContractRange { min: 2, max: 1 };
        let p = check_entry(&e).join("\n");
        for want in ["id is missing", "privileged", "unknown permission 'nope'", "not https", "icon must be", "homepage", "contract"] {
            assert!(p.contains(want), "{want} not in {p}");
        }
    }

    #[test]
    fn the_plan_branches_commits_and_opens_the_pr_on_the_fork() {
        let plan = pr_plan("org/apps", "main", "me/apps", "abc", "submit-x-1.0.0", Path::new("put.json"), "Add X", Path::new("pr.md"));
        assert_eq!(plan.len(), 3);
        assert!(plan[0].args.contains(&"repos/me/apps/git/refs".to_string()));
        assert!(plan[2].args.contains(&"me:submit-x-1.0.0".to_string()));
        assert_eq!(branch_name(&entry("x"), "1.0.0+b/1"), "submit-x-1.0.0-b-1");
    }
}

/// `bos-pack submit` reads what `bos-pack` wrote, builds the catalog entry, and checks every package the way the Armory
/// does; a changed package and a privileged permission are refused. (CORE-OUT-1: moved here from `tests/bos_pack.rs`
/// with the code; run with `cargo test -p battalion-host --bin bos-pack`.)
#[cfg(test)]
mod release_tests {
    use super::*;
    use battalion_host::armory::devicekey::DeviceKey;
    use battalion_host::armory::pack::{pack, PackOptions};

    fn tmp(name: &str) -> crate::test_dir::TestDir {
        crate::test_dir::TestDir::new(&format!("bos-pack-{name}"))
    }

    fn sample(dir: &Path, perms: &str) -> PathBuf {
        let app = dir.join("app");
        std::fs::create_dir_all(app.join("ui")).unwrap();
        std::fs::write(app.join("ui/index.html"), "<!doctype html><title>Sample</title>").unwrap();
        std::fs::write(app.join("icon.png"), [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(
            app.join("app.json"),
            format!(r#"{{"manifest":1,"id":"sample-app","name":"Sample","version":"0.2.0","publisher":"Someone","license":"MIT","icon":"icon.png",
                "contract":{{"min":1,"max":1}},"ui":{{"entry":"ui/index.html"}},"permissions":[{perms}]}}"#),
        )
        .unwrap();
        app
    }

    /// The scratch folder (keep it alive while the paths are used), the app and the pack output.
    fn packed(name: &str, perms: &str) -> (crate::test_dir::TestDir, PathBuf, PathBuf) {
        let d = tmp(name);
        let app = sample(&d, perms);
        let mut o = PackOptions::new(&app, d.join("out"));
        o.base_url = Some("https://github.com/someone/sample-app/releases/download/bos-stable/".into());
        o.platforms = vec!["windows-x86_64".into()];
        pack(&o, &DeviceKey::generate().unwrap()).unwrap();
        let out = d.join("out");
        (d, app, out)
    }

    #[test]
    fn the_entry_comes_from_app_json_the_feed_and_the_key() {
        let (_dir, app, out) = packed("submit-ok", r#""network""#);
        let mut o = SubmitOptions::new(&app);
        o.release_dir = Some(out.clone());
        o.summary = Some("A sample.".into());
        let s = prepare(&o).unwrap();
        let e = &s.entry;
        assert_eq!((e.id.as_str(), e.name.as_str(), s.version.as_str()), ("sample-app", "Sample", "0.2.0"));
        assert_eq!(e.public_key, std::fs::read_to_string(out.join("public.key")).unwrap().trim());
        assert_eq!(e.channels["stable"], "https://github.com/someone/sample-app/releases/download/bos-stable/feed.json");
        assert_eq!(e.permissions, ["network"]);
        assert_eq!(e.platforms, ["windows-x86_64"]);
        assert!(e.icon.as_deref().unwrap().starts_with("data:image/png;base64,"));
        assert!(s.passed.iter().any(|(c, _)| c == "windows-x86_64: package"), "{:?}", s.passed);
        let (cat, _) = merge_entry("{\"schema\":2,\"apps\":[]}", e).unwrap();
        assert_eq!(Catalog::parse(&cat).unwrap().apps[0].public_key, e.public_key);
    }

    #[test]
    fn a_changed_package_is_refused() {
        let (_dir, app, out) = packed("submit-tamper", "");
        let pkg = out.join("sample-app-0.2.0-windows-x86_64.bosapp");
        let mut b = std::fs::read(&pkg).unwrap();
        let n = b.len();
        b[n / 2] ^= 1;
        std::fs::write(&pkg, b).unwrap();
        let mut o = SubmitOptions::new(&app);
        o.release_dir = Some(out);
        let e = prepare(&o).unwrap_err().to_string();
        assert!(e.contains("sha256"), "{e}");
    }

    #[test]
    fn another_key_is_refused() {
        let (_dir, app, out) = packed("submit-key", "");
        let mut o = SubmitOptions::new(&app);
        o.release_dir = Some(out);
        o.public_key = Some(DeviceKey::generate().unwrap().public_line());
        let e = prepare(&o).unwrap_err().to_string();
        assert!(e.contains("--public-key"), "{e}");
    }

    #[test]
    fn a_privileged_permission_is_refused() {
        let (_dir, app, out) = packed("submit-priv", r#""armory.manage""#);
        let mut o = SubmitOptions::new(&app);
        o.release_dir = Some(out);
        let e = prepare(&o).unwrap_err().to_string();
        assert!(e.contains("privileged"), "{e}");
    }
}
