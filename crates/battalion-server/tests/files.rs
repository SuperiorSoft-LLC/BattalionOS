// SPDX-License-Identifier: MPL-2.0
//! WEB-6: `POST /v1/upload` and `GET /v1/files/<path>` on a real (temporary) home, port 0, login on with the owner and `sam`.
//! An upload then a download is byte-equal; the path refusals are the `os_fs_*` ones (a path that leaves the person's Files);
//! the size limit (`fs.maxUploadMb`) is refused before the body is read and leaves nothing; a person sees only their own Files.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::shell::{CoreParts, NoHooks, ShellApi, ShellCore};
use battalion_host::{Paths, UserId};
use battalion_server::{Gateway, WebSettings};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

const OWNER_PW: &str = "owner-secret-1";
const SAM_PW: &str = "sam-secret-1";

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

/// A home with login on (the owner and `sam`), the owner's Files root in the temp dir (never the real home), and
/// `fs.maxUploadMb` = `max_mb`.
fn home(d: &std::path::Path, max_mb: u64) -> Paths {
    let paths = Paths::new(d.join("os"));
    paths.ensure().unwrap();
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    battalion_host::usermgmt::add(&paths, "sam", "Sam", "user", 7).unwrap();
    let ps = Providers::shipped();
    auth::enroll(&paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret(OWNER_PW)).unwrap();
    auth::enroll(&paths, &ps, &UserId::new("sam").unwrap(), PASSWORD, &Credential::secret(SAM_PW)).unwrap();
    auth::set_login(&paths, &ps, true).unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.join("owner-files"));
    let mut doc: Value = battalion_host::store::read_json(&paths.os_json()).unwrap().unwrap_or_else(|| json!({}));
    doc["fs"]["maxUploadMb"] = json!(max_mb);
    battalion_host::store::write_json(&paths.os_json(), &doc).unwrap();
    paths
}

fn start(d: &std::path::Path, max_mb: u64) -> (Gateway, SocketAddr) {
    let paths = home(d, max_mb);
    let gw = Gateway::start(shell_on(&paths), WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }, true).unwrap();
    let addr = gw.addr();
    (gw, addr)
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
    fn code(&self) -> Option<String> {
        self.json()["code"].as_str().map(str::to_string)
    }
    fn header(&self, name: &str) -> Option<String> {
        let want = format!("{}: ", name.to_ascii_lowercase());
        self.head.lines().find(|l| l.to_ascii_lowercase().starts_with(&want)).map(|l| l[want.len()..].to_string())
    }
}

fn read_answer(s: &mut TcpStream) -> Answer {
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(out.len());
    let head = String::from_utf8_lossy(&out[..at]).to_string();
    let status = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    Answer { status, head, body: out[at..].to_vec() }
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
    read_answer(&mut s)
}

struct Browser {
    addr: SocketAddr,
    sid: String,
    csrf: String,
}

impl Browser {
    fn sign_in(addr: SocketAddr, user: &str, pw: &str) -> Browser {
        let b = json!({"user": user, "password": pw}).to_string();
        let a = raw(addr, "POST", "/v1/login", &[("Origin", format!("http://{addr}")), ("Content-Type", "application/json".into()), ("Content-Length", b.len().to_string())], b.as_bytes());
        assert_eq!(a.status, 200, "{}", a.head);
        let sid = a.head.lines().find_map(|l| l.strip_prefix("Set-Cookie: bos_sid=")).unwrap().split(';').next().unwrap().to_string();
        Browser { addr, sid, csrf: a.json()["value"]["csrf"].as_str().unwrap().to_string() }
    }

    fn upload(&self, path: &str, overwrite: bool, bytes: &[u8]) -> Answer {
        let q = format!("/v1/upload?path={path}{}", if overwrite { "&overwrite=1" } else { "" });
        let h = [("Origin", format!("http://{}", self.addr)), ("Cookie", format!("bos_sid={}", self.sid)), ("X-BOS-CSRF", self.csrf.clone()), ("Content-Type", "application/octet-stream".into()), ("Content-Length", bytes.len().to_string())];
        raw(self.addr, "POST", &q, &h, bytes)
    }

