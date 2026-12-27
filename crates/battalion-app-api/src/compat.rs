// SPDX-License-Identifier: MPL-2.0
//! APP-COMPAT-1: will this app run on this BattalionOS? The app imports versioned APIs of the OS, with an npm-style
//! `engines` range as a second, coarser check.
//!
//! ```text
//! the OS publishes   OS_APIS: per API its version now and the OLDEST version it still serves  (bos.keystore 1.0.0, oldest 1.0.0)
//! the app declares   requires: [{"api": "bos.keystore", "version": "1.0.0"}]       the API version it was built against
//!                    engines:  {"battalionos": ">=0.2.16 <0.4"}                   optional, a semver range of OS versions
//! compatible         every required version is in [oldest, current] of an API this OS has, and the engines range holds
//! ```
//! An app that declares neither is **legacy**: it is treated as compatible and shown with a muted "no compatibility info".
//! The same rule judges a page app and an app with a Rust process part (a sidecar): both name the APIs they call.
//!
//! An API's version moves like semver: a minor or patch adds without breaking (an app built against 1.2.0 runs on 1.3.0);
//! a breaking change is a new major, and `oldest` says how far back the OS still serves. An app built against a version
//! newer than the OS's needs a newer OS; one built against a version older than `oldest` needs a newer build of the app.
//! Nothing here names an app.

use crate::version::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The `engines` key that names BattalionOS.
pub const ENGINE: &str = "battalionos";

/// One `requires` entry of an app manifest (and of a feed, copied from it by the packer).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiRequire {
    /// The API name (`bos.keystore`): see [`OS_APIS`].
    pub api: String,
    /// The API version the app was built against (`1.0.0`; `1` and `1.0` read as `1.0.0`).
    pub version: String,
}

/// One API the OS publishes: its version now and the oldest version it still serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct OsApi {
    pub name: &'static str,
    pub version: &'static str,
    pub oldest: &'static str,
    /// The manifest permissions whose calls belong to this API (the guard in battalion-host holds every permission to one API).
    pub permissions: &'static [&'static str],
    pub summary: &'static str,
}

