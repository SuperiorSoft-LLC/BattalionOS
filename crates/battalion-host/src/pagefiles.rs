// SPDX-License-Identifier: MPL-2.0
//! The rules every app page server follows, whatever serves it (the desktop's loopback page server, `battalion-desktop`
//! `serve.rs`; bos-server's app hosts, WEB-5): which file a request names (never outside the app's folder), the page's
//! Content-Security-Policy, and the OS scrollbar style put first in an HTML page. Moved here from the desktop (WEB-5) so both
//! hosts serve pages by one copy of the rules.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    BadEncoding,
    Traversal,
    Missing,
    Outside,
}

fn pct_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Map a request path to a file under `root`, or refuse. Refuses `..`, backslashes, drive letters,
/// NUL, double-encoding and anything whose real path leaves `root` (symlinks, junctions).
pub fn resolve(root: &Path, request_path: &str) -> Result<PathBuf, Refused> {
    let path = request_path.split(['?', '#']).next().unwrap_or("");
    let dec = pct_decode(path).ok_or(Refused::BadEncoding)?;
    // Decoding again must change nothing: no %252e%252e tricks.
    if dec.contains('%') {
        return Err(Refused::BadEncoding);
    }
    if dec.contains('\\') || dec.contains('\0') || dec.contains(':') {
        return Err(Refused::Traversal);
    }
    let rel = dec.trim_start_matches('/');
    let mut p = root.to_path_buf();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(n) => p.push(n),
            Component::CurDir => {}
            _ => return Err(Refused::Traversal),
        }
    }
    let real = p.canonicalize().map_err(|_| Refused::Missing)?;
    let real_root = root.canonicalize().map_err(|_| Refused::Missing)?;
    if !real.starts_with(&real_root) {
        return Err(Refused::Outside);
    }
    if real.is_dir() {
        return Err(Refused::Missing);
    }
    Ok(real)
}

/// The page's Content-Security-Policy: its own origin, plus (when given) the app's own url for everything the app serves to its
/// page (its scripts, which is how code the app serves reaches the page; styles; images; fonts; fetch; its socket).
pub fn csp_for(connect: &[String], app_url: Option<&str>) -> String {
    let clean = |u: &str| !u.contains([';', '\r', '\n', ',', ' ']);
    let app = app_url.map(|u| u.trim_end_matches('/')).filter(|u| clean(u));
    let list = |base: &str, extra: &[&str]| {
        let mut s = String::from(base);
        for e in app.iter().copied().chain(extra.iter().copied()) {
            s.push(' ');
            s.push_str(e);
        }
        s
    };
    let ws = app.map(|u| u.replacen("http", "ws", 1));
    let mut connect_src = list("connect-src 'self'", &ws.iter().map(String::as_str).collect::<Vec<_>>());
    for u in connect.iter().filter(|u| !u.contains([';', '\r', '\n', ','])) {
        connect_src.push(' ');
        connect_src.push_str(u);
    }
    [
        "default-src 'self'".to_string(),
        // REMOTE-APPS-1: `blob:` is code the page made itself (a module it put together, a worker), as any web host lets it; markup alone
        // cannot make one. Still no inline script and no `eval`.
        list("script-src 'self'", &["blob:"]),
        list("style-src 'self' 'unsafe-inline'", &[]),
        // BUG-HUNT-2: `blob:` is a picture the page made itself from bytes it already has (Files' preview of a picture); no other origin.
        list("img-src 'self' data: blob:", &[]),
        list("font-src 'self' data:", &[]),
        connect_src,
    ]
    .join("; ")
}

/// SCROLL-1: the OS default scrollbar style, the same for every app page (see scrollbars.css for the override rules).
pub const OS_SCROLLBARS_CSS: &str = include_str!("scrollbars.css");

/// An app page with the OS scrollbar style as the first thing in its `<head>` (or the very first thing when it has no
/// head), so every style of the app comes later and, being outside the `bos-default` layer, wins.
pub fn with_os_scrollbars(page: &[u8]) -> Vec<u8> {
    first_in_head(page, &format!("<style data-bos=\"scrollbars\">{OS_SCROLLBARS_CSS}</style>"))
}

