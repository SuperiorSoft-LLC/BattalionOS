// SPDX-License-Identifier: MPL-2.0
//! WEB-3: web sign-in on a real (temporary) home, port 0. Each refusal (a wrong or missing origin, a missing CSRF header, `auto`
//! and `guest` over the network), the first-run setup (no token: the first account made wins) and the owner signing in with the password it set, the
//! rate limit, no user enumeration, the session lock and lifetime, sign-out and a removed person closing their sockets, and the
//! generic redirect routes (dispatched by provider id).

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::shell::{CoreParts, NoHooks, ShellApi, ShellCore};
use battalion_host::{Paths, UserId};
use battalion_server::firstrun::{self, FirstRun};
use battalion_server::{Gateway, Options, RedirectSignIn, WebSettings};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::Message;

type Ws = tungstenite::WebSocket<MaybeTlsStream<TcpStream>>;

const OWNER_PW: &str = "owner-secret-1";
const SAM_PW: &str = "sam-secret-1";

/// A shell on a temp home (migrated: a users registry), no window, no capability server.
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
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(NoHooks))
}

/// A temp home, login off. The owner's Files root is pinned inside the temp dir (`fs.root`, WEB-FIX-13): unpinned, it is
/// `<USERPROFILE>/BattalionOS Files`, the real one, and an upload there outlives the test (WEB-FIX-12: the first run's a.txt
/// made every later run's upload `exists`).
fn home(d: &std::path::Path) -> Paths {
    let paths = Paths::new(d.join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.join("owner-files"));
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    paths
}

/// A home with login on: the owner and `sam` (role user) with passwords; the owner's Files root pinned by [`home`].
fn login_on_home(d: &std::path::Path) -> Paths {
    let paths = home(d);
    let ps = Providers::shipped();
    battalion_host::usermgmt::add(&paths, "sam", "Sam", "user", 7).unwrap();
    auth::enroll(&paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret(OWNER_PW)).unwrap();
    auth::enroll(&paths, &ps, &UserId::new("sam").unwrap(), PASSWORD, &Credential::secret(SAM_PW)).unwrap();
    auth::set_login(&paths, &ps, true).unwrap();
    paths
}

fn loopback() -> WebSettings {
    WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }
}

/// One answer: status, JSON body, the raw text (headers included).
struct Answer {
    status: u16,
    body: Value,
    raw: String,
}

impl Answer {
    fn code(&self) -> Option<&str> {
        self.body["code"].as_str()
    }
    /// The `bos_sid` the answer sets.
    fn cookie(&self) -> Option<String> {
        self.raw.lines().find_map(|l| l.strip_prefix("Set-Cookie: bos_sid=")).map(|v| v.split(';').next().unwrap_or("").to_string()).filter(|v| !v.is_empty())
    }
    fn header(&self, name: &str) -> Option<String> {
        let want = format!("{}: ", name.to_ascii_lowercase());
        self.raw.lines().take_while(|l| !l.is_empty()).find(|l| l.to_ascii_lowercase().starts_with(&want)).map(|l| l[want.len()..].to_string())
    }
}

