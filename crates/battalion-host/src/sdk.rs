// SPDX-License-Identifier: MPL-2.0
//! CRUD-7: the OS libraries every app page may load from its own origin (docs/crud/DESIGN.md, "The OS serves the library").
//!
//! The OS carries the built bundles of its SDK libraries and the page server answers them at
//! `/_bos/sdk/<lib>/<major>/<file>` inside the app's own origin: read-only, the same bytes for every app, no permission
//! (the page's `script-src 'self'` already covers its own origin). The major in the url is the library's API major, so an OS
//! that ships a breaking version serves it under a new number and an app keeps the one it was written for.
//!
//! An app always wins over this table: a file the app ships at the same path is served instead, and a page that imports its
//! own copy (`./lib/battalion-crud.js`) never asks for the OS one. This module knows libraries, not apps.

/// The url prefix of OS libraries inside an app origin.
pub const PREFIX: &str = "/_bos/sdk/";

/// One file of one OS library.
#[derive(Debug)]
pub struct SdkFile {
    pub lib: &'static str,
    /// The library's API major (not its package version): it changes only on a breaking change to what apps import.
    pub major: &'static str,
    pub name: &'static str,
    pub bytes: &'static [u8],
}

impl SdkFile {
    /// The url path of this file inside any app origin (`/_bos/sdk/crud/1/battalion-crud.js`).
    pub fn path(&self) -> String {
        format!("{PREFIX}{}/{}/{}", self.lib, self.major, self.name)
    }
}

/// Every OS library file. Adding a library or a second major is one entry each; nothing else changes.
pub const FILES: &[SdkFile] = &[
    SdkFile { lib: "crud", major: "1", name: "battalion-crud.js", bytes: include_bytes!("../../../packages/crud/dist/battalion-crud.js") },
    SdkFile { lib: "crud", major: "1", name: "battalion-crud.css", bytes: include_bytes!("../../../packages/crud/dist/battalion-crud.css") },
];

/// The file of `lib` at `major` named `name`.
pub fn file(lib: &str, major: &str, name: &str) -> Option<&'static SdkFile> {
    FILES.iter().find(|f| f.lib == lib && f.major == major && f.name == name)
}

/// The OS library file a request path names, if any (`/_bos/sdk/crud/1/battalion-crud.js?v=2`). Only an exact path matches:
/// no decoding, no `..`, no directory listing.
pub fn lookup(request_path: &str) -> Option<&'static SdkFile> {
    let path = request_path.split(['?', '#']).next().unwrap_or("");
    let rest = path.strip_prefix(PREFIX)?;
    let mut it = rest.split('/');
    let (lib, major, name) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() {
        return None;
    }
    file(lib, major, name)
}

/// The majors of `lib` this OS serves (oldest first, as listed).
pub fn majors(lib: &str) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = Vec::new();
    for f in FILES.iter().filter(|f| f.lib == lib) {
        if !v.contains(&f.major) {
            v.push(f.major);
        }
    }
    v
}

/// The `sdk` declarations of an app (`app.json` `"sdk": {"crud": "1"}`) this OS cannot serve, as `lib@major` (empty = all
/// served). `"own"` declares that the app ships its own copy and asks nothing of the OS.
pub fn unserved<'a>(declared: impl IntoIterator<Item = (&'a String, &'a String)>) -> Vec<String> {
    declared
        .into_iter()
        .filter(|(_, m)| m.as_str() != OWN)
        .filter(|(l, m)| !majors(l).contains(&m.as_str()))
        .map(|(l, m)| format!("{l}@{m}"))
        .collect()
}

/// The `sdk` value that declares an app's own copy of a library.
pub const OWN: &str = "own";

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn the_crud_bundle_is_served_at_its_versioned_path() {
        let f = lookup("/_bos/sdk/crud/1/battalion-crud.js").expect("served");
        assert_eq!(f.path(), "/_bos/sdk/crud/1/battalion-crud.js");
        assert!(f.bytes.len() > 10_000, "the built bundle, not a stub");
        assert!(lookup("/_bos/sdk/crud/1/battalion-crud.css?x=1").is_some());
        assert_eq!(majors("crud"), vec!["1"]);
    }

    #[test]
    fn nothing_else_matches() {
        for p in [
            "/_bos/sdk/crud/2/battalion-crud.js",
            "/_bos/sdk/crud/1/",
            "/_bos/sdk/crud/1",
            "/_bos/sdk/crud/1/../1/battalion-crud.js",
            "/_bos/sdk/crud/1/battalion-crud.js/x",
            "/_bos/sdk/crud/1/battalion%2dcrud.js",
            "/lib/battalion-crud.js",
            "_bos/sdk/crud/1/battalion-crud.js",
        ] {
            assert!(lookup(p).is_none(), "{p}");
        }
    }

    /// APP-COMPAT-1: every OS library is published as API `bos.sdk.<lib>`: its current major is the newest served, its oldest
    /// the oldest served.
    #[test]
    fn every_library_is_a_published_api() {
        let libs: std::collections::BTreeSet<&str> = FILES.iter().map(|f| f.lib).collect();
        for lib in libs {
            let api = battalion_app_api::compat::os_api(&format!("bos.sdk.{lib}")).unwrap_or_else(|| panic!("bos.sdk.{lib} is not in OS_APIS"));
            let m = majors(lib);
            assert_eq!(api.version.split('.').next(), m.iter().max_by_key(|x| x.parse::<u64>().unwrap_or(0)).copied(), "{lib}");
            assert_eq!(api.oldest.split('.').next(), m.iter().min_by_key(|x| x.parse::<u64>().unwrap_or(0)).copied(), "{lib}");
        }
        for api in battalion_app_api::OS_APIS.iter().filter(|a| a.name.starts_with("bos.sdk.")) {
            assert!(!majors(&api.name["bos.sdk.".len()..]).is_empty(), "{} names no library the OS serves", api.name);
        }
    }

    /// APP-COMPAT-1: every manifest permission belongs to exactly one published API.
    #[test]
    fn every_permission_belongs_to_one_api() {
        for p in battalion_app_api::manifest::PERMISSIONS {
            let n = battalion_app_api::OS_APIS.iter().filter(|a| a.permissions.contains(p)).count();
            assert_eq!(n, 1, "permission {p} is in {n} APIs");
        }
        for a in battalion_app_api::OS_APIS {
            for p in a.permissions {
                assert!(battalion_app_api::manifest::PERMISSIONS.contains(p), "{} lists unknown permission {p}", a.name);
            }
        }
    }

    #[test]
    fn declarations_name_what_the_os_cannot_serve() {
        let d: BTreeMap<String, String> = [("crud", "1"), ("charts", "1"), ("forms", "own")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        assert_eq!(unserved(&d), vec!["charts@1".to_string()]);
    }
}
