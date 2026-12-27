// SPDX-License-Identifier: MPL-2.0
//! WEB-5: app pages in a browser (docs/web-version.md 1.4, 8 "WEB-5", 9.2). The shell shows every app's page in an iframe, as
//! on the desktop (`AppFrames.tsx`, `frames.ts`: the frame is the app, messages only); this module says where that page lives
//! and serves it.
//!
//! - **`subdomain`**: each (user, app) is its own origin, `<app>--<uid>.<host>` (`*.localhost` on this PC needs no DNS). The
//!   browser keeps every person's and every app's storage apart, and the session cookie (host-only on `<host>`, no `Domain`)
//!   is never sent there. An app host serves the app's files and its own program ([`crate::apphost`]), never a route or a cookie of the shell.
//! - **`sandbox`** (no wildcard DNS yet): the page is served under `<host>/apps/<uid>/<app>/` with a CSP `sandbox` (an opaque
//!   origin, even when opened on its own: it can never read the shell's cookie or call `/v1` as the person), shown in an
//!   iframe with `sandbox="allow-scripts allow-forms"`. An opaque origin has no browser storage, so an app whose manifest says
//!   `ui.storage` is refused with a message, never run with its data silently lost.
//! - **`auto`** (the default): `subdomain` when the shell's host is a loopback name, else `sandbox`.
//!
//! A host or path naming a person who is not in the registry, or an app that is not installed with a page, is refused with the
//! same answer. `os_app_page` (the shell's call for a frame's page) is answered here, because only the gateway knows the host
//! the browser reached it by; the desktop answers it from its own page server (`battalion-desktop` `os_app_page`).

use crate::apphost;
use crate::gateway::{host_allowed, Shared};
use crate::http::{self, Body, Reply, Request};
use crate::settings::WebSettings;
use battalion_host::pagefiles::{self, PageFile, Refused};
use battalion_host::shell::{access, manifest, ShellCtx, ShellError};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Between the app id and the person's id in an app host's first label.
pub const SEP: &str = "--";
/// Where `sandbox` pages are served on the shell's own host: `/apps/<uid>/<app>/...`.
pub const SANDBOX_PREFIX: &str = "/apps/";
/// The iframe `sandbox` flags of a `sandbox` page, and the CSP `sandbox` directive its answers carry: scripts and forms, nothing
/// else (no same-origin, so no storage, no cookie; no top navigation; no popups).
pub const SANDBOX_FLAGS: &str = "allow-scripts allow-forms";
/// The longest DNS label (RFC 1035): `<app>--<uid>` must fit in one.
const DNS_LABEL_MAX: usize = 63; // not-a-limit: DNS label length (RFC 1035)

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Subdomain,
    Sandbox,
}

/// Where a shell call came from: the `Host` its page named and whether the page is `https` (its `Origin`).
#[derive(Clone, Debug, Default)]
pub struct Site {
    pub host: String,
    pub https: bool,
    /// SWITCH-2: the request came through a paired computer's desktop tunnel (its app pages are then `sandbox` ones, on the same
    /// host, so they travel the tunnel too). Taken from the header alone: it can only make the stricter mode apply.
    pub tunnel: bool,
    /// TUNNEL-APPS-1: what the near computer gave to make this tunnel sign-in's app page addresses from
    /// ([`battalion_host::peertunnel::app_key`]). `None`: not through the tunnel, or the near computer is an older one.
    pub app_key: Option<String>,
    /// REMOTE-APPS-1: the near computer serves apps at addresses of their own ([`crate::apphost`]). An older one does not: its apps are
    /// `sandbox` ones.
    pub app_hosts: bool,
}

impl Site {
    pub fn of(req: &Request) -> Site {
        let tunnel = req.header(battalion_host::peertunnel::GATEWAY_HEADER).is_some();
        Site {
            host: req.header("host").unwrap_or("localhost").to_string(),
            https: req.header("origin").is_some_and(|o| o.to_ascii_lowercase().starts_with("https://")),
            tunnel,
            app_key: req.header(battalion_host::peertunnel::APP_KEY_HEADER).filter(|_| tunnel).map(String::from),
            app_hosts: tunnel && req.header(battalion_host::peertunnel::APP_HOSTS_HEADER).is_some(),
        }
    }
}