fn send(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, String)], body: Option<&Value>) -> Answer {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
    for (n, v) in headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    if body.is_some() {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(b.as_bytes()).unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let raw = String::from_utf8_lossy(&out).to_string();
    let status = raw.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let text = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    Answer { status, body: serde_json::from_str(&text).unwrap_or(Value::Null), raw }
}

fn origin(addr: SocketAddr) -> (&'static str, String) {
    ("Origin", format!("http://{addr}"))
}

/// A signed-in browser: its cookie and CSRF token.
struct Browser {
    sid: String,
    csrf: String,
}

impl Browser {
    fn headers(&self, addr: SocketAddr) -> Vec<(&'static str, String)> {
        vec![origin(addr), ("Cookie", format!("bos_sid={}", self.sid)), ("X-BOS-CSRF", self.csrf.clone())]
    }
}

fn login(addr: SocketAddr, user: &str, pw: &str) -> Answer {
    send(addr, "POST", "/v1/login", &[origin(addr)], Some(&json!({"user": user, "password": pw})))
}

fn sign_in(addr: SocketAddr, user: &str, pw: &str) -> Browser {
    let a = login(addr, user, pw);
    assert_eq!(a.status, 200, "{}", a.raw);
    Browser { sid: a.cookie().expect("a session cookie"), csrf: a.body["value"]["csrf"].as_str().unwrap().to_string() }
}

fn call(addr: SocketAddr, b: &Browser, cmd: &str) -> Answer {
    send(addr, "POST", "/v1/call", &b.headers(addr), Some(&json!({"cmd": cmd})))
}

fn ws_connect(addr: SocketAddr, headers: &[(&'static str, String)]) -> Result<Ws, u16> {
    let mut r = format!("ws://{addr}/v1/ws").into_client_request().unwrap();
    for (n, v) in headers {
        r.headers_mut().insert(*n, v.parse().unwrap());
    }
    match tungstenite::connect(r) {
        Ok((ws, _)) => {
            if let MaybeTlsStream::Plain(s) = ws.get_ref() {
                s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            }
            Ok(ws)
        }
        Err(tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("{e}"),
    }
}

fn ws_call(ws: &mut Ws, id: u64, cmd: &str) -> Value {
    ws.send(Message::text(json!({"id": id, "cmd": cmd}).to_string())).unwrap();
    loop {
        match ws.read().unwrap() {
            Message::Text(t) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v.get("id") == Some(&json!(id)) {
                    return v;
                }
            }
            Message::Close(_) => panic!("closed"),
            _ => {}
        }
    }
}

/// Whether the server closes `ws` within `wait`.
fn closes_within(ws: &mut Ws, wait: Duration) -> bool {
    let end = Instant::now() + wait;
    while Instant::now() < end {
        match ws.read() {
            Ok(Message::Close(_)) | Err(tungstenite::Error::ConnectionClosed) | Err(tungstenite::Error::AlreadyClosed) => return true,
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => return true,
            Ok(_) => {}
        }
    }
    false
}

#[test]
fn the_first_run_creates_the_persons_own_account_signs_them_in_and_they_sign_in_by_that_name() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path());
    assert_eq!(firstrun::prepare(&paths, true, None, None).unwrap(), FirstRun::SetupWaiting);
    // SETUP-2: no token: the log names the plain address (a wildcard listen address shown as localhost).
    assert_eq!(firstrun::open_address(&paths, "0.0.0.0:8080", None), Some("http://localhost:8080/".to_string()));
    assert_eq!(firstrun::open_address(&paths, "0.0.0.0:8080", Some("http://box.lan:8814/")), Some("http://box.lan:8814/".to_string()));
    assert!(!paths.setup_token().exists(), "no token file is written");
    let gw = Gateway::start(shell_on(&paths), loopback(), false).unwrap();
    let addr = gw.addr();

    // Waiting for the setup: nothing else is served.
    let s = send(addr, "GET", "/v1/session", &[], None);
    assert_eq!((s.body["value"]["signedIn"].as_bool(), s.body["value"]["setup"].as_bool()), (Some(false), Some(true)), "{}", s.raw);
    assert_eq!(send(addr, "POST", "/v1/call", &[origin(addr)], Some(&json!({"cmd": "os_login_status"}))).code(), Some("sign_in"));
    assert_eq!(login(addr, "owner", OWNER_PW).code(), Some("setup"));

    let setup = |user: &str, pw: &str, o: (&'static str, String)| send(addr, "POST", "/v1/setup", &[o], Some(&json!({"user": user, "password": pw})));
    // Another origin, no user name, a blank one, a password too short: refused, the setup still waits.
    assert_eq!(setup("anthony-test", OWNER_PW, ("Origin", "http://evil.example".into())).code(), Some("origin"));
    assert_eq!(send(addr, "POST", "/v1/setup", &[origin(addr)], Some(&json!({"password": OWNER_PW}))).code(), Some("bad_args"));
    assert_eq!(setup("   ", OWNER_PW, origin(addr)).code(), Some("bad_args"));
    assert_eq!(setup("anthony-test", "short", origin(addr)).code(), Some("bad_args"));
    assert!(firstrun::pending(&paths));
    // No token is asked for: name and password alone make the account.
    let a = setup("Anthony-Test", OWNER_PW, origin(addr));
    assert_eq!(a.status, 200, "{}", a.raw);
    assert!(!firstrun::pending(&paths), "the setup no longer waits");
    let web = &battalion_host::store::read_json::<Value>(&paths.os_json()).unwrap().unwrap()["web"];
    assert_eq!(web["publicOrigins"], json!([format!("http://{addr}")]), "the setup's origin is the first public origin");
    // Signed straight in: the setup's answer is a session, named as the person chose.
    assert_eq!((a.body["value"]["signedIn"].as_bool(), a.body["value"]["name"].as_str()), (Some(true), Some("Anthony-Test")), "{}", a.raw);
    let first = Browser { sid: a.cookie().expect("the setup signs the person in"), csrf: a.body["value"]["csrf"].as_str().unwrap().into() };
    let c = call(addr, &first, "os_login_status");
    assert_eq!(c.status, 200, "{}", c.raw);
    // The first account made wins: every later setup is refused, and the owner keeps their name and password.
    assert_eq!(setup("someone-else", "another-password", origin(addr)).code(), Some("not_available"));
    assert_eq!(firstrun::complete(&paths, "someone-else", "another-password"), Err(firstrun::SetupError::NotPending));

    // Sign out, then sign in with exactly the chosen name (any case) and password; the hidden id does not sign in.
    assert_eq!(send(addr, "POST", "/v1/logout", &first.headers(addr), Some(&json!({}))).status, 200);
    assert!(battalion_host::userreg::load_users(&paths.system()).unwrap().login.enabled);
    assert_eq!(login(addr, "owner", OWNER_PW).code(), Some("sign_in_failed"), "the internal id is not a way in");
    let a = login(addr, "anthony-test", OWNER_PW);
    assert_eq!(a.status, 200, "{}", a.raw);
    assert_eq!(a.body["value"]["name"].as_str(), Some("Anthony-Test"));
    let cookie = a.header("Set-Cookie").unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict") && cookie.contains("Path=/"), "{cookie}");
    assert!(!cookie.contains("Domain"), "host-only: {cookie}");
    assert!(!cookie.contains("Secure"), "a loopback host is a secure context without it: {cookie}");
    let b = Browser { sid: a.cookie().unwrap(), csrf: a.body["value"]["csrf"].as_str().unwrap().into() };
    let c = call(addr, &b, "os_login_status");
    assert_eq!((c.status, c.body["value"]["user"].as_str()), (200, Some("owner")), "the account is the OS owner: {}", c.raw);
    // The session lock still takes the person's own password.
    assert_eq!(send(addr, "POST", "/v1/lock", &b.headers(addr), Some(&json!({}))).status, 200);
    assert_eq!(send(addr, "POST", "/v1/unlock", &b.headers(addr), Some(&json!({"password": OWNER_PW}))).status, 200);
}

#[test]
fn an_already_set_up_home_still_signs_its_owner_in_as_owner() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let a = login(addr, "owner", OWNER_PW);
    assert_eq!(a.status, 200, "{}", a.raw);
    assert_eq!(a.body["value"]["name"].as_str(), Some("Owner"));
}

#[test]
fn the_first_run_migrates_a_fresh_home_and_a_password_file_turns_login_on() {
    let d = tempfile::tempdir().unwrap();
    let fresh = Paths::new(d.path().join("a"));
    fresh.ensure().unwrap();
    test_home::pin_files_root(&fresh.os_json(), &d.path().join("a-files"));
    assert_eq!(firstrun::prepare(&fresh, false, None, None).unwrap(), FirstRun::Nothing, "setup off: nothing happens");
    assert_eq!(firstrun::prepare(&fresh, true, None, None).unwrap(), FirstRun::SetupWaiting);
    assert!(fresh.users_migrated() && firstrun::pending(&fresh));

    let p = Paths::new(d.path().join("b"));
    p.ensure().unwrap();
    test_home::pin_files_root(&p.os_json(), &d.path().join("b-files"));
    let file = d.path().join("owner-secret");
    std::fs::write(&file, format!("{OWNER_PW}\n")).unwrap();
    assert_eq!(firstrun::prepare(&p, true, Some(file.to_str().unwrap()), None).unwrap(), FirstRun::PasswordFromFile);
    assert!(!firstrun::pending(&p), "no setup waits when the password came from the file");
    assert!(battalion_host::userreg::load_users(&p.system()).unwrap().login.enabled);
    assert!(auth::sign_in(&p, &Providers::shipped(), &UserId::owner(), PASSWORD, &Credential::secret(OWNER_PW), battalion_host::Transport::Remote).is_ok());
    let log = std::fs::read_to_string(p.root().join("logs").join("os.log")).unwrap_or_default();
    assert!(!log.contains(OWNER_PW), "the password is never logged");
    // Done once: a second start does nothing (and a leftover marker or SETUP-1 token is dropped).
    std::fs::create_dir_all(firstrun::marker_file(&p).parent().unwrap()).unwrap();
    std::fs::write(firstrun::marker_file(&p), "stale").unwrap();
    std::fs::write(p.setup_token(), "stale").unwrap();
    assert_eq!(firstrun::prepare(&p, true, Some(file.to_str().unwrap()), None).unwrap(), FirstRun::Nothing);
    assert!(!firstrun::pending(&p) && !p.setup_token().exists());
    assert_eq!(firstrun::complete(&p, "late-comer", "another-password"), Err(firstrun::SetupError::NotPending));
}

#[test]
fn a_deploy_sets_the_owners_user_name_and_password_and_no_create_screen_appears() {
    let d = tempfile::tempdir().unwrap();
    let p = Paths::new(d.path().join("h"));
    p.ensure().unwrap();
    test_home::pin_files_root(&p.os_json(), &d.path().join("h-files"));
    let file = d.path().join("owner-secret");
    std::fs::write(&file, format!("{OWNER_PW}\n")).unwrap();
    // SETUP-2: BOS_OWNER_USER with BOS_OWNER_PASSWORD_FILE: the account by name, at deploy.
    assert_eq!(firstrun::prepare(&p, true, Some(file.to_str().unwrap()), Some("deploy-owner")).unwrap(), FirstRun::PasswordFromFile);
    assert!(!firstrun::pending(&p), "the create screen never appears");
    let gw = Gateway::start(shell_on(&p), loopback(), true).unwrap();
    let addr = gw.addr();
    let s = send(addr, "GET", "/v1/session", &[], None);
    assert_eq!(s.body["value"]["setup"].as_bool(), Some(false), "{}", s.raw);
    assert_eq!(send(addr, "POST", "/v1/setup", &[origin(addr)], Some(&json!({"user": "intruder", "password": "another-password"}))).code(), Some("not_available"));
    assert_eq!(login(addr, "owner", OWNER_PW).code(), Some("sign_in_failed"), "the internal id is not a way in");
    let a = login(addr, "Deploy-Owner", OWNER_PW);
    assert_eq!((a.status, a.body["value"]["name"].as_str()), (200, Some("deploy-owner")), "{}", a.raw);
    // A bad name is refused at start, before any password is set.
    let q = Paths::new(d.path().join("q"));
    q.ensure().unwrap();
    test_home::pin_files_root(&q.os_json(), &d.path().join("q-files"));
    assert!(firstrun::prepare(&q, true, Some(file.to_str().unwrap()), Some("bad\u{7}name")).unwrap_err().contains("BOS_OWNER_USER"));
}

#[test]
fn a_wrong_origin_a_missing_csrf_header_auto_and_guest_are_refused() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    battalion_host::usermgmt::set_guest(&paths, true).unwrap();
    let guest = battalion_host::usermgmt::ensure_guest(&paths, 9).unwrap();
    let settings = WebSettings { public_origins: vec!["http://os.example".into()], allowed_hosts: vec!["os.example".into()], ..loopback() };
    let gw = Gateway::start(shell_on(&paths), settings, true).unwrap();
    let addr = gw.addr();
    let body = json!({"user": "owner", "password": OWNER_PW});
    let post_login = |h: &[(&'static str, String)], b: &Value| send(addr, "POST", "/v1/login", h, Some(b));

    // Origin: missing, another site, this host but not in web.publicOrigins.
    assert_eq!(post_login(&[], &body).code(), Some("origin"));
    assert_eq!(post_login(&[("Origin", "http://evil.example".into())], &body).code(), Some("origin"));
    assert_eq!(post_login(&[origin(addr)], &body).code(), Some("origin"), "once origins are listed, only they may sign in");
    // A public origin (its Host is an allowed host).
    let os = |path: &str, h: &[(&'static str, String)], b: Option<&Value>| send_host(addr, "os.example", path, h, b);
    let po = ("Origin", "http://os.example".to_string());
    // auto and guest: never over the network, whatever the registry says.
    let a = os("/v1/login", std::slice::from_ref(&po), Some(&json!({"user": "owner", "provider": "auto"})));
    assert_eq!((a.status, a.code()), (403, Some("denied")), "{}", a.raw);
    let a = os("/v1/login", std::slice::from_ref(&po), Some(&json!({"user": guest, "provider": "guest"})));
    assert_eq!((a.status, a.code()), (403, Some("denied")), "{}", a.raw);
    let a = os("/v1/login", std::slice::from_ref(&po), Some(&body));
    assert_eq!(a.status, 200, "{}", a.raw);
    let (sid, csrf) = (a.cookie().unwrap(), a.body["value"]["csrf"].as_str().unwrap().to_string());
    let cookie = ("Cookie", format!("bos_sid={sid}"));
    let c = json!({"cmd": "os_login_status"});
    // A call with the cookie alone: no CSRF header, a wrong one, another origin.
    assert_eq!(os("/v1/call", &[po.clone(), cookie.clone()], Some(&c)).code(), Some("csrf"));
    assert_eq!(os("/v1/call", &[po.clone(), cookie.clone(), ("X-BOS-CSRF", "x".into())], Some(&c)).code(), Some("csrf"));
    assert_eq!(os("/v1/call", &[cookie.clone(), ("X-BOS-CSRF", csrf.clone())], Some(&c)).code(), Some("origin"));
    let ok = os("/v1/call", &[po.clone(), cookie.clone(), ("X-BOS-CSRF", csrf.clone())], Some(&c));
    assert_eq!((ok.status, ok.body["value"]["user"].as_str()), (200, Some("owner")), "{}", ok.raw);
    // The Secure flag: os.example is not a loopback name.
    assert!(a.header("Set-Cookie").unwrap().contains("; Secure"));
}

/// PAIR-FIX-1: a server set up at the address it prints (`http://localhost:<port>`) is the same server at `127.0.0.1`, where a
/// computer paired on this PC opens it: it signs in and its live connection opens. Another port, scheme or name is still refused,
/// and a signed-in page at a refused address is told which address to open.
#[test]
fn localhost_and_127_0_0_1_are_one_server_and_a_refused_address_is_named() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    // Port 0: the gateway starts first, then its own localhost origin is the listed one (as the first-run setup records it).
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let port = gw.addr().port();
    drop(gw);
    let listen = format!("127.0.0.1:{port}");
    let settings = |origins: Vec<String>| WebSettings { listen: listen.clone(), public_origins: origins, allowed_hosts: vec!["os.example".into()], ..loopback() };
    let gw = Gateway::start(shell_on(&paths), settings(vec![format!("http://localhost:{port}")]), true).unwrap();
    let addr = gw.addr();
    let body = json!({"user": "owner", "password": OWNER_PW});
    let a = send(addr, "POST", "/v1/login", &[("Origin", format!("http://127.0.0.1:{port}"))], Some(&body));
    assert_eq!(a.status, 200, "{}", a.raw);
    let cookie = ("Cookie", format!("bos_sid={}", a.cookie().unwrap()));
    assert!(ws_connect(addr, &[("Origin", format!("http://127.0.0.1:{port}")), cookie.clone()]).is_ok(), "the live connection opens");
    assert_eq!(send(addr, "GET", "/v1/session", std::slice::from_ref(&cookie), None).body["value"]["openAt"], Value::Null);
    // Another server on this host has a session cookie of the same name: ours still counts, whichever comes first, and is not cleared.
    let ours = cookie.1.clone();
    for both in [format!("bos_sid={}; {ours}", "x".repeat(43)), format!("{ours}; bos_sid={}", "x".repeat(43))] {
        let s = send(addr, "GET", "/v1/session", &[("Cookie", both)], None);
        assert_eq!(s.body["value"]["signedIn"], true, "{}", s.raw);
        assert!(s.header("Set-Cookie").is_none(), "{}", s.raw);
    }
    // A browser that holds two live sessions of this server: a sign-out leaves neither.
    let (one, two) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "sam", SAM_PW));
    let both = vec![origin(addr), ("Cookie", format!("bos_sid={}; bos_sid={}", one.sid, two.sid)), ("X-BOS-CSRF", one.csrf.clone())];
    assert_eq!(send(addr, "POST", "/v1/logout", &both, Some(&json!({}))).status, 200);
    assert_eq!(send(addr, "GET", "/v1/session", &both, None).body["value"]["signedIn"], false);
    // The same names with another port or scheme, or a name that only starts like one, are other origins.
    for (host, origin) in [("127.0.0.1:1", "http://127.0.0.1:1".to_string()), (&*listen, format!("https://127.0.0.1:{port}")), ("os.example", "http://os.example".into()), ("os.example", format!("http://localhost.os.example:{port}"))] {
        assert_eq!(send_host(addr, host, "/v1/login", &[("Origin", origin.clone())], Some(&body)).code(), Some("origin"), "{host} {origin}");
    }
    // Signed in but at an address it refuses: the page learns the one it accepts. Nobody signed in: nothing is said.
    assert_eq!(send_host(addr, "os.example", "/v1/session", std::slice::from_ref(&cookie), None).body["value"]["openAt"], json!(format!("http://localhost:{port}")));
    assert_eq!(send_host(addr, "os.example", "/v1/session", &[], None).body["value"]["openAt"], Value::Null);
    drop(gw);
    // A server with a real address does not accept loopback pages because of this.
    let gw = Gateway::start(shell_on(&paths), settings(vec!["https://os.example".into()]), true).unwrap();
    assert_eq!(send(gw.addr(), "POST", "/v1/login", &[("Origin", format!("http://127.0.0.1:{port}"))], Some(&body)).code(), Some("origin"));
}

/// TUNNEL-APPS-1: a POST refused by its headers alone (another origin, no session, a full server) is answered before its body was
/// read, and the body may still be on its way, as a browser sends it. The answer must reach the caller, not a reset connection.
#[test]
fn a_post_refused_before_its_body_is_read_still_gets_its_answer() {
    let d = tempfile::tempdir().unwrap();
    let gw = Gateway::start(shell_on(&login_on_home(d.path())), loopback(), true).unwrap();
    let addr = gw.addr();
    for (path, from, want) in [("/v1/call", format!("http://{addr}"), 401), ("/v1/login", "https://evil.example".into(), 403), ("/v1/logout", "https://evil.example".into(), 403), ("/nothing", format!("http://{addr}"), 405)] {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let body = vec![b'a'; 1_000_000];
        s.write_all(format!("POST {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {from}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes()).unwrap();
        // The server has answered and is done by now.
        std::thread::sleep(Duration::from_millis(200));
        s.write_all(&body).unwrap_or_else(|e| panic!("{path}: {e}"));
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert!(out.starts_with(format!("HTTP/1.1 {want} ").as_bytes()), "{path}: {}", String::from_utf8_lossy(&out));
    }
}

/// [`send`] naming `host` in the Host header.
fn send_host(addr: SocketAddr, host: &str, path: &str, headers: &[(&'static str, String)], body: Option<&Value>) -> Answer {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    let method = if body.is_some() { "POST" } else { "GET" };
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n");
    for (n, v) in headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    if body.is_some() {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(b.as_bytes()).unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let raw = String::from_utf8_lossy(&out).to_string();
    let status = raw.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let text = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    Answer { status, body: serde_json::from_str(&text).unwrap_or(Value::Null), raw }
}

#[test]
fn the_socket_needs_an_allowed_origin_and_runs_as_the_sessions_person() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let sam = sign_in(addr, "sam", SAM_PW);
    let cookie = ("Cookie", format!("bos_sid={}", sam.sid));
    // No cookie: sign_in. The cookie alone (no Origin) or from another origin: refused (CSWSH).
    assert_eq!(ws_connect(addr, &[origin(addr)]).err(), Some(401));
    assert_eq!(ws_connect(addr, &[cookie.clone()]).err(), Some(403));
    assert_eq!(ws_connect(addr, &[cookie.clone(), ("Origin", "http://evil.example".into())]).err(), Some(403));
    let mut ws = ws_connect(addr, &[cookie, origin(addr)]).unwrap();
    let a = ws_call(&mut ws, 1, "os_login_status");
    assert_eq!(a["value"]["user"].as_str(), Some("sam"), "{a}");
    // sam's role holds no os.users.manage: the rights check runs on the session's person.
    let a = ws_call(&mut ws, 2, "os_users_list");
    assert_eq!(a["code"].as_str(), Some("denied"), "{a}");
}

#[test]
fn an_unknown_user_and_a_wrong_password_get_the_same_answer_and_tries_are_limited() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let wrong = login(addr, "sam", "not-sams-password");
    let unknown = login(addr, "nobody", "not-sams-password");
    assert_eq!((wrong.status, &wrong.body), (unknown.status, &unknown.body), "no user enumeration");
    assert_eq!(wrong.code(), Some("sign_in_failed"));
    // Five failures in the minute for (address, sam), counting the one above; then even the right password waits.
    for _ in 0..4 {
        assert_eq!(login(addr, "sam", "not-sams-password").code(), Some("sign_in_failed"));
    }
    let a = login(addr, "sam", SAM_PW);
    assert_eq!((a.status, a.code()), (429, Some("rate_limited")), "{}", a.raw);
    assert!(a.header("Retry-After").is_some());
    // Another user from the same address is its own key.
    assert_eq!(login(addr, "owner", OWNER_PW).status, 200);
}

/// SEC-FRONT-ADDRESS: behind a front the server knows, a stranger who fails sign-ins with the owner's name locks out only themselves.
/// The front's address may change while the server runs, and only the exact address is believed.
#[test]
fn behind_a_front_a_stranger_cannot_lock_the_owners_sign_in() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let file = d.path().join("front-address");
    let wait = 600_000;
    let settings = WebSettings { trusted_proxies_file: file.to_string_lossy().into_owned(), login_backoff_ms: wait, login_backoff_max_ms: wait, ..loopback() };
    let gw = Gateway::start(shell_on(&paths), settings, true).unwrap();
    let addr = gw.addr();
    let from = |client: &str, user: &str, pw: &str| send(addr, "POST", "/v1/login", &[origin(addr), ("X-Forwarded-For", client.to_string())], Some(&json!({"user": user, "password": pw})));
    let fail = |client: &str, user: &str| (0..5).for_each(|_| assert_eq!(from(client, user, "wrong").code(), Some("sign_in_failed"), "{client} {user}"));

    // The reported fault: a front nobody named. Every visitor is one address, so the stranger's failures refuse sam.
    fail("203.0.113.66", "sam");
    assert_eq!(from("198.51.100.7", "sam", SAM_PW).code(), Some("rate_limited"));

    // A range is not an address: still nobody is believed.
    std::fs::write(&file, "127.0.0.0/8\n172.17.0.2\n").unwrap();
    assert_eq!(from("198.51.100.7", "sam", SAM_PW).code(), Some("rate_limited"));

    // The front's own address, with no restart.
    std::fs::write(&file, "127.0.0.1\n").unwrap();
    fail("203.0.113.66", "owner");
    assert_eq!(from("203.0.113.66", "owner", OWNER_PW).code(), Some("rate_limited"), "the stranger waits");
    // An entry the visitor wrote themselves stands before the one the front added, and is not believed.
    assert_eq!(from("198.51.100.7, 203.0.113.66", "owner", OWNER_PW).code(), Some("rate_limited"));
    assert_eq!(from("198.51.100.7", "owner", OWNER_PW).status, 200, "the owner signs in from their own address");

    // The front is gone: the header counts for nothing again.
    std::fs::remove_file(&file).unwrap();
    assert_eq!(from("198.51.100.8", "sam", SAM_PW).code(), Some("rate_limited"));
}

#[test]
fn a_locked_session_answers_locked_until_its_person_unlocks_it() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let b = sign_in(addr, "sam", SAM_PW);
    let mut ws = ws_connect(addr, &[("Cookie", format!("bos_sid={}", b.sid)), origin(addr)]).unwrap();
    assert_eq!(send(addr, "POST", "/v1/lock", &b.headers(addr), Some(&json!({}))).status, 200);
    assert_eq!(call(addr, &b, "os_login_status").code(), Some("locked"));
    assert_eq!(ws_call(&mut ws, 1, "os_login_status")["code"].as_str(), Some("locked"));
    assert_eq!(send(addr, "GET", "/v1/session", &b.headers(addr), None).body["value"]["locked"], json!(true));
    let unlock = |pw: &str| send(addr, "POST", "/v1/unlock", &b.headers(addr), Some(&json!({"password": pw})));
    assert_eq!(unlock(OWNER_PW).code(), Some("sign_in_failed"), "another person's password");
    assert_eq!(call(addr, &b, "os_login_status").code(), Some("locked"));
    assert_eq!(unlock(SAM_PW).status, 200);
    assert_eq!(call(addr, &b, "os_login_status").status, 200);
    assert_eq!(ws_call(&mut ws, 2, "os_login_status")["value"]["user"].as_str(), Some("sam"));
}

/// UNIFY-4: `os_lock` over `/v1` (HTTP or the socket) locks the calling browser session, the state `POST /v1/lock` sets, and never
/// another session or the host's own screen lock. The sign-in screen's calls are refused over the network (WEB-3: the user list
/// is never sent, guest never accepted; a person signs in at `POST /v1/login`).
#[test]
fn os_lock_locks_the_calling_session_and_the_sign_in_screen_calls_stay_off_the_network() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let sam = sign_in(addr, "sam", SAM_PW);
    let owner = sign_in(addr, "owner", OWNER_PW);
    let mut ws = ws_connect(addr, &[("Cookie", format!("bos_sid={}", sam.sid)), origin(addr)]).unwrap();
    let unlock = |b: &Browser, pw: &str| send(addr, "POST", "/v1/unlock", &b.headers(addr), Some(&json!({"password": pw})));

    // Over HTTP: sam's session locks; the owner's does not; the host's one-session lock stays off.
    let a = call(addr, &sam, "os_lock");
    assert_eq!((a.status, &a.body["value"]), (200, &json!({"locked": true})), "{}", a.raw);
    assert_eq!(call(addr, &sam, "os_login_status").code(), Some("locked"));
    assert_eq!(ws_call(&mut ws, 1, "os_login_status")["code"].as_str(), Some("locked"));
    assert_eq!(send(addr, "GET", "/v1/session", &sam.headers(addr), None).body["value"]["locked"], json!(true));
    assert_eq!(call(addr, &owner, "os_login_status").status, 200);
    assert!(!battalion_host::shell::access::shell_locked());
    assert_eq!(unlock(&sam, SAM_PW).status, 200);

    // Over the socket: the same.
    assert_eq!(ws_call(&mut ws, 2, "os_lock")["value"], json!({"locked": true}));
    assert_eq!(call(addr, &sam, "os_login_status").code(), Some("locked"));
    assert_eq!(unlock(&sam, SAM_PW).status, 200);
    assert_eq!(ws_call(&mut ws, 3, "os_login_status")["value"]["user"].as_str(), Some("sam"));

    // The sign-in screen's calls: refused over the network, naming nobody.
    for cmd in ["os_login_users", "os_login_submit", "os_login_guest"] {
        let a = call(addr, &owner, cmd);
        assert_eq!(a.code(), Some("not_available"), "{cmd}: {}", a.raw);
        assert!(!a.raw.contains("\"sam\""), "{cmd} names a user: {}", a.raw);
        assert_eq!(ws_call(&mut ws, 9, cmd)["code"].as_str(), Some("not_available"), "{cmd} over the socket");
    }
}

#[test]
fn sign_out_and_removing_the_person_close_their_sockets() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    // Sign-out: the row goes, the socket closes, the cookie no longer works.
    let owner = sign_in(addr, "owner", OWNER_PW);
    let mut ws = ws_connect(addr, &[("Cookie", format!("bos_sid={}", owner.sid)), origin(addr)]).unwrap();
    let out = send(addr, "POST", "/v1/logout", &owner.headers(addr), Some(&json!({})));
    assert_eq!(out.status, 200);
    assert!(out.header("Set-Cookie").unwrap().contains("Max-Age=0"));
    assert!(closes_within(&mut ws, Duration::from_secs(5)), "a signed-out session's socket closes");
    assert_eq!(call(addr, &owner, "os_login_status").code(), Some("sign_in"));

    // Removal: the owner removes sam; sam's socket closes and the cookie no longer works.
    let owner = sign_in(addr, "owner", OWNER_PW);
    let sam = sign_in(addr, "sam", SAM_PW);
    let mut ws = ws_connect(addr, &[("Cookie", format!("bos_sid={}", sam.sid)), origin(addr)]).unwrap();
    assert_eq!(ws_call(&mut ws, 1, "os_login_status")["value"]["user"].as_str(), Some("sam"));
    let r = send(addr, "POST", "/v1/call", &owner.headers(addr), Some(&json!({"cmd": "os_users_remove", "args": {"id": "sam"}})));
    assert_eq!(r.status, 200, "{}", r.raw);
    assert!(closes_within(&mut ws, Duration::from_secs(5)), "a removed person's socket closes");
    assert_eq!(call(addr, &sam, "os_login_status").code(), Some("sign_in"));
    // Added again under the same id: a new person, the old cookie still does not sign them in.
    battalion_host::usermgmt::add(&paths, "sam", "Sam", "user", 99).unwrap();
    assert_eq!(call(addr, &sam, "os_login_status").code(), Some("sign_in"));
}

