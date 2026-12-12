// SPDX-License-Identifier: MPL-2.0
//! PCREPO-1/2: the "My apps" share server, end to end on loopback (port 0, temp home, test keys made here).
//! The LAN mode is never started in tests; its bind address and peer filter are unit tests in the module.

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcrepo::{tls, PcRepo, Settings, Status};
use battalion_host::Paths;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

struct Home {
    _dir: tempfile::TempDir,
    paths: Paths,
    package: Vec<u8>,
    sig: String,
}

/// A home with the device key, a "My apps" repo holding `notes` (signed by the device key) and `other` (another key),
/// and a file outside the repo that traversal attempts aim at.
fn home() -> Home {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path());
    let key = DeviceKey::load_or_create(&paths).unwrap();
    let repo = dir.path().join("local-repos").join("my-apps");
    let app = repo.join("apps").join("notes");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(repo.join("apps").join("other")).unwrap();
    std::fs::write(repo.join("repo.json"), r#"{"schema":1,"name":"My apps"}"#).unwrap();
    let package = b"PK\x03\x04 pretend package bytes".to_vec();
    let pkg = app.join("notes-1.0.0-windows-x64.bosapp");
    std::fs::write(&pkg, &package).unwrap();
    let sig = key.sign(&package, "file:notes-1.0.0-windows-x64.bosapp");
    std::fs::write(app.join("notes-1.0.0-windows-x64.bosapp.minisig"), &sig).unwrap();
    let feed = app.join("stable.json");
    std::fs::write(&feed, serde_json::json!({"version": "1.0.0", "contract": 1, "platforms": {"windows-x64": {"url": file_url(&pkg), "signature": sig, "sha256": "00", "size": package.len()}}}).to_string()).unwrap();
    std::fs::write(repo.join("apps").join("other").join("stable.json"), "{}").unwrap();
    let catalog = serde_json::json!({"schema": 2, "apps": [
        {"id": "notes", "name": "Notes", "publicKey": key.public_line(), "contract": {"min": 1, "max": 1}, "channels": {"stable": file_url(&feed)}},
        {"id": "other", "name": "Other", "publicKey": "RWQsomeoneelse", "contract": {"min": 1, "max": 1}, "channels": {"stable": "apps/other/stable.json"}}
    ]});
    std::fs::write(repo.join("catalog.json"), catalog.to_string()).unwrap();
    std::fs::write(dir.path().join("secret.txt"), "outside the repo").unwrap();
    Home { _dir: dir, paths, package, sig }
}

fn settings() -> Settings {
    Settings { port: 0, io_timeout_ms: 5_000, ..Settings::default() }
}

struct Resp {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

impl Resp {
    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    fn header(&self, name: &str) -> Option<String> {
        self.headers.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
    }
}

type Tls = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

fn connect(addr: SocketAddr, pin: &str) -> std::io::Result<Tls> {
    let cfg = tls::pinned_client_config(pin)?;
    let conn = rustls::ClientConnection::new(cfg, "battalionos-pc".try_into().unwrap()).map_err(std::io::Error::other)?;
    let sock = TcpStream::connect(addr)?;
    sock.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut s = rustls::StreamOwned::new(conn, sock);
    // Drive the handshake now, so a refused pin shows up here.
    while s.conn.is_handshaking() {
        s.conn.complete_io(&mut s.sock)?;
    }
    Ok(s)
}

fn send(s: &mut Tls, method: &str, path: &str, bearer: Option<&str>, extra: &str, body: &str) -> std::io::Result<Resp> {
    let auth = bearer.map(|b| format!("Authorization: Bearer {b}\r\n")).unwrap_or_default();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: pc\r\n{auth}{extra}Content-Length: {}\r\n\r\n{body}", body.len())?;
    s.flush()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    let mut r = Resp { status, headers: head, body: buf[end + 4..].to_vec() };
    let len: usize = r.header("content-length").unwrap().parse().unwrap();
    while r.body.len() < len {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        r.body.extend_from_slice(&chunk[..n]);
    }
    Ok(r)
}

fn get(addr: SocketAddr, pin: &str, path: &str, bearer: Option<&str>) -> Resp {
    send(&mut connect(addr, pin).unwrap(), "GET", path, bearer, "Connection: close\r\n", "").unwrap()
}

fn pair(addr: SocketAddr, pin: &str, code: &str) -> Resp {
    let body = serde_json::json!({"code": code, "deviceName": "Pixel 8"}).to_string();
    send(&mut connect(addr, pin).unwrap(), "POST", "/v1/pair", None, "Connection: close\r\n", &body).unwrap()
}

/// Sharing on (loopback), one paired device: (repo, addr, pin, bearer).
fn paired(h: &Home) -> (PcRepo, SocketAddr, String, String) {
    let r = PcRepo::with_settings(h.paths.clone(), settings());
    let st = r.set_sharing(true, false).unwrap();
    assert!(st.error.is_none(), "{:?}", st.error);
    let addr = r.listening().unwrap();
    let offer = r.pair().unwrap();
    let p = pair(addr, &offer.cert_pin, &offer.code);
    assert_eq!(p.status, 200, "{}", String::from_utf8_lossy(&p.body));
    let v = p.json();
    let bearer = format!("{}.{}", v["deviceId"].as_str().unwrap(), v["secret"].as_str().unwrap());
    (r, addr, offer.cert_pin, bearer)
}

#[test]
fn sharing_off_means_nothing_listens() {
    let h = home();
    let r = PcRepo::with_settings(h.paths.clone(), settings());
    let st = r.start_if_enabled();
    assert!(!st.enabled && st.listening.is_none() && r.listening().is_none());
    assert!(r.pair().is_err(), "no pairing while sharing is off");
    r.set_sharing(true, false).unwrap();
    let addr = r.listening().unwrap();
    assert!(TcpStream::connect(addr).is_ok());
    let Status { enabled, lan, listening, .. } = r.set_sharing(false, true).unwrap();
    assert!(!enabled && !lan && listening.is_none(), "off also clears the LAN opt-in");
    assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_err(), "nothing listens once sharing is off");
    // The switch is kept: a new host with the switch off starts nothing.
    assert!(PcRepo::with_settings(h.paths.clone(), settings()).start_if_enabled().listening.is_none());
}