impl Site {
    /// The origin of the page the call came from.
    pub fn origin(&self) -> String {
        format!("{}://{}", if self.https { "https" } else { "http" }, self.host.to_ascii_lowercase())
    }
}

/// PAIR-FIX-1: the query field of an app page's address that ties it to the session it was opened in.
pub(crate) const SESSION_FIELD: &str = "bos-in";

/// The value of [`SESSION_FIELD`] for app `app` in the session of `hash`. The app's page sees it: it signs nobody in, is of no use
/// for another app, and only decides who may frame this page.
pub(crate) fn page_token(hash: &str, app: &str) -> String {
    crate::sessions::hash_of(&format!("bos-app-page\0{hash}\0{app}"))
}

/// PAIR-FIX-1: the one origin, besides this server's own, that may frame this page of `uid`'s app `app`: the window of the paired
/// computer whose session opened it. `None` (today's header) for every other session, for an address without the field, and once
/// that session, its pairing or the pairing's `desktop` switch is gone.
pub(crate) fn opener_of(shared: &Shared, uid: &str, app: &str, token: &str) -> Option<String> {
    shared.shell.core.peers.opener_origin(uid, session_of(shared, uid, app, token)?.opener.as_ref()?)
}

/// The live, unlocked session of `uid` that `token` ([`page_token`]) of app `app` was made in, its person still here.
fn session_of(shared: &Shared, uid: &str, app: &str, token: &str) -> Option<crate::sessions::Row> {
    let row = shared.sessions.unlocked(shared.sessions.now()).into_iter().find(|r| r.uid == uid && crate::sessions::same(page_token(&r.hash, app).as_bytes(), token.as_bytes()))?;
    crate::signin::resolve(shared, &row)?;
    Some(row)
}

/// REVIEW-REMOTE-1: the far half of an app address' cookie ([`crate::apphost::COOKIE`]) for app `app` in the session of `hash`. Never
/// [`page_token`]: that one stays readable in the page's address ([`SESSION_FIELD`]), and this one opens the app's program.
pub(crate) fn cookie_token(hash: &str, app: &str) -> String {
    crate::sessions::hash_of(&format!("bos-app-cookie\0{hash}\0{app}"))
}

/// The live session of `uid`, a locked one too, that `token` ([`cookie_token`]) of app `app` was made in, its person still here.
pub(crate) fn live_session_of(shared: &Shared, uid: &str, app: &str, token: &str) -> Option<crate::sessions::Row> {
    let row = shared.sessions.live(shared.sessions.now()).into_iter().find(|r| r.uid == uid && crate::sessions::same(cookie_token(&r.hash, app).as_bytes(), token.as_bytes()))?;
    crate::signin::resolve(shared, &row)?;
    Some(row)
}

/// TUNNEL-APPS-1: an app page's address through a paired computer's link: `/apps/~<near>.<far>/<uid>/<app>/<file>`. The page is
/// sandboxed, so what it loads is asked for without a cookie; its address (its files' are relative to it) says instead who may:
/// `near` ([`battalion_host::peertunnel::app_token`]) is checked by the near computer against its tunnel sign-in, `far`
/// ([`page_token`], empty with login off) by this one against the session. Good for that app's files, read only, while both last.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LinkPath<'a> {
    pub near: &'a str,
    pub far: &'a str,
    pub uid: &'a str,
    pub app: &'a str,
    pub file: &'a str,
}

impl LinkPath<'_> {
    /// SESSION-END-2: is it the app's own process part that is meant, and not a file of its page ([`crate::procproxy`])?
    pub fn is_call(&self) -> bool {
        self.file.starts_with(battalion_host::peertunnel::PROC_SEGMENT)
    }
    /// Was it made in the session of `hash` (`None`: login off)?
    pub fn of_session(&self, hash: Option<&str>) -> bool {
        crate::sessions::same(self.far.as_bytes(), hash.map(|h| page_token(h, self.app)).unwrap_or_default().as_bytes())
    }
}