/// One person opens as many tabs as they can, over two sessions: they get their share, and the others still get in.
#[test]
fn one_persons_sockets_leave_the_server_to_the_others() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let sams = [sign_in(addr, "sam", SAM_PW), sign_in(addr, "sam", SAM_PW)];
    let owner = sign_in(addr, "owner", OWNER_PW);
    let open = |b: &Browser| ws_connect(addr, &[("Cookie", format!("bos_sid={}", b.sid)), origin(addr)]);
    let mut tabs = Vec::new();
    let refused = (0..WebSettings::default().max_connections + 1).find_map(|i| match open(&sams[i % 2]) {
        Ok(ws) => {
            tabs.push(ws);
            None
        }
        Err(status) => Some(status),
    });
    assert_eq!((tabs.len(), refused), (16, Some(503)), "many tabs open, then busy, well under web.maxConnections");
    // The tabs they have work, and so do their other requests; the owner signs in, calls and opens a tab.
    for (i, ws) in tabs.iter_mut().enumerate() {
        assert_eq!(ws_call(ws, i as u64, "os_login_status")["value"]["user"].as_str(), Some("sam"));
    }
    assert_eq!(call(addr, &sams[0], "os_login_status").status, 200);
    assert_eq!(call(addr, &owner, "os_login_status").status, 200);
    let mut ws = open(&owner).expect("the owner's tab opens");
    assert_eq!(ws_call(&mut ws, 1, "os_login_status")["value"]["user"].as_str(), Some("owner"));
    // A closed tab gives its place back.
    tabs.pop().unwrap().close(None).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while open(&sams[1]).map(|ws| tabs.push(ws)).is_err() {
        assert!(Instant::now() < end, "the place of a closed tab is free again");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_session_ends_after_its_idle_time() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), WebSettings { session_idle_ms: 60_000, ..loopback() }, true).unwrap();
    let addr = gw.addr();
    let b = sign_in(addr, "sam", SAM_PW);
    assert_eq!(call(addr, &b, "os_login_status").status, 200);
    gw.advance_clock(30_000);
    assert_eq!(call(addr, &b, "os_login_status").status, 200, "a use inside the idle time keeps it");
    gw.advance_clock(61_000);
    assert_eq!(call(addr, &b, "os_login_status").code(), Some("sign_in"));
    let s = send(addr, "GET", "/v1/session", &b.headers(addr), None);
    assert_eq!(s.body["value"]["signedIn"], json!(false));
}