#[test]
fn sharing_binds_loopback_only_without_the_lan_opt_in() {
    let h = home();
    let r = PcRepo::with_settings(h.paths.clone(), settings());
    r.set_sharing(true, false).unwrap();
    assert!(r.listening().unwrap().ip().is_loopback());
    let offer = r.pair().unwrap();
    assert_eq!(offer.endpoints, vec![format!("https://127.0.0.1:{}", r.listening().unwrap().port())]);
    // PCREPO-8: the short form (no name, no key; the pin as base64url; the code without dashes).
    let port = r.listening().unwrap().port();
    assert!(offer.payload.starts_with(&format!("battalion://pair?v=2&e=127.0.0.1:{port}&c=")), "{}", offer.payload);
    assert!(offer.payload.ends_with(&format!("&k={}", offer.code.replace('-', ""))) && offer.payload.len() <= 150, "{}", offer.payload);
    assert_eq!(battalion_host::armory::parse_pair(&offer.payload).unwrap().cert, offer.cert_pin);
    assert_eq!(Some(offer.publisher_key.clone()), r.status().publisher_key);
    // The switch survives a restart of the host.
    drop(r);
    let again = PcRepo::with_settings(h.paths.clone(), settings());
    let Status { enabled, lan, .. } = again.start_if_enabled();
    assert!(enabled && !lan && again.listening().unwrap().ip().is_loopback());
}

#[test]
fn auth_is_required_and_a_wrong_token_is_refused() {
    let h = home();
    let (_r, addr, pin, bearer) = paired(&h);
    assert_eq!(get(addr, &pin, "/v1/hello", None).status, 401);
    assert_eq!(get(addr, &pin, "/v1/catalog.json", None).status, 401);
    assert_eq!(get(addr, &pin, "/v1/apps/notes/stable.json", None).status, 401);
    let (id, _) = bearer.split_once('.').unwrap();
    assert_eq!(get(addr, &pin, "/v1/hello", Some(&format!("{id}.{}", "0".repeat(32)))).status, 401);
    assert_eq!(get(addr, &pin, "/v1/hello", Some("garbage")).status, 401);
    let hello = get(addr, &pin, "/v1/hello", Some(&bearer));
    assert_eq!(hello.status, 200);
    assert_eq!(hello.json()["repo"], "My apps");
    assert!(hello.json()["pub"].as_str().unwrap().starts_with("RW"));
}

#[test]
fn a_code_used_twice_and_an_expired_code_are_refused() {
    let h = home();
    let (r, addr, pin, _) = paired(&h);
    let offer = r.pair().unwrap();
    assert_eq!(pair(addr, &pin, &offer.code).status, 200);
    let twice = pair(addr, &pin, &offer.code);
    assert_eq!(twice.status, 401);
    assert!(twice.json()["error"].as_str().unwrap().contains("already used"));
    // A wrong attempt spends the code too.
    let offer = r.pair().unwrap();
    assert_eq!(pair(addr, &pin, "AAAA-AAAA-AAAA-AAAA").status, 401);
    assert_eq!(pair(addr, &pin, &offer.code).status, 401);
    assert_eq!(r.devices().len(), 2);

    let h2 = home();
    let short = PcRepo::with_settings(h2.paths.clone(), Settings { pair_code_ttl_ms: 1, ..settings() });
    short.set_sharing(true, false).unwrap();
    let offer = short.pair().unwrap();
    std::thread::sleep(Duration::from_millis(30));
    let late = pair(short.listening().unwrap(), &offer.cert_pin, &offer.code);
    assert_eq!(late.status, 401);
    assert!(late.json()["error"].as_str().unwrap().contains("expired"));
    assert!(short.devices().is_empty());
}