    fn get(&self, path: &str) -> Answer {
        raw(self.addr, "GET", path, &[("Cookie", format!("bos_sid={}", self.sid))], b"")
    }
}

/// Every byte value, repeated: a binary file no text path could carry.
fn blob(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8 ^ (i / 251) as u8).collect()
}

#[test]
fn an_upload_downloads_byte_equal_and_shows_in_the_folder_listing() {
    let d = tempfile::tempdir().unwrap();
    let (_gw, addr) = start(d.path(), 8);
    let owner = Browser::sign_in(addr, "owner", OWNER_PW);
    let data = blob(300_000);
    let up = owner.upload("pics%2Fcat%20%C3%A9.bin", false, &data);
    // a folder that does not exist is not made for the person: make it first
    assert_eq!(up.status, 404, "{}", up.head);
    let first = owner.upload("cat%20%C3%A9.bin", false, &data);
    assert_eq!(first.status, 200, "{}", first.head);
    assert_eq!(first.json()["value"]["size"], json!(data.len()));
    let down = owner.get("/v1/files/cat%20%C3%A9.bin");
    assert_eq!(down.status, 200);
    assert_eq!(down.body, data, "the download is byte-equal");
    let cd = down.header("Content-Disposition").unwrap();
    assert!(cd.starts_with("attachment; filename=\"cat _.bin\"") && cd.ends_with("filename*=UTF-8''cat%20%C3%A9.bin"), "{cd}");
    assert_eq!(down.header("Content-Type").as_deref(), Some("application/octet-stream"));
    let list = owner.get("/v1/files/");
    assert_eq!(list.status, 200);
    let names: Vec<String> = list.json()["value"]["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
    assert!(names.contains(&"cat é.bin".to_string()), "{names:?}");
    // a second upload to the same name needs overwrite
    assert_eq!(owner.upload("cat%20%C3%A9.bin", false, b"x").code().as_deref(), Some("exists"));
    assert_eq!(owner.upload("cat%20%C3%A9.bin", true, b"x").status, 200);
    assert_eq!(owner.get("/v1/files/cat%20%C3%A9.bin").body, b"x");
}

#[test]
fn a_path_that_leaves_the_persons_files_is_refused_both_ways() {
    let d = tempfile::tempdir().unwrap();
    let (_gw, addr) = start(d.path(), 8);
    let owner = Browser::sign_in(addr, "owner", OWNER_PW);
    std::fs::write(d.path().join("outside.txt"), "secret").unwrap();
    for bad in ["..%2Foutside.txt", "a%2F..%2F..%2Foutside.txt", "%2e%2e%2foutside.txt", "..%5Coutside.txt", "C%3A%5Cx.txt", "%2Fetc%2Fx", "x%00y", "con.txt", "a%2F%2Fb"] {
        let up = owner.upload(bad, true, b"pwned");
        assert!(matches!(up.status, 400 | 403 | 404), "{bad}: {} {}", up.status, up.head);
        assert!(!up.json()["ok"].as_bool().unwrap_or(false), "{bad}");
        let down = owner.get(&format!("/v1/files/{bad}"));
        assert!(matches!(down.status, 400 | 403 | 404), "{bad}: {}", down.status);
        assert!(!String::from_utf8_lossy(&down.body).contains("secret"), "{bad}");
    }
    assert_eq!(std::fs::read_to_string(d.path().join("outside.txt")).unwrap(), "secret");
    assert!(!d.path().join("owner-files").join("x").exists());
    // the OS's own home is out of reach too
    assert!(matches!(owner.get("/v1/files/os.json").status, 404 | 403));
    // no path at all
    assert_eq!(owner.upload("", false, b"x").code().as_deref(), Some("bad_args"));
}

#[test]
fn the_size_limit_is_refused_before_the_body_and_leaves_nothing() {
    let d = tempfile::tempdir().unwrap();
    let (_gw, addr) = start(d.path(), 1);
    let owner = Browser::sign_in(addr, "owner", OWNER_PW);
    let mb = 1024 * 1024;
    let big = owner.upload("big.bin", false, &blob(mb + 1));
    assert_eq!(big.status, 413, "{}", big.head);
    assert_eq!(big.code().as_deref(), Some("too_large"));
    assert_eq!(owner.get("/v1/files/big.bin").status, 404);
    // exactly at the limit is taken
    assert_eq!(owner.upload("edge.bin", false, &blob(mb)).status, 200);
    // nothing but the one file (no temp left beside a refused upload)
    let list = owner.get("/v1/files/");
    let names: Vec<String> = list.json()["value"]["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).filter(|n| !n.starts_with(".bos")).collect();
    assert_eq!(names, vec!["edge.bin".to_string()]);
}

#[test]
fn a_body_that_ends_early_leaves_no_file() {
    let d = tempfile::tempdir().unwrap();
    let (_gw, addr) = start(d.path(), 8);
    let owner = Browser::sign_in(addr, "owner", OWNER_PW);
    let h = [("Origin", format!("http://{addr}")), ("Cookie", format!("bos_sid={}", owner.sid)), ("X-BOS-CSRF", owner.csrf.clone()), ("Content-Type", "application/octet-stream".into()), ("Content-Length", "1000".into())];
    let a = raw(addr, "POST", "/v1/upload?path=short.bin", &h, &[1u8; 10]);
    // the socket ends after 10 of 1000 bytes: the server refuses (or just closes) and keeps nothing
    assert_ne!(a.status, 200);
    assert_eq!(owner.get("/v1/files/short.bin").status, 404);
    let list = owner.get("/v1/files/");
    assert_eq!(list.json()["value"]["entries"].as_array().unwrap().len(), 0, "{}", String::from_utf8_lossy(&list.body));
}

#[test]
fn a_person_sees_only_their_own_files_and_a_stranger_nothing() {
    let d = tempfile::tempdir().unwrap();
    let (_gw, addr) = start(d.path(), 8);
    let owner = Browser::sign_in(addr, "owner", OWNER_PW);
    let sam = Browser::sign_in(addr, "sam", SAM_PW);
    assert_eq!(owner.upload("mine.txt", false, b"owner's").status, 200);
    assert_eq!(sam.upload("sams.txt", false, b"sam's").status, 200);
    assert_eq!(sam.get("/v1/files/mine.txt").status, 404, "the owner's file is not in Sam's Files");
    assert_eq!(owner.get("/v1/files/sams.txt").status, 404);
    assert_eq!(sam.get("/v1/files/sams.txt").body, b"sam's");
    // Sam cannot reach the owner's root through the home either
    for p in ["/v1/files/..%2F..%2Fowner-files%2Fmine.txt", "/v1/files/users%2Fsam%2FFiles%2Fsams.txt"] {
        assert!(!String::from_utf8_lossy(&sam.get(p).body).contains("owner's"), "{p}");
    }
    let sam_files = d.path().join("os").join("users").join("sam").join("Files").join("sams.txt");
    assert!(sam_files.exists(), "Sam's upload is under Sam's own Files");
    // not signed in: nothing, either way
    let h = [("Content-Type", "application/octet-stream".into()), ("Content-Length", "1".into())];
    assert_eq!(raw(addr, "POST", "/v1/upload?path=a", &h, b"x").status, 401);
    assert_eq!(raw(addr, "GET", "/v1/files/mine.txt", &[], b"").status, 401);
    // signed in, but a POST without the CSRF header or from another origin is refused
    let mut no_csrf = vec![("Origin", format!("http://{addr}")), ("Cookie", format!("bos_sid={}", sam.sid))];
    no_csrf.extend(h.clone());
    assert_eq!(raw(addr, "POST", "/v1/upload?path=a", &no_csrf, b"x").code().as_deref(), Some("csrf"));
    let mut other = vec![("Origin", "http://evil.example".to_string()), ("Cookie", format!("bos_sid={}", sam.sid)), ("X-BOS-CSRF", sam.csrf.clone())];
    other.extend(h);
    assert_eq!(raw(addr, "POST", "/v1/upload?path=a", &other, b"x").status, 403);
    // a form post cannot upload: the type must be application/octet-stream
    let form = [("Origin", format!("http://{addr}")), ("Cookie", format!("bos_sid={}", sam.sid)), ("X-BOS-CSRF", sam.csrf.clone()), ("Content-Type", "text/plain".into()), ("Content-Length", "1".into())];
    assert_eq!(raw(addr, "POST", "/v1/upload?path=a", &form, b"x").code().as_deref(), Some("unsupported_media_type"));
    let cur = &sam; // sam still signed in after the refusals
    assert_eq!(cur.get("/v1/files/sams.txt").status, 200);
}

/// UNIFY-5: a remote root (`fs.roots`, a real bos-fs-service in this process) is reached with `root=<id>` on both routes.
#[test]
fn a_remote_root_uploads_and_downloads_byte_equal_through_the_same_routes() {
    const TOKEN: &str = "unify5-remote-token-0123456789abcdef0123";
    let d = tempfile::tempdir().unwrap();
    let cfg = bos_fs_service::Config {
        root: d.path().join("nas-data"),
        label: "nas".into(),
        token: TOKEN.into(),
        origins: vec![],
        settings: serde_json::from_value(json!({})).unwrap(),
        bind: "127.0.0.1:0".into(),
        max_conns: 8,
    };
    let (svc, _server) = bos_fs_service::start(&cfg).unwrap();
    let paths = home(d.path(), 8);
    std::fs::write(paths.root().join("nas.token"), TOKEN).unwrap();
    let mut doc: Value = battalion_host::store::read_json(&paths.os_json()).unwrap().unwrap();
    doc["fs"]["roots"] = json!([{"id": "nas", "label": "Home NAS", "url": format!("http://{svc}"), "tokenFile": "nas.token"}]);
    battalion_host::store::write_json(&paths.os_json(), &doc).unwrap();
    let gw = Gateway::start(shell_on(&paths), WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }, true).unwrap();
    let owner = Browser::sign_in(gw.addr(), "owner", OWNER_PW);
    // Bigger than one chunk (the local read limit is 4 MB), so the chunk loops run more than once.
    let data = blob(5 * 1024 * 1024 + 123);
    let up = |path: &str, overwrite: bool, bytes: &[u8]| {
        let q = format!("/v1/upload?root=nas&path={path}{}", if overwrite { "&overwrite=1" } else { "" });
        let h = [("Origin", format!("http://{}", gw.addr())), ("Cookie", format!("bos_sid={}", owner.sid)), ("X-BOS-CSRF", owner.csrf.clone()), ("Content-Type", "application/octet-stream".into()), ("Content-Length", bytes.len().to_string())];
        raw(gw.addr(), "POST", &q, &h, bytes)
    };
    let first = up("big.bin", false, &data);
    assert_eq!(first.status, 200, "{}", first.head);
    // It is on the remote root, not in the person's own Files.
    assert!(d.path().join("nas-data").join("big.bin").is_file());
    assert_eq!(owner.get("/v1/files/big.bin").status, 404);
    let down = owner.get("/v1/files/big.bin?root=nas");
    assert_eq!(down.status, 200, "{}", down.head);
    assert_eq!(down.body, data, "the remote download is byte-equal");
    assert!(down.header("Content-Disposition").unwrap().starts_with("attachment; filename=\"big.bin\""));
    // The folder listing of the remote root, no temp file left behind.
    let list = owner.get("/v1/files/?root=nas");
    let names: Vec<String> = list.json()["value"]["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, vec!["big.bin".to_string()]);
    // overwrite rules and an unknown root
    assert_eq!(up("big.bin", false, b"x").code().as_deref(), Some("exists"));
    assert_eq!(up("big.bin", true, b"x").status, 200);
    assert_eq!(owner.get("/v1/files/big.bin?root=nas").body, b"x");
    assert_eq!(owner.get("/v1/files/big.bin?root=ghost").code().as_deref(), Some("no_root"));
    // the token is never in an answer
    assert!(!String::from_utf8_lossy(&down.body[..64]).contains(TOKEN));
}

/// WEB-FIX-10: the image's layout. `HOME` and `BATTALION_HOME` are both `/data`, so the owner's Files root (`/data/BattalionOS
/// Files`) lies INSIDE the OS home. The OS home is kept out of reach only when it lies under the root; a root inside it is the
/// person's own folder (as every other person's `users/<uid>/Files` is), so the owner uploads, lists and downloads there.
#[test]
fn the_owners_root_inside_the_os_home_uploads_and_downloads_byte_equal() {
    let d = tempfile::tempdir().unwrap();
    let paths = home(d.path(), 8);
    let inside = paths.root().join("BattalionOS Files");
    let mut doc: Value = battalion_host::store::read_json(&paths.os_json()).unwrap().unwrap();
    doc["fs"]["root"] = json!(inside.to_string_lossy());
    battalion_host::store::write_json(&paths.os_json(), &doc).unwrap();
    let gw = Gateway::start(shell_on(&paths), WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }, true).unwrap();
    let owner = Browser::sign_in(gw.addr(), "owner", OWNER_PW);
    let data = blob(70_000);
    let up = owner.upload("owner.bin", false, &data);
    assert_eq!(up.status, 200, "{} {}", up.head, String::from_utf8_lossy(&up.body));
    assert_eq!(owner.get("/v1/files/owner.bin").body, data, "the owner's download is byte-equal");
    let list = owner.get("/v1/files/");
    assert_eq!(list.status, 200, "{}", String::from_utf8_lossy(&list.body));
    assert!(list.json()["value"]["entries"].as_array().unwrap().iter().any(|e| e["name"] == "owner.bin"));
    // the OS home itself (above the root) stays out of reach
    assert_ne!(owner.get("/v1/files/..%2Fos.json").status, 200);
    assert_eq!(std::fs::read(inside.join("owner.bin")).unwrap(), data);
}

/// FS-PRIVATE-1: a signed-in browser, the owner's too, gets nothing from a folder apps can't see: not the file, not the list, no upload
/// into it; and the folder's name is left out of the list above it.
#[test]
fn a_browser_does_not_reach_a_private_folder() {
    let d = tempfile::tempdir().unwrap();
    let (gw, addr) = start(d.path(), 8);
    let work = d.path().join("owner-files/Dev/work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("code.rs"), "secret text").unwrap();
    let owner = Browser::sign_in(addr, "owner", OWNER_PW);
    for p in ["/v1/files/Dev/work", "/v1/files/Dev/work/code.rs", "/v1/files/Dev/work/nope.rs", "/v1/files/Dev%2Fwork%2Fcode.rs"] {
        let r = owner.get(p);
        assert_eq!((r.status, r.code().as_deref()), (403, Some("private")), "{p}");
        assert!(!String::from_utf8_lossy(&r.body).contains("secret text"));
    }
    let up = owner.upload("Dev/work/code.rs", true, b"evil");
    assert_eq!((up.status, up.code().as_deref()), (403, Some("private")));
    assert_eq!(std::fs::read_to_string(work.join("code.rs")).unwrap(), "secret text");
    let list = owner.get("/v1/files/Dev").json();
    assert_eq!((list["value"]["entries"].as_array().unwrap().len(), &list["value"]["hidden"]), (0, &json!(1)));
    drop(gw);
}