/// The part of an app page's address that says who may, through a link (`~<near>.<far>/`); empty without one. `session`: the hash of
/// the session it is for.
fn link_part(site: &Site, session: Option<&str>, uid: &str, id: &str) -> String {
    match &site.app_key {
        Some(key) => format!("{LINK_MARK}{}.{}/", battalion_host::peertunnel::app_token(key, uid, id), session.map(|h| page_token(h, id)).unwrap_or_default()),
        None => String::new(),
    }
}

/// What a link page's first segment starts with (no person's id does).
const LINK_MARK: &str = "~";

pub(crate) fn link_path(path: &str) -> Option<LinkPath<'_>> {
    let mut parts = path.strip_prefix(SANDBOX_PREFIX)?.strip_prefix(LINK_MARK)?.splitn(4, '/');
    let (near, far) = parts.next()?.split_once('.')?;
    Some(LinkPath { near, far, uid: parts.next()?, app: parts.next()?, file: parts.next()? })
}

/// TUNNEL-APPS-1: the near window of a desktop on tunnel host `host` (`peer-<id>.<name>[:port]`), as `frame-ancestors` sources: for a
/// near computer too old to name its window. The tunnel's cookie needs https, or this machine.
pub(crate) fn near_window(host: &str) -> Option<String> {
    let (name, port) = split_host(host);
    let (_, base) = name.split_once('.')?;
    Some(if base == "localhost" { format!("http://localhost{port} http://127.0.0.1{port}") } else { format!("https://{base}{port}") })
}

/// `name[:port]` split into the lower-case name and the `:port` part (`""` when none). `[::1]:8080` -> (`[::1]`, `:8080`).
pub fn split_host(host: &str) -> (String, &str) {
    if host.starts_with('[') {
        let end = host.find(']').map(|i| i + 1).unwrap_or(host.len());
        return (host[..end].to_ascii_lowercase(), &host[end..]);
    }
    match host.rsplit_once(':') {
        Some((n, p)) if !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()) => (n.to_ascii_lowercase(), &host[n.len()..]),
        _ => (host.to_ascii_lowercase(), ""),
    }
}

fn is_loopback_name(name: &str) -> bool {
    matches!(name, "localhost" | "127.0.0.1" | "[::1]")
}

fn is_ip(name: &str) -> bool {
    name.starts_with('[') || name.parse::<std::net::IpAddr>().is_ok()
}

/// The mode for a shell reached on host name `name` (`web.appOrigins`).
pub fn mode(s: &WebSettings, name: &str) -> Result<Mode, ShellError> {
    match s.app_origins.trim() {
        "subdomain" => Ok(Mode::Subdomain),
        "sandbox" => Ok(Mode::Sandbox),
        "auto" | "" => Ok(if is_loopback_name(name) { Mode::Subdomain } else { Mode::Sandbox }),
        other => Err(ShellError::new("not_available", format!("This server is not set up to show apps: its setting for app addresses, '{other}', is not one it knows. Ask the person who runs it."))),
    }
}

/// SWITCH-2: [`mode`] for a page that came through a paired computer's desktop tunnel (`tunnel`): always `sandbox`.
pub fn mode_at(s: &WebSettings, name: &str, tunnel: bool) -> Result<Mode, ShellError> {
    if tunnel {
        return Ok(Mode::Sandbox);
    }
    mode(s, name)
}

/// The name app hosts hang under for a shell on `name`: a loopback address has no subdomains, so its apps use `localhost`
/// (a browser resolves `*.localhost` to loopback); another IP address has none at all.
pub(crate) fn app_base(name: &str) -> Option<String> {
    if matches!(name, "127.0.0.1" | "[::1]") {
        Some("localhost".into())
    } else if is_ip(name) {
        None
    } else {
        Some(name.to_string())
    }
}