/// A redirect provider for the test: `start` sends the browser to an identity page with the state; `finish` reads `user` from
/// the callback's query.
struct FakeIdp;
impl RedirectSignIn for FakeIdp {
    fn id(&self) -> &str {
        "test-idp"
    }
    fn start(&self, state: &str, callback: &str) -> Result<String, String> {
        Ok(format!("https://idp.example/auth?state={state}&cb={callback}"))
    }
    fn finish(&self, query: &str, _callback: &str) -> Result<String, String> {
        query.split('&').find_map(|kv| kv.strip_prefix("user=")).map(str::to_string).ok_or_else(|| "no user".into())
    }
}

#[test]
fn redirect_sign_in_routes_dispatch_by_provider_id() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start_with(shell_on(&paths), loopback(), Options { sign_in: true, redirects: vec![Arc::new(FakeIdp)] }).unwrap();
    let addr = gw.addr();
    assert_eq!(send(addr, "GET", "/v1/auth/password/start", &[], None).code(), Some("not_available"), "password signs in by /v1/login");
    assert_eq!(send(addr, "GET", "/v1/auth/nope/start", &[], None).status, 404);
    let s = send(addr, "GET", "/v1/session", &[], None);
    assert!(s.body["value"]["providers"].as_array().unwrap().contains(&json!("test-idp")), "{}", s.raw);
    assert!(!s.body["value"]["providers"].as_array().unwrap().contains(&json!("auto")));

    let start = send(addr, "GET", "/v1/auth/test-idp/start", &[], None);
    assert_eq!(start.status, 302, "{}", start.raw);
    let loc = start.header("Location").unwrap();
    assert!(loc.starts_with("https://idp.example/auth?state=") && loc.contains(&format!("cb=http://{addr}/v1/auth/test-idp/callback")), "{loc}");
    let state = loc.split("state=").nth(1).unwrap().split('&').next().unwrap().to_string();
    // A state never handed out: refused.
    assert_eq!(send(addr, "GET", "/v1/auth/test-idp/callback?state=forged&user=sam", &[], None).code(), Some("sign_in_failed"));
    let back = send(addr, "GET", &format!("/v1/auth/test-idp/callback?state={state}&user=sam"), &[], None);
    assert_eq!((back.status, back.header("Location").as_deref()), (302, Some("/")), "{}", back.raw);
    let b = Browser { sid: back.cookie().unwrap(), csrf: battalion_server::sessions::csrf_of(&back.cookie().unwrap()) };
    let c = call(addr, &b, "os_login_status");
    assert_eq!(c.body["value"]["user"].as_str(), Some("sam"), "{}", c.raw);
    // The state is used once.
    assert_eq!(send(addr, "GET", &format!("/v1/auth/test-idp/callback?state={state}&user=sam"), &[], None).code(), Some("sign_in_failed"));
}