/// The APIs this BattalionOS publishes. Derived from the real surface: every manifest permission belongs to exactly one API,
/// every OS library (`/_bos/sdk/<lib>/<major>`) is `bos.sdk.<lib>` (both held by guard tests in battalion-host). Adding to
/// an API raises its minor; a breaking change raises its major and, once the old major is no longer served, its `oldest`.
pub const OS_APIS: &[OsApi] = &[
    OsApi { name: "bos.page", version: "1.0.0", oldest: "1.0.0", permissions: &[], summary: "The page bridge: the frame calls every app page may make (badge, open, show desktop, exit)." },
    OsApi { name: "bos.store", version: "1.0.0", oldest: "1.0.0", permissions: &[], summary: "The app's own key/value store (os_store_*)." },
    OsApi { name: "bos.actions", version: "1.0.0", oldest: "1.0.0", permissions: &[], summary: "The actions an app offers to agents (manifest actions, os_app_action_*)." },
    OsApi { name: "bos.sidecar", version: "1.0.0", oldest: "1.0.0", permissions: &[], summary: "The process part: a library on the OS worker, ready file, health, prepare, the capability server and its events." },
    OsApi { name: "bos.process", version: "1.0.0", oldest: "1.0.0", permissions: &["process.spawn"], summary: "Run a program on this device." },
    OsApi { name: "bos.window", version: "1.1.0", oldest: "1.0.0", permissions: &["window"], summary: "The app's own windows (os_window_*); 1.1 (OS-WINMODE-1): presentations (window, modal, sheet, fullscreen, overlay), a parent window, the presentation event." },
    OsApi { name: "bos.files", version: "1.0.0", oldest: "1.0.0", permissions: &["files.user", "files.read", "files.write"], summary: "The pickers and the file calls under the OS root." },
    OsApi { name: "bos.net", version: "1.2.0", oldest: "1.0.0", permissions: &["network", "login.window", "net.user-origins"], summary: "The network, links in the browser and sign-in windows; 1.1 (OS-GAP-NET-1): origins the person allows, the OS fetch, network changes; 1.2 (OS-CAPS-2): net.fetch binary and file bodies (bodyFile, saveTo), 32 MiB default caps." },
    OsApi { name: "bos.notify", version: "1.0.0", oldest: "1.0.0", permissions: &["notifications"], summary: "Notices on the app's own channel." },
    OsApi { name: "bos.scan", version: "1.0.0", oldest: "1.0.0", permissions: &["scan.code"], summary: "A QR code scanned by the OS." },
    OsApi { name: "bos.phone", version: "1.0.0", oldest: "1.0.0", permissions: &["phone.call"], summary: "A phone call the person confirms." },
    OsApi { name: "bos.keystore", version: "1.1.0", oldest: "1.0.0", permissions: &["keystore"], summary: "The OS keystore (keystore.* capability); 1.1 (OS-GAP-NET-1): also from the app's page." },
    OsApi { name: "bos.schedule", version: "1.0.0", oldest: "1.0.0", permissions: &["schedule"], summary: "The OS's one timer wakes the app (schedule.* capability, os_schedule events; OS-GAP-NET-1)." },
    OsApi { name: "bos.ssh", version: "1.1.0", oldest: "1.0.0", permissions: &["ssh"], summary: "The SSH transport (ssh.* capability); 1.1 (OS-CAPS-2): ssh.upload / ssh.download, ssh.exec stdinFile, ssh.progress events." },
    OsApi { name: "bos.armory", version: "1.2.0", oldest: "1.0.0", permissions: &["armory.manage", "armory.pc"], summary: "Install, update and remove apps and the OS (os_armory_*); BattalionOS-signed apps only; 1.1 (ARMORY-PC-1): Your PC (os_armory_pc_*, armory.pc) and the shell's Armory routes; 1.2 (OS-CATALOG-META-1): os_catalog entries carry keywords and docs." },
    OsApi { name: "bos.tools", version: "1.0.0", oldest: "1.0.0", permissions: &[], summary: "OS-BIN-1: the BattalionOS Path: tools.find / tools.list (process part and page); manifest cli tools placed in the OS tools folder." },
    OsApi { name: "bos.terminal", version: "1.1.0", oldest: "1.0.0", permissions: &["terminal"], summary: "BOS-TERM-1: a command-line program (CLI or TUI) in a BattalionOS terminal window: terminal.open / terminal.close (process part and page); 1.1 (OS-ENV-1): BOS_APP_DATA (and XDG_CONFIG_HOME / XDG_DATA_HOME under it) and the installed apps' exports.env in every session and every process the OS starts." },
    OsApi { name: "bos.peers", version: "1.0.0", oldest: "1.0.0", permissions: &["peers"], summary: "SITE-3: manifest `peer` (the paired-computer capability the app serves, e.g. services) and peer.list / peer.call for the process part: the same app on a paired computer answers, behind that computer's grant." },
    OsApi { name: "bos.collections", version: "1.0.0", oldest: "1.0.0", permissions: &[], summary: "PHONE-SYNC-LIVE-1: manifest `collections` (shared records under Collections/<slug>, sync with the paired PC and phone). Gate on this, not on engines.battalionos: the phone OS has its own version line (0.1.x)." },
    OsApi { name: "bos.notices", version: "1.0.0", oldest: "1.0.0", permissions: &[], summary: "OS-MODULES-1: the OS notification store (notices.post, notices.list, notices.ack): the first OS module, one signed wasm file that is swapped while the OS runs; the OS calls it, an app only names it in `requires`." },
    OsApi { name: "bos.sdk.crud", version: "1.0.0", oldest: "1.0.0", permissions: &[], summary: "The CRUD library the OS serves at /_bos/sdk/crud/1/." },
];

/// The API of this name, when the OS publishes it.
pub fn os_api(name: &str) -> Option<&'static OsApi> {
    OS_APIS.iter().find(|a| a.name == name)
}

