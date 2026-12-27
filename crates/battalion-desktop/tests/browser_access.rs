// SPDX-License-Identifier: MPL-2.0
//! UNIFY-WEB-1: the desktop's "Browser access" on a temporary home and port 8812: refused while login is off, then on (through
//! the shell table row the Settings switch calls), a browser signs in at the URL it shows, makes one os call and uploads one file
//! (downloaded byte-equal); a browser may not change it; the desktop's screen lock is kept and applies to browsers too; off closes
//! the port.
//! UNIFY-WEB-2: `/` serves the browser shell from the web root, and a browser's window calls (`os_open_app_window`, the shell's
//! `os_shell_win*` / `os_frame_win_*`, an app frame's `os_win_*`) make floats on the browser's own desk, heard by the browser's
//! side only: the desktop's native step never runs for them and its own window hears nothing.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_desktop::browser_access::{self, BrowserAccessSettings};
use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::caps::Event;
use battalion_host::shell::{access, win_calls, CoreParts, ShellApi, ShellCore, ShellCtx, ShellError, ShellHooks};
use battalion_host::{Paths, Principal, Transport, UserId};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Browser access is one per process (`browser_access::global`) and the screen lock is global: the tests take turns.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The ticket's test port. When something else on this machine already serves it (a dev server container publishes 8812), a free
/// port the system picks: the test never takes over or stops whatever holds it.
const PORT: u16 = 8812;

fn test_port() -> u16 {
    match std::net::TcpListener::bind(("127.0.0.1", PORT)) {
        Ok(_) => PORT,
        Err(_) => {
            let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
            eprintln!("port {PORT} is in use on this machine; testing on {free}");
            free
        }
    }
}
const OWNER_PW: &str = "owner-secret-1";

/// The desktop's hook for browser access, without the rest of the desktop (no window in a test).
struct DesktopBrowserHooks;
impl ShellHooks for DesktopBrowserHooks {
    fn browser_access(&self, api: &ShellApi, op: &str, args: &Value) -> Result<Value, ShellError> {
        browser_access::global().call(api, op, args)
    }
}

/// UNIFY-WEB-2: the desktop's window side, faked: one shared screen with native windows (as `host.rs` answers), and every native
/// step (placing, opening/moving, closing an OS window) counted instead of done.
struct DesktopScreenHooks {
    native_steps: Arc<AtomicUsize>,
}
impl ShellHooks for DesktopScreenHooks {
    fn browser_access(&self, api: &ShellApi, op: &str, args: &Value) -> Result<Value, ShellError> {
        browser_access::global().call(api, op, args)
    }
    fn win_shared_screen(&self) -> bool {
        true
    }
    fn win_device(&self) -> win_calls::Device {
        win_calls::Device::DESKTOP
    }
    fn win_place(&self, _app: &str, _args: &mut Value, _saved: Option<&battalion_host::shell::windows::Saved>, _surface: &mut battalion_app_api::geometry::Surface) -> Result<Option<String>, String> {
        self.native_steps.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
    fn win_native(&self, _wm: &battalion_host::shell::windows::Windows, _app: &str, _cmd: &str, _args: &Value, _result: &Value, _before: Option<&battalion_host::shell::windows::Window>, _monitor: Option<String>) -> Result<(), String> {
        self.native_steps.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn win_closed(&self, _uid: &str, _w: &battalion_host::shell::windows::Window) {
        self.native_steps.fetch_add(1, Ordering::SeqCst);
    }
}

fn shell_on(paths: &Paths) -> Arc<ShellApi> {
    shell_with(paths, Box::new(DesktopBrowserHooks))
}

fn shell_with(paths: &Paths, hooks: Box<dyn ShellHooks>) -> Arc<ShellApi> {
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login, _) = auth::start(paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login,
        auth: Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault: battalion_host::keyvault::KeyVault::open(paths),
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(paths)),
        openwith: battalion_host::modules::openwith_slot(paths),
        catalog: battalion_host::modules::openwith_slot(paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), hooks)
}

fn ctx(transport: Transport) -> ShellCtx {
    ShellCtx { principal: Principal::owner(), label: access::MAIN.to_string(), transport }
}

struct Answer {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

fn raw(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, String)], body: &[u8]) -> Answer {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
    for (n, v) in headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(out.len());
    let head = String::from_utf8_lossy(&out[..at]).to_string();
    let status = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    Answer { status, head, body: out[at..].to_vec() }
}