/// The handshake returns before the gateway has subscribed the socket, so an event emitted right after it can be missed. Probe
/// (machine-wide `os://probe`, which `heard` drops) until both sockets have heard one: no sleep that depends on machine speed.
fn wait_subscribed(api: &ShellApi, a: &mut Ws, b: &mut Ws) {
    let (mut a_up, mut b_up) = (false, false);
    for _ in 0..100 {
        api.emit("os://probe", json!({}));
        a_up |= probed(a);
        b_up |= probed(b);
        if a_up && b_up {
            return;
        }
    }
    panic!("both sockets subscribe");
}

fn probed(ws: &mut Ws) -> bool {
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    }
    matches!(ws.read(), Ok(Message::Text(t)) if t.as_str().contains("os://probe"))
}

/// The event names `ws` is pushed within `wait` (frames of any other kind are ignored).
fn heard(ws: &mut Ws, wait: Duration) -> Vec<String> {
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    }
    let end = Instant::now() + wait;
    let mut got = Vec::new();
    while Instant::now() < end {
        match ws.read() {
            Ok(Message::Text(t)) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if let Some(e) = v["event"].as_str().filter(|e| *e != "os://probe") {
                    got.push(e.to_string());
                }
            }
            _ => {}
        }
    }
    got
}

/// WEB-FIX-3: a person's shell event (their file change, their keystore) reaches that person's sockets only, live and on resume
/// by `since`; a machine-wide event reaches everyone.
#[test]
fn web_fix_3_a_persons_shell_events_reach_only_their_sockets() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let api = shell_on(&paths);
    let gw = Gateway::start(api.clone(), loopback(), true).unwrap();
    let addr = gw.addr();
    let (alice, bob) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "sam", SAM_PW));
    let conn = |b: &Browser, q: &str| {
        let mut r = format!("ws://{addr}/v1/ws{q}").into_client_request().unwrap();
        for (n, v) in [("Cookie", format!("bos_sid={}", b.sid)), origin(addr)] {
            r.headers_mut().insert(n, v.parse().unwrap());
        }
        tungstenite::connect(r).unwrap().0
    };
    let (mut wa, mut wb) = (conn(&alice, ""), conn(&bob, ""));
    wait_subscribed(&api, &mut wa, &mut wb);
    let since = api.events().seq();

    api.emit_user("owner", "os://frame-fs-changed", json!({"id": "files"}));
    api.emit_user("owner", "os://keystore", json!({"unlocked": true}));
    api.emit_user_to("sam", "main", "os://os-notice", json!({"id": "n"}));
    api.emit("os://network", json!({"changed": true}));
    assert_eq!(heard(&mut wa, Duration::from_millis(700)), vec!["os://frame-fs-changed", "os://keystore", "os://network"], "alice: hers and the machine's");
    assert_eq!(heard(&mut wb, Duration::from_millis(700)), vec!["os://os-notice", "os://network"], "bob: his and the machine's, never alice's");

    // Resume from before all four: each socket gets only its own person's and the machine-wide events.
    drop((wa, wb));
    let (mut wa, mut wb) = (conn(&alice, &format!("?since={since}")), conn(&bob, &format!("?since={since}")));
    assert_eq!(heard(&mut wa, Duration::from_millis(700)), vec!["os://frame-fs-changed", "os://keystore", "os://network"]);
    assert_eq!(heard(&mut wb, Duration::from_millis(700)), vec!["os://os-notice", "os://network"]);
}

