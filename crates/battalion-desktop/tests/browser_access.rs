// SPDX-License-Identifier: MPL-2.0
//! UNIFY-WEB-1: the desktop's "Browser access" on a temporary home and port 8812: refused while login is off, then on (through
//! the shell table row the Settings switch calls), a browser signs in at the URL it shows, makes one os call and uploads one file
//! (downloaded byte-equal); a browser may not change it; the desktop's screen lock is kept and applies to browsers too; off closes
//! the port.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_desktop::browser_access::{self, BrowserAccessSettings};
use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::shell::{access, CoreParts, ShellApi, ShellCore, ShellCtx, ShellError, ShellHooks};
use battalion_host::{Paths, Principal, Transport, UserId};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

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

fn shell_on(paths: &Paths) -> Arc<ShellApi> {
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
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(DesktopBrowserHooks))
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