/// The installed page of app `id`: its version folder, manifest and entry.
struct Installed {
    version: String,
    vdir: PathBuf,
    manifest: battalion_app_api::Manifest,
    entry: String,
}

fn installed_page(paths: &battalion_host::Paths, id: &str) -> Result<Installed, String> {
    let cur = manifest::installed(paths, id)?;
    let vdir = paths.content_dir(id, &cur.version).map_err(|e| e.0)?;
    let m = manifest::manifest_in(&vdir)?;
    let entry = m.ui.as_ref().ok_or_else(|| format!("app '{id}' has no page"))?.entry.trim_start_matches('/').to_string();
    Ok(Installed { version: cur.version, vdir, manifest: m, entry })
}

/// WEB-APPS-1: `os_open_app_window {id}` on a server. The desktop's command (DESKTOP_ONLY) brings its native main window to the
/// front and emits `os://app-open`; a browser has no native window, so the gateway answers it: the same checks (the caller may
/// open apps, the id is valid, the app is installed for them and has a page), then `os://app-open` to the caller's shell window,
/// which opens the app's frame (`os_app_page`). Nothing is started here, as on the desktop: the shell starts a stopped app.
pub(crate) fn open(shared: &Shared, ctx: &ShellCtx, args: &Value) -> Result<Value, ShellError> {
    access::authorize_os(&ctx.label, &ctx.principal, "os_open_app_window")?;
    let id = args.get("id").and_then(Value::as_str).ok_or_else(|| ShellError::new("bad_args", "argument 'id': a string is needed"))?;
    access::app_label(id)?;
    shared.shell.core.armory.ensure_visible(id, &ctx.principal).map_err(|_| ShellError::new("not_found", format!("app '{id}' is not installed")))?;
    installed_page(&ctx.principal.scoped(&shared.shell.core.paths), id).map_err(|e| ShellError::new("not_found", e))?;
    // UNIFY-WEB-2: the caller's side only: inside the desktop (browser access) the desktop's own window does not open it too.
    shared.shell.emit_caller(ctx, battalion_host::shell::events::APP_OPEN, id);
    Ok(Value::Null)
}

/// REMOTE-APPS-1: the origin of `uid`'s app `id` for a shell reached at `site`, when its apps have addresses of their own; `None`: they
/// are `sandbox` pages. Through a link the near computer decides; there a name too long for one host label falls back to the sandbox.
fn own_origin(shared: &Shared, site: &Site, uid: &str, id: &str) -> Result<Option<String>, ShellError> {
    let (name, port) = split_host(&site.host);
    let scheme = if site.https { "https" } else { "http" };
    let label = format!("{id}{SEP}{uid}");
    if site.tunnel {
        let Some((peer, base)) = name.split_once('.').filter(|_| site.app_hosts && site.app_key.is_some()) else { return Ok(None) };
        let label = format!("{peer}{SEP}{label}");
        return Ok((label.len() <= DNS_LABEL_MAX).then(|| format!("{scheme}://{label}.{base}{port}")));
    }
    if mode(&shared.settings, &name)? == Mode::Sandbox {
        return Ok(None);
    }
    let base = app_base(&name).ok_or_else(|| ShellError::new("not_available", format!("app pages need a host name, and this shell was opened at the address {name}: open it at its name (localhost on this PC)")))?;
    if label.len() > DNS_LABEL_MAX {
        return Err(ShellError::new("not_available", format!("the app host '{label}' is longer than a host name part may be")));
    }
    Ok(Some(format!("{scheme}://{label}.{base}{port}")))
}