#[test]
fn only_my_apps_is_served_unchanged_and_traversal_is_refused() {
    let h = home();
    let (_r, addr, pin, bearer) = paired(&h);
    let b = Some(bearer.as_str());
    let cat = get(addr, &pin, "/v1/catalog.json", b);
    assert_eq!(cat.status, 200);
    let apps = cat.json()["apps"].as_array().unwrap().clone();
    assert_eq!(apps.len(), 1, "only entries signed by this PC's key: {apps:?}");
    assert_eq!(apps[0]["id"], "notes");
    assert_eq!(apps[0]["channels"]["stable"], "apps/notes/stable.json");
    assert!(!String::from_utf8_lossy(&cat.body).contains("file:"), "no local paths leave the PC");
    let etag = cat.header("etag").unwrap();
    let mut s = connect(addr, &pin).unwrap();
    let again = send(&mut s, "GET", "/v1/catalog.json", b, &format!("If-None-Match: {etag}\r\nConnection: close\r\n"), "").unwrap();
    assert_eq!((again.status, again.body.len()), (304, 0));

    let feed = get(addr, &pin, "/v1/apps/notes/stable.json", b);
    assert_eq!(feed.status, 200);
    assert_eq!(feed.json()["platforms"]["windows-x64"]["url"], "notes-1.0.0-windows-x64.bosapp");
    assert_eq!(feed.json()["platforms"]["windows-x64"]["signature"], h.sig.as_str());
    let pkg = get(addr, &pin, "/v1/apps/notes/notes-1.0.0-windows-x64.bosapp", b);
    assert_eq!((pkg.status, pkg.body.clone()), (200, h.package.clone()), "the package bytes are served unchanged");
    let sig = get(addr, &pin, "/v1/apps/notes/notes-1.0.0-windows-x64.bosapp.minisig", b);
    assert_eq!((sig.status, String::from_utf8(sig.body).unwrap()), (200, h.sig.clone()));

    for bad in [
        "/v1/apps/other/stable.json",
        "/v1/apps/notes/../../../secret.txt",
        "/v1/apps/../../secret.txt",
        "/v1/apps/notes/..%2F..%2F..%2Fsecret.txt",
        "/v1/apps/notes/..\\..\\..\\secret.txt",
        "/v1/apps/notes/C:secret.txt",
        "/v1/apps/notes/missing.bosapp",
        "/v1/apps/notes/repo.json",
        "/v1/apps/notes/notes.txt",
        "/v1/../secret.txt",
        "/secret.txt",
        "/v1/repo.json",
    ] {
        let r = get(addr, &pin, bad, b);
        assert_eq!(r.status, 404, "{bad}");
        assert!(!String::from_utf8_lossy(&r.body).contains("outside the repo"));
    }
    let mut s = connect(addr, &pin).unwrap();
    assert_eq!(send(&mut s, "PUT", "/v1/apps/notes/stable.json", b, "Connection: close\r\n", "{}").unwrap().status, 405, "read-only");
}

#[test]
fn a_revoked_device_is_refused_at_once_and_its_connection_closed() {
    let h = home();
    let (r, addr, pin, bearer) = paired(&h);
    let mut live = connect(addr, &pin).unwrap();
    assert_eq!(send(&mut live, "GET", "/v1/hello", Some(&bearer), "", "").unwrap().status, 200);
    let id = bearer.split_once('.').unwrap().0.to_string();
    assert_eq!(r.devices().iter().map(|d| d.id.clone()).collect::<Vec<_>>(), vec![id.clone()]);
    assert!(r.revoke(&id).unwrap());
    assert!(send(&mut live, "GET", "/v1/hello", Some(&bearer), "", "").is_err(), "the open connection is closed");
    assert_eq!(get(addr, &pin, "/v1/hello", Some(&bearer)).status, 401);
    assert!(r.devices().is_empty());
    assert!(!r.revoke(&id).unwrap());
}

#[test]
fn a_wrong_certificate_pin_is_refused_and_reset_re_keys() {
    let h = home();
    let (r, addr, pin, bearer) = paired(&h);
    let wrong = "0".repeat(64);
    assert!(connect(addr, &wrong).is_err(), "the handshake fails before anything is sent");
    let st = r.reset().unwrap();
    let new_pin = st.cert_pin.unwrap();
    assert_ne!(new_pin, pin);
    assert_eq!(st.devices, 0);
    let addr2 = r.listening().unwrap();
    assert!(connect(addr2, &pin).is_err(), "the old pin points at nothing");
    assert_eq!(get(addr2, &new_pin, "/v1/hello", Some(&bearer)).status, 401);
    let _ = addr;
}

#[test]
fn the_tls_config_is_tls13_only() {
    let h = home();
    let r = PcRepo::with_settings(h.paths.clone(), settings());
    r.set_sharing(true, false).unwrap();
    let pin = r.status().cert_pin.unwrap();
    let s = connect(r.listening().unwrap(), &pin).unwrap();
    assert_eq!(s.conn.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
    let _: Arc<rustls::ClientConfig> = tls::pinned_client_config(&pin).unwrap();
}