/// WEB-FIX-4: the per-person families (app-state, badge, open-file, action-request, collection-*) reach their person only.
#[test]
fn web_fix_4_app_badge_open_action_collection_events_reach_only_their_person() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let api = shell_on(&paths);
    let gw = Gateway::start(api.clone(), loopback(), true).unwrap();
    let addr = gw.addr();
    let (alice, bob) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "sam", SAM_PW));
    let conn = |b: &Browser, q: &str| {
        let mut r = format!("ws://{addr}/v1/ws{q}").into_client_request().unwrap();
        for (n, v) in [("Cookie", format!("bos_sid={}", b.sid)), origin(addr)] {
            r.headers_mut().insert(n, v.parse().unwrap());
        }
        tungstenite::connect(r).unwrap().0
    };
    let (mut wa, mut wb) = (conn(&alice, ""), conn(&bob, ""));
    wait_subscribed(&api, &mut wa, &mut wb);
    let since = api.events().seq();

    api.emit_user("owner", "os://app-state", json!({"id": "a"}));
    api.emit_user("sam", "os://badge", json!({"id": "a", "badge": "1"}));
    api.deliver_action("sam", "a"); // app-ensure + app-action for sam
    api.emit_user("owner", "os://open-file", json!({"id": "a", "path": "x"}));
    api.emit_user("sam", "os://action-request", json!({"rid": "r"}));
    api.emit_user("owner", "os://collection-request", json!({"deviceId": "d"}));
    api.emit("os://network", json!({"changed": true}));
    let want_a = vec!["os://app-state", "os://open-file", "os://collection-request", "os://network"];
    let want_b = vec!["os://badge", "os://app-ensure", "os://app-action", "os://action-request", "os://network"];
    assert_eq!(heard(&mut wa, Duration::from_millis(700)), want_a, "alice: hers and the machine's");
    assert_eq!(heard(&mut wb, Duration::from_millis(700)), want_b, "bob: his and the machine's");

    drop((wa, wb));
    let (mut wa, mut wb) = (conn(&alice, &format!("?since={since}")), conn(&bob, &format!("?since={since}")));
    assert_eq!(heard(&mut wa, Duration::from_millis(700)), want_a);
    assert_eq!(heard(&mut wb, Duration::from_millis(700)), want_b);
}

/// WEB-FIX-5: the events the host raises with no caller reach the person who owns them: an app's state by the person who acted,
/// an origin prompt and its answer by the person whose app asked. alice starts nothing and bob hears nothing of hers.
#[test]
fn web_fix_5_app_state_and_origin_prompt_reach_only_their_person() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let api = shell_on(&paths);
    let gw = Gateway::start(api.clone(), loopback(), true).unwrap();
    let addr = gw.addr();
    let (alice, bob) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "sam", SAM_PW));
    let conn = |b: &Browser| {
        let mut r = format!("ws://{addr}/v1/ws").into_client_request().unwrap();
        for (n, v) in [("Cookie", format!("bos_sid={}", b.sid)), origin(addr)] {
            r.headers_mut().insert(n, v.parse().unwrap());
        }
        tungstenite::connect(r).unwrap().0
    };
    let (mut wa, mut wb) = (conn(&alice), conn(&bob));
    wait_subscribed(&api, &mut wa, &mut wb);

    // app-state / app-updated: announced to the person who acted (alice), never bob.
    api.announce("owner", "some-app");
    api.updated("owner", &battalion_host::armory::Updated { id: "some-app".into(), from: "1".into(), to: "2".into() });
    assert_eq!(heard(&mut wa, Duration::from_millis(700)), vec!["os://app-state", "os://app-updated"]);
    assert!(heard(&mut wb, Duration::from_millis(700)).is_empty(), "bob hears nothing of alice's app");

    // net-origin-request / -answered (a timed-out prompt closes): bob's app asked, so only bob is shown it.
    let ask = battalion_host::net::OriginAsk { app: "some-app".into(), origin: "https://example.test".into(), local_net: false, insecure: false, reason: None, user: "sam".into() };
    assert!(!api.net_origin_prompt(&ask, Duration::from_millis(50)));
    assert_eq!(heard(&mut wb, Duration::from_millis(700)), vec!["os://net-origin-request", "os://net-origin-answered"]);
    assert!(heard(&mut wa, Duration::from_millis(700)).is_empty(), "alice is never shown bob's app prompt");
}

/// BUG (Windows, os error 33): bos-server holds its home lock before the first-run migration; the UR-2 backup used to
/// copy that locked file. The first run with a password file must work on a fresh home WITH the home lock held.
#[test]
fn the_first_run_with_a_password_file_migrates_while_the_server_holds_its_home_lock() {
    let d = tempfile::tempdir().unwrap();
    let p = Paths::new(d.path().join("h"));
    p.ensure().unwrap();
    test_home::pin_files_root(&p.os_json(), &d.path().join("h-files"));
    let _one = battalion_host::Lock::try_acquire(&p.server_lock()).expect("the home lock");
    let file = d.path().join("owner-secret");
    std::fs::write(&file, format!("{OWNER_PW}\n")).unwrap();
    assert_eq!(firstrun::prepare(&p, true, Some(file.to_str().unwrap()), None).unwrap(), FirstRun::PasswordFromFile);
    assert!(p.users_migrated());
}

/// UNIFY-1: a `windowed` app installed on the home (its main window is a float the browser shell draws).
fn install_windowed(paths: &Paths, id: &str) {
    let vdir = paths.version_dir(id, "1.0.0").unwrap();
    std::fs::create_dir_all(vdir.join("ui")).unwrap();
    std::fs::write(vdir.join("ui/index.html"), "<!doctype html>").unwrap();
    let manifest = json!({
        "manifest": 1, "id": id, "name": "Float Probe", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "ui": {"entry": "ui/index.html", "window": {"mode": "windowed", "width": 700, "height": 500}}
    });
    std::fs::write(vdir.join("app.json"), manifest.to_string()).unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    battalion_host::store::write_json(&paths.current_json(id).unwrap(), &cur).unwrap();
}

fn call_with(addr: SocketAddr, b: &Browser, cmd: &str, args: Value) -> Answer {
    send(addr, "POST", "/v1/call", &b.headers(addr), Some(&json!({"cmd": cmd, "args": args})))
}

/// UNIFY-1: a float moved in the browser is persisted for that person only. The owner and sam each open the same app's windowed
/// main window and drag it somewhere else: each one's geometry lands in their own `windows` row, each sees only their own window,
/// and a fresh server reopens each person's window where that person left it.
#[test]
fn unify_1_a_float_moved_in_the_browser_is_persisted_for_that_person_only() {
    const APP: &str = "float-probe";
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    install_windowed(&paths, APP);
    let api = shell_on(&paths);
    let gw = Gateway::start(api.clone(), loopback(), true).unwrap();
    let addr = gw.addr();
    let (owner, sam) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "sam", SAM_PW));
    let surface = json!({"w": 1600, "h": 900});
    let moved = |b: &Browser, x: f64, y: f64| {
        let a = call_with(addr, b, "os_shell_win_main", json!({"id": APP, "surface": surface}));
        assert_eq!(a.status, 200, "{}", a.raw);
        assert_eq!(a.body["value"]["kind"], "float", "{}", a.raw);
        let wid = a.body["value"]["wid"].as_str().unwrap().to_string();
        let a = call_with(addr, b, "os_shell_win_bounds", json!({"id": APP, "wid": wid, "surface": surface, "bounds": {"x": x, "y": y, "w": 700, "h": 500}}));
        assert_eq!(a.status, 200, "{}", a.raw);
        wid
    };
    moved(&owner, 100.0, 110.0);
    moved(&sam, 300.0, 310.0);
    // Each sees only their own window, where they put it.
    for (b, x) in [(&owner, 100.0), (&sam, 300.0)] {
        let a = call_with(addr, b, "os_shell_win", json!({"id": APP, "cmd": "os_win_list"}));
        let list = a.body["value"].as_array().unwrap();
        assert_eq!(list.len(), 1, "{}", a.raw);
        assert_eq!(list[0]["bounds"]["x"].as_f64(), Some(x), "{}", a.raw);
    }
    // Sam may not act on a window by a wid of the owner's desk that sam's desk does not have.
    let a = call_with(addr, &sam, "os_shell_win", json!({"id": APP, "cmd": "os_win_close", "args": {"wid": "w-float-probe-9"}}));
    assert_eq!((a.body["ok"].as_bool(), a.body["error"].as_str()), (Some(false), Some("no window w-float-probe-9")), "{}", a.raw);
    api.core.windows.flush();
    let read = |p: &Paths| -> Value { serde_json::from_slice(&std::fs::read(p.windows_file(APP)).unwrap()).unwrap() };
    let sam_paths = paths.as_user(&UserId::new("sam").unwrap());
    assert_eq!(read(&paths)["bos:main"]["bounds"]["x"].as_f64(), Some(100.0), "the owner's row");
    assert_eq!(read(&sam_paths)["bos:main"]["bounds"]["x"].as_f64(), Some(300.0), "sam's row");
    assert_ne!(paths.windows_file(APP), sam_paths.windows_file(APP));
    drop(gw);

    // A fresh server: each person's window opens where that person left it.
    let api2 = shell_on(&paths);
    let gw2 = Gateway::start(api2, loopback(), true).unwrap();
    let addr2 = gw2.addr();
    for (user, pw, x) in [("owner", OWNER_PW, 100.0), ("sam", SAM_PW, 300.0)] {
        let b = sign_in(addr2, user, pw);
        let a = call_with(addr2, &b, "os_shell_win_main", json!({"id": APP, "surface": surface}));
        assert_eq!(a.body["value"]["bounds"]["x"].as_f64(), Some(x), "{user}: {}", a.raw);
    }
}