/// SRV-WORKER-1: the base url of app `id`'s page origin for person `uid` on a shell reached at `site` (no trailing slash), and the
/// mode: `http(s)://<id>--<uid>.<base><port>` (subdomain) or `http(s)://<host>/apps/<uid>/<id>` (sandbox). The process-part proxy
/// serves under it. `session`: the caller's, which an address through a paired computer's link names ([`LinkPath`]).
pub(crate) fn app_base_url(shared: &Shared, site: &Site, session: Option<&str>, uid: &str, id: &str) -> Result<(String, Mode), ShellError> {
    let scheme = if site.https { "https" } else { "http" };
    Ok(match own_origin(shared, site, uid, id)? {
        Some(origin) => (origin, Mode::Subdomain),
        None => (format!("{scheme}://{}{SANDBOX_PREFIX}{}{uid}/{id}", site.host, link_part(site, session, uid, id)), Mode::Sandbox),
    })
}

/// `os_app_page {id}` on a server: `{id, version, origin, url, sandbox?, migrated}`. `origin` is the one the frame's messages must
/// come from (`"null"` for a sandbox page: an opaque origin); `sandbox` (when set) is the iframe's `sandbox` attribute. `session`:
/// the hash of the calling session; one opened in a paired computer's window gets its pages tied to it ([`opener_of`]).
pub(crate) fn page(shared: &Shared, ctx: &ShellCtx, site: &Site, session: Option<&str>, args: &Value) -> Result<Value, ShellError> {
    access::authorize_os(&ctx.label, &ctx.principal, "os_app_page")?;
    let id = args.get("id").and_then(Value::as_str).ok_or_else(|| ShellError::new("bad_args", "argument 'id': a string is needed"))?;
    access::app_label(id)?;
    // UR-5B: another person's private install reads as not installed (its existence does not leak).
    shared.shell.core.armory.ensure_visible(id, &ctx.principal).map_err(|_| ShellError::new("not_found", format!("app '{id}' is not installed")))?;
    let paths = ctx.principal.scoped(&shared.shell.core.paths);
    let p = installed_page(&paths, id).map_err(|e| ShellError::new("not_found", e))?;
    let uid = ctx.principal.uid.as_str();
    let scheme = if site.https { "https" } else { "http" };
    let own = own_origin(shared, site, uid, id)?;
    let sandboxed = own.is_none();
    let (origin, url, sandbox) = match own {
        Some(origin) => {
            let url = format!("{origin}/{}", p.entry);
            (origin, url, None)
        }
        None => {
            if p.manifest.ui.as_ref().is_some_and(|u| u.storage) {
                return Err(ShellError::new(
                    "not_available",
                    format!(
                        "{} keeps its data in the browser, and this server cannot give it a place for that yet. It opens here once the server has a web address for each app (a wildcard DNS name). Ask the person who runs the server.",
                        p.manifest.name
                    ),
                ));
            }
            let who = link_part(site, session, uid, id);
            ("null".to_string(), format!("{scheme}://{}{SANDBOX_PREFIX}{who}{uid}/{id}/{}", site.host, p.entry), Some(SANDBOX_FLAGS))
        }
    };
    // An address through the link names its session already: in its path, or in the ticket below.
    let opened = session.filter(|_| site.app_key.is_none()).and_then(|h| shared.sessions.peek_hash(h, shared.sessions.now())).filter(|r| r.opener.as_ref().is_some_and(|o| o.origin.is_some()));
    let mut fields: Vec<String> = opened.map(|r| format!("{SESSION_FIELD}={}", page_token(&r.hash, id))).into_iter().collect();
    // REMOTE-APPS-1: the address is traded for a cookie where it opens more than files everyone gets: the app's own program, or anything
    // through the link. With login off a program is as open here as it is on this machine.
    if !sandboxed && (site.tunnel || (session.is_some() && has_program(shared, id))) {
        fields.extend(apphost::enter_field(shared, site.app_key.as_deref(), session, uid, id));
    }
    let url = if fields.is_empty() { url } else { format!("{url}?{}", fields.join("&")) };
    // AUDIT-FIX-1: the COLL-SYNC-8 migration runs on every app open, before the frame gets its url.
    let migrated = manifest::migrate_collections(&paths, id, &p.manifest);
    let mut v = json!({"id": id, "version": p.version, "origin": origin, "url": url, "migrated": migrated.iter().map(|(t, x)| json!({"title": t, "text": x})).collect::<Vec<_>>()});
    if let Some(f) = sandbox {
        v["sandbox"] = json!(f);
    }
    Ok(v)
}