struct Browser {
    addr: SocketAddr,
    sid: String,
    csrf: String,
}

impl Browser {
    fn sign_in(addr: SocketAddr) -> Browser {
        let b = json!({"user": "owner", "password": OWNER_PW}).to_string();
        let a = raw(addr, "POST", "/v1/login", &[("Origin", format!("http://{addr}")), ("Content-Type", "application/json".into()), ("Content-Length", b.len().to_string())], b.as_bytes());
        assert_eq!(a.status, 200, "{}", a.head);
        let sid = a.head.lines().find_map(|l| l.strip_prefix("Set-Cookie: bos_sid=")).unwrap().split(';').next().unwrap().to_string();
        Browser { addr, sid, csrf: a.json()["value"]["csrf"].as_str().unwrap().to_string() }
    }

    fn posted(&self, content_type: &str, len: usize) -> Vec<(&'static str, String)> {
        vec![("Origin", format!("http://{}", self.addr)), ("Cookie", format!("bos_sid={}", self.sid)), ("X-BOS-CSRF", self.csrf.clone()), ("Content-Type", content_type.into()), ("Content-Length", len.to_string())]
    }

    fn call(&self, cmd: &str, args: Value) -> Answer {
        let b = json!({"cmd": cmd, "args": args}).to_string();
        raw(self.addr, "POST", "/v1/call", &self.posted("application/json", b.len()), b.as_bytes())
    }

    fn upload(&self, path: &str, bytes: &[u8]) -> Answer {
        raw(self.addr, "POST", &format!("/v1/upload?path={path}"), &self.posted("application/octet-stream", bytes.len()), bytes)
    }

    fn get(&self, path: &str) -> Answer {
        raw(self.addr, "GET", path, &[("Cookie", format!("bos_sid={}", self.sid))], b"")
    }
}

#[test]
fn the_desktop_serves_its_own_browser_version_with_sign_in_and_its_screen_lock() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.path().join("owner-files"));
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    let shell = shell_on(&paths);
    let local = ctx(Transport::Local);
    let port = test_port();

    // Off by default, and refused while login is off (a browser always signs in): nothing saved, nothing listening.
    let st = shell.call(&local, "os_browser_access_get", json!({})).unwrap();
    assert_eq!((st["enabled"].as_bool(), st["running"].as_bool(), st["port"].as_u64()), (Some(false), Some(false), Some(u64::from(PORT))));
    let e = shell.call(&local, "os_browser_access_set", json!({"enabled": true, "port": port})).unwrap_err();
    assert_eq!(e.code, "login_off", "{}", e.message);
    assert!(!BrowserAccessSettings::load(&paths).enabled);

    // Login on, the owner with a password: on, through the row the Settings switch calls.
    let ps = Providers::shipped();
    auth::enroll(&paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret(OWNER_PW)).unwrap();
    auth::set_login(&paths, &ps, true).unwrap();
    let st = shell.call(&local, "os_browser_access_set", json!({"enabled": true, "port": port})).unwrap();
    assert_eq!(st["running"].as_bool(), Some(true), "{st}");
    assert_eq!(st["url"].as_str(), Some(format!("http://127.0.0.1:{port}/").as_str()));
    assert!(BrowserAccessSettings::load(&paths).enabled, "saved in os.json browserAccess");
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    assert_eq!(browser_access::global().addr(), Some(addr));

    // No sign-in, no call.
    let anon = raw(addr, "POST", "/v1/call", &[("Origin", format!("http://{addr}")), ("Content-Type", "application/json".into()), ("Content-Length", "2".into())], b"{}");
    assert_eq!(anon.json()["code"].as_str(), Some("sign_in"), "{}", anon.head);

    // A browser signs in, makes one os call and uploads one file into the owner's Files (downloaded byte-equal).
    let owner = Browser::sign_in(addr);
    let status = owner.call("os_login_status", json!({}));
    assert_eq!(status.status, 200, "{}", String::from_utf8_lossy(&status.body));
    assert_eq!(status.json()["ok"].as_bool(), Some(true));
    let data: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
    let up = owner.upload("from-browser.bin", &data);
    assert_eq!(up.status, 200, "{}", String::from_utf8_lossy(&up.body));
    assert!(d.path().join("owner-files").join("from-browser.bin").is_file(), "the upload is in the same Files the desktop shows");
    let down = owner.get("/v1/files/from-browser.bin");
    assert_eq!((down.status, down.body == data), (200, true));

    // A browser may not change browser access (open it to the LAN, move it, turn it off).
    let refused = owner.call("os_browser_access_set", json!({"lan": true}));
    assert_eq!(refused.json()["code"].as_str(), Some("denied"), "{}", String::from_utf8_lossy(&refused.body));
    assert!(!BrowserAccessSettings::load(&paths).lan);

    // The desktop's screen lock: a restart of the gateway keeps it (a server would clear it), and it answers browsers too.
    access::set_shell_locked(true);
    browser_access::global().apply(&shell, &BrowserAccessSettings::load(&paths)).unwrap();
    assert!(access::shell_locked(), "starting browser access must not open the desktop's locked screen");
    let owner = Browser::sign_in(addr);
    let locked = owner.call("os_login_status", json!({}));
    assert_eq!(locked.json()["ok"].as_bool(), Some(false), "a locked desktop answers browsers too: {}", String::from_utf8_lossy(&locked.body));
    access::set_shell_locked(false);

    // Off: the port closes.
    let st = shell.call(&local, "os_browser_access_set", json!({"enabled": false})).unwrap();
    assert_eq!(st["running"].as_bool(), Some(false));
    assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_err(), "browser access is off: nothing listens on {addr}");
}