/// WEB-PARITY-1 (owner 12-12: "Writer window does not minimize maximize"): an app whose main window is `fill` (Writer: no mode
/// set) opens in a browser as its own float at the manifest's size, with the full bar, and minimizes, maximizes, restores and closes
/// through the same calls as on the desktop. Before, it filled the page with no bar of its own, under an OS bar that does nothing.
#[test]
fn web_parity_1_a_fill_app_is_its_own_window_in_the_browser() {
    const APP: &str = "writer";
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    install_windowed(&paths, APP);
    let vdir = paths.version_dir(APP, "1.0.0").unwrap();
    let manifest = json!({
        "manifest": 1, "id": APP, "name": "Writer", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "ui": {"entry": "ui/index.html", "window": {"width": 1100, "height": 760}}
    });
    std::fs::write(vdir.join("app.json"), manifest.to_string()).unwrap();
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let owner = sign_in(addr, "owner", OWNER_PW);
    let surface = json!({"w": 1600, "h": 900});
    let a = call_with(addr, &owner, "os_shell_win_main", json!({"id": APP, "surface": surface}));
    assert_eq!(a.status, 200, "{}", a.raw);
    let w = &a.body["value"];
    assert_eq!((w["kind"].as_str(), w["main"].as_bool()), (Some("float"), Some(true)), "{}", a.raw);
    assert_ne!(w["taskbar"].as_bool(), Some(false), "it has its taskbar entry: {}", a.raw);
    assert_eq!((w["bounds"]["w"].as_f64(), w["bounds"]["h"].as_f64()), (Some(1100.0), Some(760.0)), "{}", a.raw);
    for c in ["minimize", "maximize", "close"] {
        assert_eq!(w["chrome"][c].as_bool(), Some(true), "{c}: {}", a.raw);
    }
    let wid = w["wid"].as_str().unwrap().to_string();
    let run = |cmd: &str| {
        let a = call_with(addr, &owner, "os_shell_win", json!({"id": APP, "cmd": cmd, "surface": surface, "args": {"wid": wid}}));
        assert_eq!(a.body["ok"].as_bool(), Some(true), "{cmd}: {}", a.raw);
        a.body["value"].clone()
    };
    assert_eq!(run("os_win_minimize")["state"], "minimized");
    // The taskbar's click on a minimized main window: os_shell_win_main brings it back.
    let a = call_with(addr, &owner, "os_shell_win_main", json!({"id": APP, "surface": surface}));
    assert_eq!((a.body["value"]["wid"].as_str(), a.body["value"]["state"].as_str()), (Some(wid.as_str()), Some("normal")), "{}", a.raw);
    assert_eq!(run("os_win_maximize")["state"], "maximized");
    assert_eq!(run("os_win_restore")["state"], "normal");
    run("os_win_close");
    let a = call_with(addr, &owner, "os_shell_win", json!({"id": APP, "cmd": "os_win_list"}));
    assert_eq!(a.body["value"].as_array().map(Vec::len), Some(0), "{}", a.raw);
}

/// WEB-FIX-10: the browser's Start > Exit. A sign-out with the cookie but no `x-bos-csrf` (what the shell sent before the fix) is
/// refused and leaves the person signed in; the shell now reads the token from `GET /v1/session` first, and that token signs out.
#[test]
fn a_sign_out_needs_the_csrf_token_that_the_session_read_gives() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let owner = sign_in(addr, "owner", OWNER_PW);
    let cookie = ("Cookie", format!("bos_sid={}", owner.sid));
    let refused = send(addr, "POST", "/v1/logout", &[origin(addr), cookie.clone()], Some(&json!({})));
    assert_eq!(refused.status, 403, "{}", refused.raw);
    assert_eq!(refused.code(), Some("csrf"));
    assert_eq!(call(addr, &owner, "os_login_status").status, 200, "a refused sign-out leaves the session");
    let s = send(addr, "GET", "/v1/session", &[cookie.clone()], None);
    let csrf = s.body["value"]["csrf"].as_str().expect("the session read gives the csrf token").to_string();
    let out = send(addr, "POST", "/v1/logout", &[origin(addr), cookie, ("X-BOS-CSRF", csrf)], Some(&json!({})));
    assert_eq!(out.status, 200, "{}", out.raw);
    assert_eq!(call(addr, &owner, "os_login_status").code(), Some("sign_in"));
}

/// An upload of `bytes` to `path` (octet-stream, the shape `/v1/upload` takes).
fn upload_raw(addr: SocketAddr, b: &Browser, path: &str, bytes: &[u8]) -> Answer {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut head = format!("POST /v1/upload?path={path} HTTP/1.1\r\nHost: {addr}\r\n");
    for (n, v) in b.headers(addr) {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    head.push_str(&format!("Content-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n", bytes.len()));
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(bytes).unwrap();
    let mut out = Vec::new();
    if let Err(e) = s.read_to_end(&mut out) {
        assert!(!out.is_empty(), "{e}");
    }
    let raw = String::from_utf8_lossy(&out).to_string();
    let status = raw.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let text = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    Answer { status, body: serde_json::from_str(&text).unwrap_or(Value::Null), raw }
}

/// WEB-FIX-11: a locked owner session refuses an owner call (`os_users_list`) on `/v1/call` and `/v1/ws`, and refuses
/// `/v1/upload` and `/v1/files`, with `locked`; the same requests work once it is unlocked.
#[test]
fn web_fix_11_a_locked_session_refuses_call_socket_upload_and_files() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let owner = sign_in(addr, "owner", OWNER_PW);
    let mut ws = ws_connect(addr, &[("Cookie", format!("bos_sid={}", owner.sid)), origin(addr)]).unwrap();
    assert_eq!(upload_raw(addr, &owner, "a.txt", b"a").status, 200, "unlocked upload");

    assert_eq!(send(addr, "POST", "/v1/lock", &owner.headers(addr), Some(&json!({}))).status, 200);
    assert_eq!(call(addr, &owner, "os_users_list").code(), Some("locked"));
    assert_eq!(ws_call(&mut ws, 1, "os_users_list")["code"].as_str(), Some("locked"));
    let up = upload_raw(addr, &owner, "b.txt", b"b");
    assert_eq!((up.status, up.code()), (409, Some("locked")), "{}", up.raw);
    for p in ["/v1/files/", "/v1/files/a.txt"] {
        let a = send(addr, "GET", p, &owner.headers(addr), None);
        assert_eq!((a.status, a.code()), (409, Some("locked")), "{p}: {}", a.raw);
    }

    assert_eq!(send(addr, "POST", "/v1/unlock", &owner.headers(addr), Some(&json!({"password": OWNER_PW}))).status, 200);
    assert_eq!(call(addr, &owner, "os_users_list").status, 200);
    assert_eq!(ws_call(&mut ws, 2, "os_users_list")["ok"], json!(true));
    assert_eq!(send(addr, "GET", "/v1/files/a.txt", &owner.headers(addr), None).status, 200);
}

/// WEB-FIX-11: a session locked before a restart comes back locked on every route; one that was not locked comes back open, and
/// `os_login_status` says so (it used to report the host's start-time screen lock, `locked: true`, to an open session: the
/// WEB-10 finding).
#[test]
fn web_fix_11_the_lock_survives_a_restart_and_os_login_status_reports_the_sessions_lock() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let (owner, sam) = (sign_in(gw.addr(), "owner", OWNER_PW), sign_in(gw.addr(), "sam", SAM_PW));
    assert_eq!(call(gw.addr(), &owner, "os_login_status").body["value"]["locked"], json!(false));
    assert_eq!(send(gw.addr(), "POST", "/v1/lock", &owner.headers(gw.addr()), Some(&json!({}))).status, 200);
    drop(gw);

    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    // The owner's session: locked on every route.
    assert_eq!(send(addr, "GET", "/v1/session", &owner.headers(addr), None).body["value"]["locked"], json!(true));
    let mut ws = ws_connect(addr, &[("Cookie", format!("bos_sid={}", owner.sid)), origin(addr)]).unwrap();
    for cmd in ["os_users_list", "os_login_status"] {
        assert_eq!(call(addr, &owner, cmd).code(), Some("locked"), "{cmd} over /v1/call");
        assert_eq!(ws_call(&mut ws, 1, cmd)["code"].as_str(), Some("locked"), "{cmd} over /v1/ws");
    }
    assert_eq!(upload_raw(addr, &owner, "c.txt", b"c").code(), Some("locked"));
    assert_eq!(send(addr, "GET", "/v1/files/", &owner.headers(addr), None).code(), Some("locked"));
    // Sam's session was never locked: open, and os_login_status says so on both routes.
    let a = call(addr, &sam, "os_login_status");
    assert_eq!((a.status, &a.body["value"]["locked"]), (200, &json!(false)), "{}", a.raw);
    let mut sam_ws = ws_connect(addr, &[("Cookie", format!("bos_sid={}", sam.sid)), origin(addr)]).unwrap();
    assert_eq!(ws_call(&mut sam_ws, 1, "os_login_status")["value"]["locked"], json!(false));
    // Unlocked, the owner's call runs.
    assert_eq!(send(addr, "POST", "/v1/unlock", &owner.headers(addr), Some(&json!({"password": OWNER_PW}))).status, 200);
    assert_eq!(call(addr, &owner, "os_users_list").status, 200);
}