/// May person `uid` (a row of `users`) see installed app `app` with a page? UR-5B's rule (`Armory::visible_to`): a system-wide
/// install is everyone's; a private one is its installer's, and visible to whoever holds `os.apps.install`.
fn visible(shared: &Shared, users: &battalion_host::userreg::Users, uid: &str, app: &str) -> bool {
    let paths = &shared.shell.core.paths;
    let Some(user) = users.users.iter().find(|u| u.id == uid) else { return false };
    if !battalion_app_api::manifest::valid_id(app) || installed_page(paths, app).is_err() {
        return false;
    }
    let Ok(Some(cur)) = paths.current_json(app).map_err(|_| ()).and_then(|f| battalion_host::Current::load(&f).map_err(|_| ())) else { return false };
    cur.owner.as_deref().is_none_or(|o| o == uid)
        || battalion_host::userreg::load_roles(&paths.system()).is_ok_and(|r| r.has_right(&user.role, "os.apps.install"))
}

fn registry(shared: &Shared) -> Option<battalion_host::userreg::Users> {
    battalion_host::userreg::load_users(&shared.shell.core.paths.system()).ok()
}

/// The (app, person) an app host's first label names: the one split at a `--` whose person is in the registry and may see that
/// installed app. None when no split, or more than one, names such a pair.
pub(crate) fn pair_of(shared: &Shared, label: &str) -> Option<(String, String)> {
    let users = registry(shared)?;
    let mut found = label.match_indices(SEP).map(|(i, _)| (&label[..i], &label[i + SEP.len()..])).filter(|(app, uid)| visible(shared, &users, uid, app));
    let one = found.next()?;
    found.next().is_none().then(|| (one.0.to_string(), one.1.to_string()))
}

pub(crate) fn person_and_app(shared: &Shared, uid: &str, app: &str) -> bool {
    registry(shared).is_some_and(|users| visible(shared, &users, uid, app))
}

pub(crate) fn no_page() -> Reply {
    Reply::error("not_found", "no app page here")
}

/// The OS icon, served at `/favicon.ico` by the shell and by an app host (the tab icon; no browser request ends in a 404).
pub(crate) fn favicon() -> Reply {
    Reply { status: http::OK, content_type: "image/png", body: Body::Bytes(include_bytes!("../../battalion-desktop/icons/32x32.png").to_vec()), headers: vec![("Cache-Control", "public, max-age=86400".to_string())] }
}

/// The origins a shell on `base[:port]` may have, which alone may frame an app page (CSP `frame-ancestors`).
/// `opener`: the one more ([`opener_of`]).
pub(crate) fn ancestors(s: &WebSettings, base: &str, port: &str, opener: Option<String>) -> String {
    let mut list = vec!["'self'".to_string()];
    if base == "localhost" {
        // Chromium rejects a bracketed IPv6 host in `frame-ancestors` ("does not support the source expression"), so `[::1]` is not listed.
        for n in ["localhost", "127.0.0.1"] {
            list.push(format!("http://{n}{port}"));
        }
    } else {
        list.push(format!("http://{base}{port}"));
        list.push(format!("https://{base}{port}"));
    }
    list.extend(s.public_origins.iter().filter(|o| !o.contains([';', ',', ' ', '\r', '\n'])).cloned());
    list.extend(opener);
    format!("frame-ancestors {}", list.join(" "))
}

