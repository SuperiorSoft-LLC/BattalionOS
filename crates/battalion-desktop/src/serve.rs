// SPDX-License-Identifier: MPL-2.0
//! One loopback file server per app window (the origin fallback, see docs/commands.md "Origin").
//! Each app gets its own port, so its web origin (`http://127.0.0.1:<port>`) is its own; the window's
//! data_directory separates the rest. It serves the files under the app's version folder (GET/HEAD), and the OS libraries
//! (`battalion_host::sdk`, CRUD-7) at `/_bos/sdk/...` when the app ships nothing at that path. Everything else goes to the app's own
//! program while it runs (REMOTE-APPS-1, docs/remote-apps.md): one address, as on any web host.

use std::io::Write;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};

// WEB-5: the page-file rules are shared with bos-server's app hosts (one copy, in battalion-host).
pub use battalion_host::pagefiles::{csp_for, csp_with_script, resolve, with_os_scrollbars, with_own_cookies, Refused, OS_SCROLLBARS_CSS, OWN_COOKIES_JS};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn mime(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// Where the app's own content is served from right now (its url while it runs), asked at every request.
pub type AppUrl = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// A running per-app server. Dropping it stops it.
pub struct AppServer {
    port: u16,
    stop: Arc<AtomicBool>,
}

impl AppServer {
    /// Serve `root` on a free loopback port. `connect` becomes the CSP `connect-src` list.
    pub fn start(root: PathBuf, connect: Vec<String>) -> std::io::Result<AppServer> {
        Self::start_with_page_dir(root, None, connect)
    }

    /// Like [`start`], and a request that is missing under `root` is retried under `page_dir` (a folder inside `root`,
    /// the folder of the app's entry page). A page built with root-absolute urls (`/assets/app.js`) asks for them at the
    /// origin root; they live beside the entry page. Anything found at `root` still wins, and nothing outside `root` is served.
    pub fn start_with_page_dir(root: PathBuf, page_dir: Option<PathBuf>, connect: Vec<String>) -> std::io::Result<AppServer> {
        Self::start_on(root, page_dir, connect, 0, None)
    }

    /// The page server of an app under the OS: on `port` (the app's one page port, kept between runs; 0 = any free port), and
    /// with the app's own url (`app_url`, the origin its content comes from) allowed to feed the page: its scripts (the app's
    /// own extra code), styles, images, fonts and its fetch and socket calls.
    pub fn start_on(root: PathBuf, page_dir: Option<PathBuf>, connect: Vec<String>, port: u16, app_url: Option<AppUrl>) -> std::io::Result<AppServer> {
        let l = bind_with_retry(port)?;
        let port = l.local_addr()?.port();
        l.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        std::thread::spawn(move || {
            while !st.load(Ordering::Relaxed) {
                match l.accept() {
                    Ok((s, _)) => {
                        let (root, page_dir, connect, app_url) = (root.clone(), page_dir.clone(), connect.clone(), app_url.clone());
                        std::thread::spawn(move || {
                            // The app's own url is read per request: an app that restarts listens on a new port.
                            let url = app_url.as_ref().and_then(|f| f());
                            let csp = csp_for(&connect, url.as_deref());
                            let _ = handle(s, &root, page_dir.as_deref(), port, &csp, url);
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        Ok(AppServer { port, stop })
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

/// A kept port may still be held for a moment by the server this one replaces (an update): try again for about a second.
fn bind_with_retry(port: u16) -> std::io::Result<TcpListener> {
    let mut last = None;
    for _ in 0..50 {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => return Ok(l),
            Err(e) if port != 0 => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap())
}

impl Drop for AppServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn reply(s: &mut TcpStream, code: u16, text: &str, ctype: &str, csp: &str, body: &[u8], head: bool) -> std::io::Result<()> {
    let h = format!(
        "HTTP/1.1 {code} {text}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nContent-Security-Policy: {csp}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(h.as_bytes())?;
    if !head {
        s.write_all(body)?;
    }
    Ok(())
}

fn handle(mut s: TcpStream, root: &Path, page_dir: Option<&Path>, port: u16, csp: &str, app_url: Option<String>) -> std::io::Result<()> {
    s.set_nonblocking(false)?;
    let limits = battalion_server::WebSettings::default();
    s.set_read_timeout(Some(Duration::from_millis(limits.read_timeout_ms)))?;
    let req = match battalion_server::http::read_head(&mut s, &limits) {
        Ok(r) => r,
        Err(battalion_server::http::ReadError::Answer(r)) => return r.write(&mut s, false),
        Err(battalion_server::http::ReadError::Gone) => return Ok(()),
    };
    let (method, target) = (req.method.as_str(), req.path.as_str());
    let want = format!("127.0.0.1:{port}");
    let head = method == "HEAD";
    let reads = method == "GET" || head;
    if req.header("host") != Some(&want) {
        let r = reply(&mut s, 421, "Misdirected Request", "text/plain", csp, b"bad host", head);
        let _ = s.shutdown(Shutdown::Both);
        return r;
    }
    // `/` is the entry page, as on any web host (`index.html` beside it, when the entry has another name).
    let target = if target == "/" && page_dir.is_some() { "/index.html" } else { target };
    let found = match resolve(root, target) {
        Err(Refused::Missing) => page_dir.map(|d| resolve(&root.join(d), target)).unwrap_or(Err(Refused::Missing)),
        other => other,
    };
    // CRUD-7: an OS library (`/_bos/sdk/<lib>/<major>/<file>`) when the app ships nothing at that path: the app always wins.
    let sdk = match &found {
        Err(Refused::Missing) => battalion_host::sdk::lookup(target),
        _ => None,
    };
    // REMOTE-APPS-1: what is no file of the app is for its own program, here as in a browser and through a paired computer's link.
    let file = reads && req.header("upgrade").is_none() && (found.is_ok() || sdk.is_some());
    if let Some(url) = app_url.filter(|_| !file) {
        let body = req.header("content-length").is_some_and(|n| n != "0");
        if let Some(r) = battalion_server::pass(&mut s, &req, &want, "this app", &url, csp.to_string()) {
            r.write(&mut s, head)?;
            if body {
                battalion_server::http::drain(&mut s, Duration::from_millis(limits.read_timeout_ms));
            }
        }
        return Ok(());
    }
    let r = if !reads {
        reply(&mut s, 405, "Method Not Allowed", "text/plain", csp, b"GET only", false)
    } else {
        match (found, sdk) {
            (_, Some(f)) => reply(&mut s, 200, "OK", mime(Path::new(f.name)), csp, f.bytes, head),
            (Ok(p), None) => match std::fs::read(&p) {
                Ok(b) if mime(&p).starts_with("text/html") => {
                    let csp = csp_with_script(csp, OWN_COOKIES_JS);
                    reply(&mut s, 200, "OK", mime(&p), &csp, &with_own_cookies(&with_os_scrollbars(&b)), head)
                }
                Ok(b) => reply(&mut s, 200, "OK", mime(&p), csp, &b, head),
                Err(_) => reply(&mut s, 404, "Not Found", "text/plain", csp, b"not found", head),
            },
            (Err(Refused::Missing), None) => reply(&mut s, 404, "Not Found", "text/plain", csp, b"not found", head),
            (Err(_), None) => reply(&mut s, 403, "Forbidden", "text/plain", csp, b"refused", head),
        }
    };
    let _ = s.shutdown(Shutdown::Both);
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn tree() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("app/ui")).unwrap();
        std::fs::write(d.path().join("app/ui/index.html"), "<p>hi</p>").unwrap();
        std::fs::write(d.path().join("secret.txt"), "no").unwrap();
        d
    }

    #[test]
    fn root_absolute_urls_resolve_beside_the_entry_page() {
        let d = tree();
        let app = d.path().join("app");
        std::fs::create_dir_all(app.join("ui/assets")).unwrap();
        std::fs::write(app.join("ui/assets/a.js"), "1").unwrap();
        std::fs::write(app.join("ui/shared.txt"), "ui").unwrap();
        std::fs::write(app.join("shared.txt"), "root").unwrap();
        let srv = AppServer::start_with_page_dir(app, Some(PathBuf::from("ui")), vec![]).unwrap();
        let get = |path: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", srv.port())).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", srv.port()).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        assert!(get("/assets/a.js").starts_with("HTTP/1.1 200"), "found beside the entry page");
        assert!(get("/shared.txt").ends_with("root"), "a file at the root wins");
        assert!(get("/nope.js").starts_with("HTTP/1.1 404"));
        assert!(get("/../secret.txt").starts_with("HTTP/1.1 403"));
    }

    #[test]
    fn app_pages_get_the_os_scrollbars_first_in_head() {
        let out = String::from_utf8(with_os_scrollbars(b"<!doctype html><html><head><link rel=x></head><body></body></html>")).unwrap();
        assert!(out.starts_with("<!doctype html><html><head><style data-bos=\"scrollbars\">@") || out.contains("<head><style data-bos=\"scrollbars\">"));
        assert!(out.find("data-bos=\"scrollbars\"").unwrap() < out.find("<link").unwrap(), "app styles come after, so they win");
        assert!(out.contains("@layer bos-default"));
        let bare = String::from_utf8(with_os_scrollbars(b"<p>hi</p>")).unwrap();
        assert!(bare.starts_with("<style data-bos=\"scrollbars\">") && bare.ends_with("<p>hi</p>"));
        let nohead = String::from_utf8(with_os_scrollbars(b"<!DOCTYPE html><header>x</header>")).unwrap();
        assert!(nohead.starts_with("<!DOCTYPE html><style"), "<header> is not <head>");
    }

    #[test]
    fn served_html_carries_the_style_and_other_files_do_not() {
        let d = tree();
        std::fs::write(d.path().join("app/ui/a.css"), "p{}").unwrap();
        let srv = AppServer::start(d.path().join("app"), vec![]).unwrap();
        let get = |path: &str| {
            let mut c = TcpStream::connect(("127.0.0.1", srv.port())).unwrap();
            write!(c, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", srv.port()).unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            out
        };
        assert!(get("/ui/index.html").contains("data-bos=\"scrollbars\""));
        assert!(get("/ui/a.css").ends_with("\r\n\r\np{}"));
    }

    #[test]
    fn serves_inside_root() {
        let d = tree();
        assert!(resolve(&d.path().join("app"), "/ui/index.html?x=1").is_ok());
    }

    #[test]
    fn traversal_is_refused() {
        let d = tree();
        let root = d.path().join("app");
        for bad in [
            "/../secret.txt",
            "/ui/../../secret.txt",
            "/%2e%2e/secret.txt",
            "/%2E%2E%2Fsecret.txt",
            "/ui/..%5c..%5csecret.txt",
            "/%252e%252e/secret.txt",
            "/C:/Windows/win.ini",
            "/ui\\..\\..\\secret.txt",
            "/ui/%00.html",
            "//secret.txt/..",
        ] {
            assert!(resolve(&root, bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn http_roundtrip_and_refusals() {
        let d = tree();
        let srv = AppServer::start(d.path().join("app"), vec![]).unwrap();
        let get = |path: &str, host: &str| {
            let mut c = TcpStream::connect(("127.0.0.1", srv.port())).unwrap();
            write!(c, "GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            out
        };
        let h = format!("127.0.0.1:{}", srv.port());
        assert!(get("/ui/index.html", &h).starts_with("HTTP/1.1 200"));
        assert!(get("/../secret.txt", &h).starts_with("HTTP/1.1 403"));
        assert!(get("/ui/index.html", "evil.example").starts_with("HTTP/1.1 421"));
        assert!(get("/nope", &h).starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn the_page_may_load_its_own_apps_content_and_nothing_else() {
        let c = csp_for(&["https://api.example".to_string()], Some("http://127.0.0.1:4000/"));
        assert!(c.contains("script-src 'self' http://127.0.0.1:4000 blob:;"), "{c}");
        assert!(c.contains("connect-src 'self' http://127.0.0.1:4000 ws://127.0.0.1:4000 https://api.example"), "{c}");
        assert!(c.starts_with("default-src 'self';"));
        assert!(!c.contains("*") && !c.contains("unsafe-eval"));
        // Without an app url the page may load its own origin only (the old policy).
        let p = csp_for(&[], None);
        assert_eq!(p, "default-src 'self'; script-src 'self' blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'");
        // A value that could split the header is dropped.
        assert!(!csp_for(&[], Some("http://x; script-src *")).contains("script-src *"));
    }

    #[test]
    fn a_kept_port_is_served_again_after_the_server_is_replaced() {
        let d = tree();
        let a = AppServer::start_on(d.path().join("app"), None, vec![], 0, None).unwrap();
        let port = a.port();
        drop(a);
        // an update replaces the server on the same port: the origin does not change
        let b = AppServer::start_on(d.path().join("app"), None, vec![], port, None).unwrap();
        assert_eq!(b.port(), port);
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(c, "GET /ui/index.html HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 200"));
    }

    /// CRUD-7: an app with no copy of its own gets the OS library at its versioned path, under the same policy as its own files
    /// (`'self'`: no new permission); an app that ships a file at that path gets its own; traversal is still refused.
    #[test]
    fn os_libraries_are_served_in_the_app_origin_and_the_app_overrides_them() {
        let get = |srv: &AppServer, path: &str| {
            let mut c = TcpStream::connect(("127.0.0.1", srv.port())).unwrap();
            write!(c, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", srv.port()).unwrap();
            let mut out = Vec::new();
            c.read_to_end(&mut out).unwrap();
            out
        };
        let split = |r: &[u8]| {
            let at = r.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            (String::from_utf8_lossy(&r[..at]).to_string(), r[at + 4..].to_vec())
        };
        let os = battalion_host::sdk::lookup("/_bos/sdk/crud/1/battalion-crud.js").unwrap();

        let plain = tree();
        let srv = AppServer::start_on(plain.path().join("app"), Some(PathBuf::from("ui")), vec![], 0, None).unwrap();
        let (h, body) = split(&get(&srv, "/_bos/sdk/crud/1/battalion-crud.js"));
        assert!(h.starts_with("HTTP/1.1 200"), "{h}");
        assert!(h.contains("Content-Type: text/javascript"), "{h}");
        assert!(h.contains("Content-Security-Policy: default-src 'self'; script-src 'self' blob:;"), "the same policy as the app's own files: {h}");
        assert_eq!(body, os.bytes);
        let (h, _) = split(&get(&srv, "/_bos/sdk/crud/1/battalion-crud.css"));
        assert!(h.contains("Content-Type: text/css"), "{h}");
        assert!(split(&get(&srv, "/_bos/sdk/crud/9/battalion-crud.js")).0.starts_with("HTTP/1.1 404"), "an unknown major is not served");
        assert!(split(&get(&srv, "/_bos/sdk/crud/1/../../../secret.txt")).0.starts_with("HTTP/1.1 403"));

        let own = tree();
        std::fs::create_dir_all(own.path().join("app/_bos/sdk/crud/1")).unwrap();
        std::fs::write(own.path().join("app/_bos/sdk/crud/1/battalion-crud.js"), "export const mine = 1;").unwrap();
        let srv = AppServer::start(own.path().join("app"), vec![]).unwrap();
        assert_eq!(split(&get(&srv, "/_bos/sdk/crud/1/battalion-crud.js")).1, b"export const mine = 1;", "the app's own copy wins");
        assert_eq!(split(&get(&srv, "/_bos/sdk/crud/1/battalion-crud.css")).1, battalion_host::sdk::lookup("/_bos/sdk/crud/1/battalion-crud.css").unwrap().bytes);
    }

    #[test]
    fn two_apps_two_origins() {
        let d = tree();
        let a = AppServer::start(d.path().join("app"), vec![]).unwrap();
        let b = AppServer::start(d.path().join("app"), vec![]).unwrap();
        assert_ne!(a.origin(), b.origin());
    }
}