const APP: &str = "files-probe";

/// A windowed page app holding the `window` permission, installed (stopped) in `paths`.
fn install_windowed_app(paths: &Paths) {
    let vdir = paths.version_dir(APP, "1.0.0").unwrap();
    std::fs::create_dir_all(vdir.join("ui")).unwrap();
    std::fs::write(vdir.join("ui/index.html"), "<!doctype html>").unwrap();
    let manifest = json!({
        "manifest": 1, "id": APP, "name": "Files Probe", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "ui": {"entry": "ui/index.html", "window": {"mode": "windowed", "width": 900, "height": 600}}, "permissions": ["window"]
    });
    std::fs::write(vdir.join("app.json"), manifest.to_string()).unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    battalion_host::store::write_json(&paths.current_json(APP).unwrap(), &cur).unwrap();
}

/// A window event as each side would hear it: (kind, data, the desktop's window hears it, a browser hears it).
type Heard = Arc<Mutex<Vec<(String, Value, bool, bool)>>>;

fn window_events(shell: &ShellApi) -> Heard {
    let heard: Heard = Arc::default();
    let h = heard.clone();
    shell.events().listen(Arc::new(move |e: &Event| {
        if (e.kind == "os://win" || e.kind == battalion_host::shell::events::APP_OPEN) && e.for_shell_user(access::MAIN, Some("owner")) {
            h.lock().unwrap().push((e.kind.clone(), e.data.clone(), e.for_transport(Transport::Local), e.for_transport(Transport::Remote)));
        }
    }));
    heard
}