/// Serve `target` of app `app`'s installed page with policy `csp` (the app's own, plus the caller's extra directives).
fn serve_page(shared: &Shared, app: &str, target: &str, extra: &str, sandbox: bool) -> Reply {
    let Ok(p) = installed_page(&shared.shell.core.paths, app) else { return no_page() };
    let ui = p.manifest.ui.as_ref();
    let page_dir = Path::new(&p.entry).parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf);
    let mut csp = format!("{}; {extra}", pagefiles::csp_for(ui.map(|u| u.connect.as_slice()).unwrap_or(&[]), None));
    if sandbox {
        csp = pagefiles::csp_with_script(&csp, pagefiles::NO_STORAGE_JS);
        csp.push_str(&format!("; sandbox {SANDBOX_FLAGS}"));
    } else {
        csp = pagefiles::csp_with_script(&csp, pagefiles::OWN_COOKIES_JS);
    }
    let mut headers = vec![("Content-Security-Policy", csp)];
    if sandbox {
        // An opaque-origin page loads its module scripts with CORS: they are the app's public files, served without credentials.
        headers.push(("Access-Control-Allow-Origin", "*".to_string()));
    }
    let (content_type, body) = match pagefiles::page_file(&p.vdir, page_dir.as_deref(), target) {
        Ok(PageFile::Sdk(f)) => (http::content_type(Path::new(f.name)), Body::Bytes(f.bytes.to_vec())),
        Ok(PageFile::File(f)) => {
            let ct = http::content_type(&f);
            if ct.starts_with("text/html") {
                match std::fs::read(&f) {
                    Ok(b) if sandbox => (ct, Body::Bytes(pagefiles::with_no_storage(&pagefiles::with_os_scrollbars(&b)))),
                    Ok(b) => (ct, Body::Bytes(pagefiles::with_own_cookies(&pagefiles::with_os_scrollbars(&b)))),
                    Err(_) => return no_page(),
                }
            } else {
                match std::fs::File::open(&f).and_then(|h| h.metadata().map(|m| (h, m.len()))) {
                    Ok((h, len)) => (ct, Body::File(h, len)),
                    Err(_) => return no_page(),
                }
            }
        }
        Err(Refused::Missing) => return Reply::error("not_found", "no such file"),
        Err(_) => return Reply::error("denied", "refused"),
    };
    Reply { status: http::OK, content_type, body, headers }
}

/// REMOTE-APPS-1: has app `app` a program of its own (a process part for this computer)?
pub(crate) fn has_program(shared: &Shared, app: &str) -> bool {
    installed_page(&shared.shell.core.paths, app).is_ok_and(|p| p.manifest.process.contains_key(&battalion_host::supervisor::platform_key()))
}

/// The policy of a page at the app's own address: the app's, and who may frame it (`framers`).
pub(crate) fn own_csp(shared: &Shared, app: &str, framers: &str) -> String {
    let connect = installed_page(&shared.shell.core.paths, app).ok().and_then(|p| p.manifest.ui.map(|u| u.connect)).unwrap_or_default();
    format!("{}; {framers}", pagefiles::csp_for(&connect, None))
}

/// `target` of app `app` at its own address ([`crate::apphost`]). `/` is its entry page, as on any web host.
pub(crate) fn serve_own(shared: &Shared, app: &str, target: &str, framers: &str) -> Reply {
    if target != "/" {
        return serve_page(shared, app, target, framers, false);
    }
    let Ok(p) = installed_page(&shared.shell.core.paths, app) else { return no_page() };
    serve_page(shared, app, &format!("/{}", p.entry), framers, false)
}