/// The verdict on one app (or one offered version).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompatStatus {
    /// Declares what it needs and this OS has it.
    #[default]
    Ok,
    /// Declares nothing (no `requires`, no `engines`): treated as compatible, shown with a muted "no compatibility info".
    Legacy,
    /// This OS cannot run it: `needs` says what is missing. Install and update are not offered.
    Needs,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compat {
    pub status: CompatStatus,
    /// What is missing, each in words a person reads after "Needs " (`BattalionOS ≥ 0.3.0`, `bos.net 2.0.0`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

impl Compat {
    /// Install and update may be offered (ok or legacy).
    pub fn is_ok(&self) -> bool {
        self.status != CompatStatus::Needs
    }
    /// `Needs BattalionOS ≥ 0.3.0, bos.net 2.0.0`; `None` when compatible.
    pub fn text(&self) -> Option<String> {
        (self.status == CompatStatus::Needs).then(|| format!("Needs {}", self.needs.join(", ")))
    }
}

/// `1`, `1.2`, `1.2.3` (and `1.2.3-pre`) as a version: an API version may leave out its trailing zeros.
pub fn api_version(s: &str) -> Option<Version> {
    let s = s.trim();
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let n = core.split('.').count();
    let full = match n {
        1 => format!("{core}.0.0"),
        2 => format!("{core}.0"),
        _ => core.to_string(),
    };
    Version::parse(&match pre {
        Some(p) => format!("{full}-{p}"),
        None => full,
    })
}

/// An API name: `bos.` style, 1 to 64 of `a-z`, `0-9`, `.`, `-`, starting with a letter.
pub fn valid_api_name(n: &str) -> bool {
    matches!(n.chars().next(), Some('a'..='z')) && n.len() <= 64 && n.chars().all(|c| matches!(c, 'a'..='z' | '0'..='9' | '.' | '-'))
}

/// An npm-style range (`>=0.2.16 <0.4`, `^0.3`, `>=1.0.0 || ^2`) as the alternatives the semver crate reads (it wants commas
/// between comparators). `None` when an alternative does not read.
pub fn parse_range(range: &str) -> Option<Vec<semver::VersionReq>> {
    let mut out = Vec::new();
    for alt in range.split("||") {
        let mut parts: Vec<String> = Vec::new();
        let mut op: Option<String> = None;
        for tok in alt.split_whitespace() {
            if tok.chars().all(|c| matches!(c, '<' | '>' | '=' | '^' | '~')) {
                op = Some(op.unwrap_or_default() + tok);
                continue;
            }
            parts.push(format!("{}{tok}", op.take().unwrap_or_default()));
        }
        if op.is_some() {
            return None;
        }
        let text = if parts.is_empty() { "*".to_string() } else { parts.join(", ") };
        out.push(semver::VersionReq::parse(&text).ok()?);
    }
    Some(out)
}

/// The manifest rule: each `requires` entry names a valid API and version (an unknown API is allowed: it is judged at install,
/// an older OS simply lacks it), and an `engines.battalionos` range reads. Other `engines` keys are ignored, as npm does.
pub fn validate(requires: &[ApiRequire], engines: &BTreeMap<String, String>) -> Result<(), String> {
    for r in requires {
        if !valid_api_name(&r.api) {
            return Err(format!("requires: API name '{}' is not allowed (a-z, 0-9, '.', '-', starting with a letter)", r.api));
        }
        if api_version(&r.version).is_none() {
            return Err(format!("requires: version '{}' of {} is not major.minor.patch", r.version, r.api));
        }
    }
    if let Some(range) = engines.get(ENGINE) {
        if parse_range(range).is_none() {
            return Err(format!("engines.{ENGINE}: '{range}' is not a semver range (for example \">=0.2.16 <0.4\")"));
        }
    }
    Ok(())
}

fn semver_of(v: &Version) -> semver::Version {
    // A prerelease build of the OS (0.2.16-12345, a nightly) is judged as its release: a range like ">=0.2.16" means the
    // 0.2.16 line, and semver would otherwise match a prerelease only against a comparator that names one.
    semver::Version::new(v.parts[0], v.parts[1], v.parts[2])
}

/// The lowest OS version the alternative `req` accepts, when `os` is below it (so the words can say "≥ x").
fn lower_bound_above(req: &semver::VersionReq, os: &semver::Version) -> Option<semver::Version> {
    use semver::Op;
    let mut best: Option<semver::Version> = None;
    for c in &req.comparators {
        let v = semver::Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0));
        let lower = match c.op {
            Op::GreaterEq | Op::Exact | Op::Caret | Op::Tilde | Op::Wildcard => v,
            Op::Greater => match (c.minor, c.patch) {
                (Some(_), Some(_)) => semver::Version::new(v.major, v.minor, v.patch + 1),
                (Some(_), None) => semver::Version::new(v.major, v.minor + 1, 0),
                _ => semver::Version::new(v.major + 1, 0, 0),
            },
            _ => continue,
        };
        if lower > *os && best.as_ref().is_none_or(|b| lower > *b) {
            best = Some(lower);
        }
    }
    best
}