/// TUNNEL-APPS-1: the one script the OS puts in a `sandbox` page (bos-server). Such a page has an opaque origin and no browser storage,
/// and there even `typeof localStorage` throws, so an app that asks whether it has storage stopped with a blank page. This makes the
/// answer `undefined`. The page's policy names it by its hash; no other inline script runs.
pub const NO_STORAGE_JS: &str = r#"for(const k of["localStorage","sessionStorage"])Object.defineProperty(window,k,{value:undefined})"#;

/// A `sandbox` page with [`NO_STORAGE_JS`] before every script of its own.
pub fn with_no_storage(page: &[u8]) -> Vec<u8> {
    first_in_head(page, &format!("<script data-bos=\"no-storage\">{NO_STORAGE_JS}</script>"))
}

/// REMOTE-APPS-1: the one script the OS puts in a page at an address of its own. The page is in a frame of another site (the desktop's),
/// and there a browser keeps a cookie only when it says so (`SameSite=None; Secure`), which no ordinary page does: what it set by
/// `document.cookie` was lost. Kept twice and read once, as the cookies of the app's program are (`battalion-server` `apphost.rs` `KEPT`).
pub const OWN_COOKIES_JS: &str = r#"if(isSecureContext){const p=Document.prototype,d=Object.getOwnPropertyDescriptor(p,"cookie");Object.defineProperty(p,"cookie",{...d,get(){return[...new Set(d.get.call(this).split("; "))].join("; ")},set(v){const c=String(v).replace(/;\s*(samesite|secure|partitioned|domain)\b[^;]*/gi,"")+";Secure;SameSite=None";d.set.call(this,c+";Partitioned");d.set.call(this,c)}})}"#;

/// A page at an address of its own, with [`OWN_COOKIES_JS`] before every script of its own.
pub fn with_own_cookies(page: &[u8]) -> Vec<u8> {
    first_in_head(page, &format!("<script data-bos=\"own-cookies\">{OWN_COOKIES_JS}</script>"))
}

/// Policy `csp` with the OS's one inline script `js` let run, named by its hash.
pub fn csp_with_script(csp: &str, js: &str) -> String {
    use base64::Engine;
    use sha2::Digest;
    let hash = base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(js));
    csp.replacen("script-src 'self'", &format!("script-src 'self' 'sha256-{hash}'"), 1)
}

/// `tag` as the first thing in the page's `<head>` (no head: after the doctype, else at the start).
fn first_in_head(page: &[u8], tag: &str) -> Vec<u8> {
    let lower = String::from_utf8_lossy(page).to_ascii_lowercase();
    // After `<head ...>` when there is one; else after the doctype; else at the start.
    let at = match lower.find("<head") {
        Some(i) if lower[i + 5..].starts_with(|c: char| c == '>' || c.is_ascii_whitespace()) => lower[i..].find('>').map(|j| i + j + 1),
        _ => None,
    }
    .or_else(|| lower.trim_start().starts_with("<!doctype").then(|| lower.find('>').map(|j| j + 1)).flatten())
    .unwrap_or(0);
    let mut out = Vec::with_capacity(page.len() + tag.len());
    out.extend_from_slice(&page[..at]);
    out.extend_from_slice(tag.as_bytes());
    out.extend_from_slice(&page[at..]);
    out
}


/// WEB-5: what a request path of an app page names, in the order every page server uses: a file under `root`; when missing there,
/// the same path under `page_dir` (the entry page's folder; a page built with root-absolute urls); when still missing, an OS
/// library (`/_bos/sdk/...`, CRUD-7: the app always wins).
pub enum PageFile {
    File(PathBuf),
    Sdk(&'static crate::sdk::SdkFile),
}

pub fn page_file(root: &Path, page_dir: Option<&Path>, target: &str) -> Result<PageFile, Refused> {
    let found = match resolve(root, target) {
        Err(Refused::Missing) => page_dir.map(|d| resolve(&root.join(d), target)).unwrap_or(Err(Refused::Missing)),
        other => other,
    };
    match found {
        Ok(p) => Ok(PageFile::File(p)),
        Err(Refused::Missing) => crate::sdk::lookup(target).map(PageFile::Sdk).ok_or(Refused::Missing),
        Err(e) => Err(e),
    }
}