/// A request for a sandbox page (`/apps/<uid>/<app>/...` on the shell's host), or None when the path is not one. Only served in
/// `sandbox` mode. Its `Origin`, when sent, is the shell's host or `null` (the opaque page loading its own module scripts).
pub(crate) fn sandbox_route(req: &Request, shared: &Shared) -> Option<Reply> {
    let rest = req.path.strip_prefix(SANDBOX_PREFIX)?;
    let s = &shared.settings;
    let host = req.header("host").unwrap_or("");
    let tunneled = crate::tunnel::tunneled(req, shared);
    if !tunneled && !host_allowed(host, s) {
        return Some(Reply::error("host", format!("this server does not answer to '{host}'")));
    }
    if let Some(o) = req.header("origin") {
        let same = o == "null" || o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")).is_some_and(|o| o.eq_ignore_ascii_case(host));
        if !same {
            return Some(Reply::error("origin", "a page of another origin may not call this server"));
        }
    }
    let (name, port) = split_host(host);
    if mode_at(s, &name, tunneled).ok() != Some(Mode::Sandbox) {
        return Some(no_page());
    }
    if req.method != "GET" && req.method != "HEAD" {
        return Some(Reply::error("method_not_allowed", "app pages are files (GET)"));
    }
    let (uid, app, file, token) = if rest.starts_with(LINK_MARK) {
        // TUNNEL-APPS-1: the near computer checked its half; here the request must be the tunnel's, and the session still open.
        let Some(l) = link_path(&req.path).filter(|_| tunneled) else { return Some(no_page()) };
        if shared.gate() && !session_of(shared, l.uid, l.app, l.far).is_some_and(|row| crate::signin::invited(shared, &row)) {
            return Some(no_page());
        }
        (l.uid, l.app, l.file, Some(l.far))
    } else {
        let mut parts = rest.splitn(3, '/');
        let (Some(uid), Some(app)) = (parts.next(), parts.next()) else { return Some(no_page()) };
        (uid, app, parts.next().unwrap_or(""), req.query(SESSION_FIELD))
    };
    if !person_and_app(shared, uid, app) {
        return Some(no_page());
    }
    let target = format!("/{file}");
    // SWITCH-2: through the tunnel the page is framed by the far shell on the tunnel host, inside the near shell on the host under it.
    let base = if tunneled { name.split_once('.').map(|(_, b)| b.to_string()).unwrap_or(name.clone()) } else { app_base(&name).unwrap_or(name.clone()) };
    Some(serve_page(shared, app, &target, &ancestors(s, &base, port, token.and_then(|t| opener_of(shared, uid, app, t))), true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_split_into_name_and_port() {
        assert_eq!(split_host("Calendar--Bob.LocalHost:8080"), ("calendar--bob.localhost".to_string(), ":8080"));
        assert_eq!(split_host("[::1]:9"), ("[::1]".to_string(), ":9"));
        assert_eq!(split_host("os.example"), ("os.example".to_string(), ""));
    }

    #[test]
    fn a_link_pages_address_reads_only_in_full() {
        let l = link_path("/apps/~aa.bb/owner/cal/ui/x.js").unwrap();
        assert_eq!((l.near, l.far, l.uid, l.app, l.file), ("aa", "bb", "owner", "cal", "ui/x.js"));
        assert_eq!(link_path("/apps/~aa./owner/cal/").unwrap().far, "");
        for no in ["/apps/owner/cal/ui/x.js", "/apps/~aa/owner/cal/x", "/apps/~aa.bb/owner/cal", "/apps/~aa.bb/owner", "/v1/~aa.bb/owner/cal/x", "/~aa.bb/owner/cal/x"] {
            assert!(link_path(no).is_none(), "{no}");
        }
        assert_eq!(near_window("peer-x.localhost:9").as_deref(), Some("http://localhost:9 http://127.0.0.1:9"));
        assert_eq!(near_window("peer-x.os.example").as_deref(), Some("https://os.example"));
    }

    #[test]
    fn auto_is_subdomain_on_loopback_names_and_sandbox_elsewhere() {
        let mut s = WebSettings::default();
        assert_eq!(mode(&s, "localhost").unwrap(), Mode::Subdomain);
        assert_eq!(mode(&s, "127.0.0.1").unwrap(), Mode::Subdomain);
        assert_eq!(mode(&s, "os.example").unwrap(), Mode::Sandbox);
        s.app_origins = "subdomain".into();
        assert_eq!(mode(&s, "os.example").unwrap(), Mode::Subdomain);
        s.app_origins = "sideways".into();
        assert!(mode(&s, "localhost").is_err());
        assert_eq!(app_base("127.0.0.1").as_deref(), Some("localhost"));
        assert_eq!(app_base("203.0.113.7"), None);
    }
}