/// UNIFY-WEB-2: with Browser access on, `/` is the browser shell (from the web root), and a signed-in browser opens an app and its
/// windows as floats in its own page: caller-only events, its own desk, no native step on the PC. The desktop's own calls still
/// take the native path and are not heard by the browser.
#[test]
fn a_browser_gets_the_shell_page_and_floats_of_its_own_and_nothing_opens_on_the_pc() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.path().join("owner-files"));
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    install_windowed_app(&paths);
    let web = d.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html><title>BattalionOS</title><!-- unify-web-2 shell -->").unwrap();
    BrowserAccessSettings { root: web.to_string_lossy().into_owned(), ..BrowserAccessSettings::default() }.save(&paths).unwrap();
    let native_steps = Arc::new(AtomicUsize::new(0));
    let shell = shell_with(&paths, Box::new(DesktopScreenHooks { native_steps: native_steps.clone() }));
    // Browser access is the process's: a failed assertion must not leave it serving for the other test.
    struct Off(Arc<ShellApi>);
    impl Drop for Off {
        fn drop(&mut self) {
            let _ = browser_access::global().apply(&self.0, &BrowserAccessSettings::default());
        }
    }
    let _off = Off(shell.clone());
    let ps = Providers::shipped();
    auth::enroll(&paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret(OWNER_PW)).unwrap();
    auth::set_login(&paths, &ps, true).unwrap();
    let port = test_port();
    let st = shell.call(&ctx(Transport::Local), "os_browser_access_set", json!({"enabled": true, "port": port})).unwrap();
    assert_eq!((st["running"].as_bool(), st["webShell"].as_bool()), (Some(true), Some(true)), "{st}");
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();

    // (a) `/` is the browser shell's index.html, from the web root.
    let page = raw(addr, "GET", "/", &[], b"");
    assert_eq!(page.status, 200, "{}", page.head);
    assert!(String::from_utf8_lossy(&page.body).contains("unify-web-2 shell"), "{}", String::from_utf8_lossy(&page.body));
    assert!(page.head.to_ascii_lowercase().contains("content-type: text/html"), "{}", page.head);

    // (b) A browser opens the app and its windows.
    let heard = window_events(&shell);
    let owner = Browser::sign_in(addr);
    let ok = |a: Answer| {
        let v = a.json();
        assert_eq!(v["ok"].as_bool(), Some(true), "{v}");
        v["value"].clone()
    };
    ok(owner.call("os_open_app_window", json!({"id": APP})));
    let surface = json!({"w": 1280, "h": 720});
    let main = ok(owner.call("os_shell_win_main", json!({"id": APP, "surface": surface})));
    assert_eq!(main["kind"].as_str(), Some("float"), "a browser's main window is a float in its page: {main}");
    let other = ok(owner.call("os_frame_win_open", json!({"id": APP, "surface": surface, "args": {"key": "n", "kind": "native", "route": "/n"}})));
    assert_eq!(other["kind"].as_str(), Some("float"), "a browser has no OS windows: a native window opens as a float: {other}");
    let wid = other["wid"].as_str().unwrap().to_string();
    ok(owner.call("os_shell_win", json!({"id": APP, "cmd": "os_win_minimize", "args": {"wid": wid}})));
    let listed = ok(owner.call("os_frame_win_list", json!({"id": APP})));
    assert_eq!(listed.as_array().map(Vec::len), Some(2), "{listed}");
    // An app frame's own os_win_* from a browser (its label, the remote side).
    let frame = ShellCtx { principal: Principal::owner(), label: format!("{}{APP}", access::APP_PREFIX), transport: Transport::Remote };
    let own = shell.call(&frame, "os_win_open", json!({"key": "x", "kind": "native", "route": "/x"})).unwrap();
    assert_eq!(own["kind"].as_str(), Some("float"), "{own}");
    // Pop-out would open an OS window on the PC: refused for a browser.
    let popped = owner.call("os_shell_win_pop_out", json!({"id": APP, "wid": wid}));
    assert_eq!(popped.json()["ok"].as_bool(), Some(false), "{}", String::from_utf8_lossy(&popped.body));

    assert_eq!(native_steps.load(Ordering::SeqCst), 0, "no native window step ran for a browser");
    assert!(shell.windows_of("owner").unwrap().list(Some(APP)).unwrap().is_empty(), "the desktop's own desk holds none of the browser's windows");
    {
        let heard = heard.lock().unwrap();
        assert!(heard.iter().any(|(k, d, _, _)| k == battalion_host::shell::events::APP_OPEN && d == &json!(APP)), "{heard:?}");
        // An open answers its row; a state change (the minimize) is an event.
        assert!(heard.iter().any(|(k, d, _, _)| k == "os://win" && d["state"] == json!("minimized")), "{heard:?}");
        for (kind, data, desktop, browser) in heard.iter() {
            assert!(*browser && !*desktop, "a browser's {kind} {data} is for the browser only");
        }
    }

    // The desktop's own call still takes its native path, and the browser does not hear it.
    heard.lock().unwrap().clear();
    shell.call(&ctx(Transport::Local), "os_shell_win_main", json!({"id": APP})).unwrap();
    assert!(native_steps.load(Ordering::SeqCst) > 0, "the desktop's own window call runs its native step");
    assert_eq!(shell.windows_of("owner").unwrap().list(Some(APP)).unwrap().len(), 1);
    for (kind, data, desktop, browser) in heard.lock().unwrap().iter() {
        assert!(*desktop && !*browser, "the desktop's {kind} {data} is for its own window only");
    }

    let st = shell.call(&ctx(Transport::Local), "os_browser_access_set", json!({"enabled": false})).unwrap();
    assert_eq!(st["running"].as_bool(), Some(false));
}