// ---- SEC-REVIEW-2: what someone who never signs in can hold open -------------------------------------------------------------------

/// The start of a `POST` to `path` that says `len` bytes of JSON will come.
fn begin(addr: SocketAddr, path: &str, len: usize) -> TcpStream {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    s.write_all(format!("POST {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\n\r\n").as_bytes()).unwrap();
    s
}

/// A body that trickles in before any sign-in is over after `web.readTimeoutMs`, however steadily its bytes come; a large one is refused
/// before it is read. The same for every route that reads a body from nobody in particular.
#[test]
fn a_body_before_the_sign_in_has_a_time_and_a_size() {
    let d = tempfile::tempdir().unwrap();
    let gw = Gateway::start(shell_on(&login_on_home(d.path())), WebSettings { read_timeout_ms: 1000, ..loopback() }, true).unwrap();
    let addr = gw.addr();
    for path in ["/v1/login", "/v1/setup", "/v1/unlock", "/v1/peer/pair"] {
        let mut s = begin(addr, path, 4000);
        s.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        let (t, mut over) = (Instant::now(), false);
        while !over && t.elapsed() < Duration::from_secs(6) {
            // One byte each 200 ms: no single read waits long.
            over = s.write_all(b" ").is_err() || !matches!(s.read(&mut [0u8; 64]), Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut));
        }
        assert!(over, "{path}: still reading after {:?}", t.elapsed());
        let mut big = begin(addr, path, 1024 * 1024);
        let mut out = String::new();
        let t = Instant::now();
        let _ = big.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 413"), "{path}: {out}");
        assert!(t.elapsed() < Duration::from_millis(900), "{path}: refused by its length, not after a wait");
    }
}

/// One address has only so many unfinished requests open before it signs in, in their head or their body; more are told so, the people
/// who are signed in go on, and a place is free again as soon as one is over.
#[test]
fn one_address_holds_only_so_many_unfinished_requests() {
    let d = tempfile::tempdir().unwrap();
    let web: WebSettings = serde_json::from_value(json!({"listen": "127.0.0.1:0", "readTimeoutMs": 4000, "unsignedMaxPerAddress": 3})).unwrap();
    let gw = Gateway::start(shell_on(&login_on_home(d.path())), web, true).unwrap();
    let addr = gw.addr();
    let login = || {
        let a = send(addr, "POST", "/v1/login", &[origin(addr)], Some(&json!({"user": "owner", "password": OWNER_PW})));
        (a.status, a.code().map(String::from))
    };
    assert_eq!(login().0, 200);
    let bodies: Vec<TcpStream> = (0..2).map(|_| begin(addr, "/v1/login", 100)).collect();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(login().0, 200, "two unfinished: a third is fine");
    let mut heads = vec![TcpStream::connect(addr).unwrap()];
    heads[0].write_all(b"GET / HTTP/1.1\r\nHo").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(login(), (503, Some("busy".into())), "three unfinished");
    drop(heads);
    drop(bodies);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(login().0, 200, "their places are free again");
    // Refused at once, but the rest of the request is still on its way: that holds a place too.
    let refused: Vec<TcpStream> = (0..3).map(|_| begin(addr, "/v1/login", 1024 * 1024)).collect();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(login().0, 503, "three answers whose request goes on");
    drop(refused);
}

/// BUG-HUNT-2: "Ask for a sign-in" turned off in Settings left a server that did not start again (a public address with login off is
/// refused), or one that let anyone in as its owner (a loopback address, a proxy in front). A server refuses it and says why; its
/// status says the sign-in is fixed, so Settings shows no switch for it.
#[test]
fn a_server_never_turns_its_sign_in_off() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let b = sign_in(addr, "owner", OWNER_PW);
    let off = send(addr, "POST", "/v1/call", &b.headers(addr), Some(&json!({"cmd": "os_login_set", "args": {"enabled": false}})));
    assert_eq!(off.body["ok"], json!(false), "{}", off.raw);
    assert!(off.body["error"].as_str().unwrap().contains("anyone who opens its address"), "{}", off.raw);
    assert!(battalion_server::login_on(&paths), "still on after a restart");
    let on = send(addr, "POST", "/v1/call", &b.headers(addr), Some(&json!({"cmd": "os_login_set", "args": {"enabled": true}})));
    assert_eq!(on.body["ok"], json!(true), "{}", on.raw);
    assert_eq!(call(addr, &b, "os_login_status").body["value"]["alwaysSignIn"], json!(true));
}

/// BUG-HUNT-2: Settings says a person added there signs in with their own name; only an id made from it, shown nowhere, worked
/// ("sam-o-neil"), so anyone with a space or an accent in their name could not sign in.
#[test]
fn an_added_person_signs_in_with_the_name_they_were_given() {
    let d = tempfile::tempdir().unwrap();
    let paths = login_on_home(d.path());
    let gw = Gateway::start(shell_on(&paths), loopback(), true).unwrap();
    let addr = gw.addr();
    let b = sign_in(addr, "owner", OWNER_PW);
    let owner = |cmd: &str, args: Value| send(addr, "POST", "/v1/call", &b.headers(addr), Some(&json!({"cmd": cmd, "args": args}))).body;
    assert_eq!(owner("os_users_add", json!({"id": "zoe-o-neil", "name": "Zo\u{eb} O'Neil", "role": "user"}))["ok"], json!(true));
    assert_eq!(owner("os_users_password_set", json!({"id": "zoe-o-neil", "password": "a long enough one"}))["ok"], json!(true));
    for name in ["Zo\u{eb} O'Neil", " zo\u{eb} o'neil ", "zoe-o-neil"] {
        let s = sign_in(addr, name, "a long enough one");
        assert_eq!(call(addr, &s, "os_login_status").body["ok"], json!(true), "{name}");
    }
    // A name stands for one person: a second one is refused, with the way out.
    let twice = owner("os_users_add", json!({"id": "zoe-2", "name": "ZO\u{cb} O'NEIL", "role": "user"}));
    assert_eq!(twice["ok"], json!(false), "{twice}");
    assert!(twice["error"].as_str().unwrap().contains("already signs in with that name"), "{twice}");
}

/// LOCK-PERSON-1: the owner leaves their page open, and Sam signs in in the same browser. The owner's session there ends: a tab of theirs
/// that is still open hears nothing and reaches nothing more, and what they had in another browser goes on.
#[test]
fn another_persons_sign_in_in_the_same_browser_ends_the_session_of_the_one_before() {
    let d = tempfile::tempdir().unwrap();
    let gw = Gateway::start(shell_on(&login_on_home(d.path())), loopback(), true).unwrap();
    let addr = gw.addr();
    let (tab, elsewhere) = (sign_in(addr, "owner", OWNER_PW), sign_in(addr, "owner", OWNER_PW));
    let mut socket = ws_connect(addr, &[("Cookie", format!("bos_sid={}", tab.sid)), origin(addr)]).unwrap();
    assert_eq!(ws_call(&mut socket, 1, "os_login_status")["ok"], true);

    // A wrong password costs the owner nothing.
    let with_cookie = [origin(addr), ("Cookie", format!("bos_sid={}", tab.sid))];
    assert_eq!(send(addr, "POST", "/v1/login", &with_cookie, Some(&json!({"user": "sam", "password": "nope"}))).status, 401);
    assert_eq!(call(addr, &tab, "os_login_status").status, 200);

    let a = send(addr, "POST", "/v1/login", &with_cookie, Some(&json!({"user": "sam", "password": SAM_PW})));
    assert_eq!(a.status, 200, "{}", a.raw);
    let sam = Browser { sid: a.cookie().unwrap(), csrf: a.body["value"]["csrf"].as_str().unwrap().to_string() };
    assert_eq!(call(addr, &sam, "os_login_status").status, 200);
    assert_eq!(call(addr, &tab, "os_login_status").status, 401, "the owner's page in Sam's browser reaches nothing");
    assert!(closes_within(&mut socket, Duration::from_secs(5)), "and its socket ends");
    assert_eq!(call(addr, &elsewhere, "os_login_status").status, 200, "the owner's other browser goes on");

    // The same person again in their own browser: nothing of theirs ends.
    let again = send(addr, "POST", "/v1/login", &[origin(addr), ("Cookie", format!("bos_sid={}", elsewhere.sid))], Some(&json!({"user": "owner", "password": OWNER_PW})));
    assert_eq!(again.status, 200);
    assert_eq!(call(addr, &elsewhere, "os_login_status").status, 200);
}