/// Judge one app (or one offered version) against this OS: its version `os` and the APIs it publishes (`apis`, normally
/// [`OS_APIS`]).
pub fn check(requires: &[ApiRequire], engines: &BTreeMap<String, String>, os: &Version, apis: &[OsApi]) -> Compat {
    let range = engines.get(ENGINE).map(|r| r.trim()).filter(|r| !r.is_empty());
    if requires.is_empty() && range.is_none() {
        return Compat { status: CompatStatus::Legacy, needs: Vec::new() };
    }
    let mut needs = Vec::new();
    if let Some(range) = range {
        let osv = semver_of(os);
        match parse_range(range) {
            Some(alts) if alts.iter().any(|r| r.matches(&osv)) => {}
            Some(alts) => {
                // The smallest "at least" over the alternatives the OS is below; none = the OS is past every range.
                let lowest = alts.iter().filter_map(|r| lower_bound_above(r, &osv)).min();
                needs.push(match lowest {
                    Some(v) => format!("BattalionOS ≥ {v}"),
                    None => format!("BattalionOS {range} (this is {osv})"),
                });
            }
            None => needs.push(format!("BattalionOS {range}")),
        }
    }
    for r in requires {
        let want = api_version(&r.version);
        let api = apis.iter().find(|a| a.name == r.api);
        let (Some(want), Some(api)) = (want, api) else {
            needs.push(format!("{} {}", r.api, r.version.trim()));
            continue;
        };
        let (cur, oldest) = (Version::parse(api.version), Version::parse(api.oldest));
        if cur.as_ref().is_some_and(|c| want > *c) {
            needs.push(format!("{} {}", r.api, r.version.trim()));
        } else if oldest.as_ref().is_some_and(|o| want < *o) {
            needs.push(format!("a newer build of the app ({} {} is retired; this BattalionOS serves {} to {})", r.api, r.version.trim(), api.oldest, api.version));
        }
    }
    if needs.is_empty() {
        Compat { status: CompatStatus::Ok, needs }
    } else {
        Compat { status: CompatStatus::Needs, needs }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(api: &str, v: &str) -> ApiRequire {
        ApiRequire { api: api.into(), version: v.into() }
    }
    fn eng(r: &str) -> BTreeMap<String, String> {
        [(ENGINE.to_string(), r.to_string())].into_iter().collect()
    }
    fn os(v: &str) -> Version {
        Version::parse(v).unwrap()
    }
    const APIS: &[OsApi] = &[
        OsApi { name: "bos.net", version: "2.1.0", oldest: "2.0.0", permissions: &[], summary: "" },
        OsApi { name: "bos.keystore", version: "1.3.0", oldest: "1.0.0", permissions: &[], summary: "" },
    ];

    #[test]
    fn nothing_declared_is_legacy_and_compatible() {
        let c = check(&[], &BTreeMap::new(), &os("0.2.16"), APIS);
        assert_eq!(c.status, CompatStatus::Legacy);
        assert!(c.is_ok());
        assert_eq!(c.text(), None);
    }

    #[test]
    fn a_required_version_inside_oldest_and_current_is_compatible() {
        for v in ["1.0.0", "1.2", "1.3.0", "1"] {
            assert_eq!(check(&[req("bos.keystore", v)], &BTreeMap::new(), &os("0.2.16"), APIS).status, CompatStatus::Ok, "{v}");
        }
        assert!(check(&[req("bos.net", "2.0.0"), req("bos.keystore", "1.0.0")], &eng(">=0.2.16 <0.4"), &os("0.2.16"), APIS).is_ok());
    }

    #[test]
    fn a_newer_api_or_an_unknown_one_needs_that_api() {
        let c = check(&[req("bos.net", "3.0.0")], &BTreeMap::new(), &os("0.2.16"), APIS);
        assert_eq!(c.text().as_deref(), Some("Needs bos.net 3.0.0"));
        let c = check(&[req("bos.net", "2.2.0"), req("bos.radio", "1.0.0")], &BTreeMap::new(), &os("0.2.16"), APIS);
        assert_eq!(c.needs, vec!["bos.net 2.2.0".to_string(), "bos.radio 1.0.0".to_string()]);
    }

    #[test]
    fn a_retired_api_version_needs_a_newer_build_of_the_app() {
        let c = check(&[req("bos.net", "1.0.0")], &BTreeMap::new(), &os("0.2.16"), APIS);
        assert_eq!(c.status, CompatStatus::Needs);
        assert!(c.needs[0].starts_with("a newer build of the app (bos.net 1.0.0 is retired"), "{:?}", c.needs);
    }

    /// PHONE-SYNC-LIVE-1: Calendar 0.4.x gated collections on `engines.battalionos >=0.2.20-dev.2`, which every phone (its own
    /// 0.1.x line) fails, so phones kept Calendar 0.3.x and never synced. `requires bos.collections` holds on both lines.
    #[test]
    fn collections_are_gated_by_the_api_not_the_desktop_version_line() {
        let phone = os("0.1.26");
        assert_eq!(check(&[], &eng(">=0.2.20-dev.2"), &phone, OS_APIS).status, CompatStatus::Needs);
        for v in ["0.1.0", "0.1.27-dev.1", "0.2.20-dev.9"] {
            assert!(check(&[req("bos.collections", "1.0.0")], &BTreeMap::new(), &os(v), OS_APIS).is_ok(), "{v}");
        }
        let older: Vec<OsApi> = OS_APIS.iter().filter(|a| a.name != "bos.collections").cloned().collect();
        assert_eq!(check(&[req("bos.collections", "1.0.0")], &BTreeMap::new(), &phone, &older).text().as_deref(), Some("Needs bos.collections 1.0.0"));
    }

    #[test]
    fn engines_says_the_lowest_os_that_fits() {
        assert_eq!(check(&[], &eng(">=0.3.0"), &os("0.2.16"), APIS).text().as_deref(), Some("Needs BattalionOS ≥ 0.3.0"));
        assert_eq!(check(&[], &eng(">=0.2.17 <0.4"), &os("0.2.16"), APIS).text().as_deref(), Some("Needs BattalionOS ≥ 0.2.17"));
        assert_eq!(check(&[], &eng("^0.4 || >=0.3.2"), &os("0.2.16"), APIS).text().as_deref(), Some("Needs BattalionOS ≥ 0.3.2"));
        assert_eq!(check(&[], &eng(">0.2"), &os("0.2.16"), APIS).text().as_deref(), Some("Needs BattalionOS ≥ 0.3.0"));
        let past = check(&[], &eng(">=0.1 <0.2"), &os("0.2.16"), APIS);
        assert_eq!(past.text().as_deref(), Some("Needs BattalionOS >=0.1 <0.2 (this is 0.2.16)"));
    }

    #[test]
    fn engines_reads_npm_spacing_and_a_prerelease_os_counts_as_its_release() {
        assert!(check(&[], &eng(">=0.2.16 <0.4"), &os("0.2.16-12345"), APIS).is_ok());
        assert!(check(&[], &eng(">= 0.2.16  < 0.4"), &os("0.3.9"), APIS).is_ok());
        assert!(!check(&[], &eng(">=0.2.16 <0.4"), &os("0.4.0"), APIS).is_ok());
        assert!(check(&[], &eng("*"), &os("9.9.9"), APIS).is_ok());
    }

    #[test]
    fn validation_names_the_bad_part() {
        assert!(validate(&[req("bos.net", "2")], &eng(">=0.2.16 <0.4")).is_ok());
        assert!(validate(&[req("Bos.Net", "2")], &BTreeMap::new()).unwrap_err().contains("API name"));
        assert!(validate(&[req("bos.net", "two")], &BTreeMap::new()).unwrap_err().contains("not major.minor.patch"));
        assert!(validate(&[], &eng(">=banana")).unwrap_err().contains("engines.battalionos"));
        let other: BTreeMap<String, String> = [("node".to_string(), "whatever".to_string())].into_iter().collect();
        assert!(validate(&[], &other).is_ok(), "another engine is ignored");
    }

    #[test]
    fn the_os_table_is_well_formed() {
        let mut seen = std::collections::BTreeSet::new();
        for a in OS_APIS {
            assert!(valid_api_name(a.name) && a.name.starts_with("bos."), "{}", a.name);
            assert!(seen.insert(a.name), "{} twice", a.name);
            let (v, o) = (Version::parse(a.version).unwrap(), Version::parse(a.oldest).unwrap());
            assert!(o <= v, "{}: oldest after current", a.name);
            assert_eq!(check(&[req(a.name, a.version)], &BTreeMap::new(), &os("0.2.16"), OS_APIS).status, CompatStatus::Ok);
        }
    }
}
