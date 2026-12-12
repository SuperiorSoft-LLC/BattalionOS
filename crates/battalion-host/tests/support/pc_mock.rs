// SPDX-License-Identifier: MPL-2.0
//! PCREPO-4: a mock of the PC side of "Your PC" (PCREPO-0 DESIGN.md section 4, contract v1), for the phone source's tests and
//! the emulator proof (`examples/pc_repo_mock.rs`). TLS 1.3 with a fresh self-signed certificate, on the address given (a test
//! binds 127.0.0.1:0). Routes: `POST /v1/pair`, then with `Bearer <deviceId>.<secret>`: `/v1/hello`, `/v1/catalog.json`,
//! `/v1/apps/<id>/<file>`. It serves a "My apps" folder as it is on disk (relative urls). Read only, like the real one.
#![allow(dead_code)]

use blake2::{Blake2b512, Digest};
use ed25519_dalek::{Signer, SigningKey};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const KEY_ID: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

pub fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}
/// The minisign public key line of `sk`.
pub fn pub_b64(sk: &SigningKey) -> String {
    let mut b = b"Ed".to_vec();
    b.extend_from_slice(&KEY_ID);
    b.extend_from_slice(sk.verifying_key().as_bytes());
    b64(&b)
}
/// A prehashed minisign signature of `data`.
pub fn sign(sk: &SigningKey, data: &[u8]) -> String {
    let sig = sk.sign(&Blake2b512::digest(data)).to_bytes();
    let mut bin = b"ED".to_vec();
    bin.extend_from_slice(&KEY_ID);
    bin.extend_from_slice(&sig);
    let mut g = sig.to_vec();
    g.extend_from_slice(b"t");
    format!("untrusted comment: pc\n{}\ntrusted comment: t\n{}\n", b64(&bin), b64(&sk.sign(&g).to_bytes()))
}
fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Publish `zip` as `<id>` `<version>` into the "My apps" folder `repo`, the way the PC lays it out, with **relative** urls:
/// the catalog names `apps/<id>/stable.json`, the feed names the package by its file name. `signer` signs the package,
/// `catalog_key` is the key the catalog entry carries.
pub fn publish(repo: &Path, id: &str, name: &str, version: &str, platform: &str, zip: &[u8], signer: &SigningKey, catalog_key: &SigningKey) {
    let app = repo.join("apps").join(id);
    std::fs::create_dir_all(&app).unwrap();
    let file = format!("{id}-{version}-{platform}.bosapp");
    std::fs::write(app.join(&file), zip).unwrap();
    let feed = serde_json::json!({"version":version,"contract":1,"stateSchema":1,"platforms":{platform:{
        "url":file,"signature":sign(signer,zip),"sha256":sha256_hex(zip),"size":zip.len()}}});
    std::fs::write(app.join("stable.json"), feed.to_string()).unwrap();
    let cat_path = repo.join("catalog.json");
    let mut cat: serde_json::Value = std::fs::read_to_string(&cat_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(serde_json::json!({"schema":2,"apps":[]}));
    let apps = cat["apps"].as_array_mut().unwrap();
    apps.retain(|a| a["id"] != id);
    apps.push(serde_json::json!({"id":id,"name":name,"publisher":"builder-agent","publicKey":pub_b64(catalog_key),"contract":{"min":1,"max":1},
        "channels":{"stable":format!("apps/{id}/stable.json")},"platforms":[platform]}));
    std::fs::write(&cat_path, cat.to_string()).unwrap();
}

pub struct MockState {
    pub code: Option<String>,
    /// deviceId -> secret
    pub devices: HashMap<String, String>,
    pub repo: PathBuf,
    pub name: String,
    pub key_line: String,
}

pub struct MockPc {
    pub addr: SocketAddr,
    /// Lower-case hex SHA-256 of the certificate DER.
    pub cert_pin: String,
    pub state: Arc<Mutex<MockState>>,
    /// HTTP requests that got past TLS and were read.
    pub requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl MockPc {
    pub fn start(bind: &str, repo: PathBuf, name: &str, key_line: &str, code: &str) -> MockPc {
        Self::start_with(bind, repo, name, key_line, code, false)
    }

    /// `chacha_only`: the server offers only TLS13_CHACHA20_POLY1305 (a proof run on an emulator whose AES-GCM fails).
    pub fn start_with(bind: &str, repo: PathBuf, name: &str, key_line: &str, code: &str, chacha_only: bool) -> MockPc {
        let ck = rcgen::generate_simple_self_signed(vec!["battalion-pc".to_string()]).unwrap();
        let cert_der = ck.cert.der().clone();
        let cert_pin = sha256_hex(cert_der.as_ref());
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(ck.key_pair.serialize_der().into());
        // PQ-TLS-1: the host's own provider (aws-lc-rs with the hybrid group under `pq-tls`, ring without).
        let mut provider = (*battalion_host::tls::provider()).clone();
        if chacha_only {
            provider.cipher_suites.retain(|s| s.suite() == rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256);
        }
        let provider = Arc::new(provider);
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key)
            .unwrap();
        let cfg = Arc::new(cfg);
        let listener = TcpListener::bind(bind).unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(MockState { code: Some(code.to_string()), devices: HashMap::new(), repo, name: name.to_string(), key_line: key_line.to_string() }));
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, rq, sp) = (state.clone(), requests.clone(), stop.clone());
        std::thread::spawn(move || {
            while !sp.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((tcp, _)) => {
                        let (cfg, st, rq) = (cfg.clone(), st.clone(), rq.clone());
                        std::thread::spawn(move || serve(tcp, cfg, st, rq));
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            }
        });
        MockPc { addr, cert_pin, state, requests, stop }
    }

    pub fn endpoint(&self) -> String {
        format!("https://{}", self.addr)
    }

    /// The QR text, with `ep` as given (an emulator reaches the host loopback through its host alias, or adb reverse).
    pub fn payload(&self, eps: &[String]) -> String {
        let s = self.state.lock().unwrap();
        let enc = |t: &str| t.replace('%', "%25").replace(' ', "%20").replace('&', "%26").replace('+', "%2B").replace('/', "%2F").replace('=', "%3D");
        let mut q = format!("battalion://pair?v=1&name={}", enc(&s.name));
        for e in eps {
            q.push_str(&format!("&ep={}", enc(e)));
        }
        q.push_str(&format!("&cert={}&pub={}&code={}", self.cert_pin, enc(&s.key_line), s.code.clone().unwrap_or_default()));
        q
    }

    /// PCREPO-8: the short QR text the PC makes now (`v=2`, no name, no key: the phone reads both from /v1/hello). `eps` are
    /// `host:port` (or `https://host:port`).
    #[allow(dead_code)]
    pub fn short_payload(&self, eps: &[String]) -> String {
        use base64::Engine;
        let s = self.state.lock().unwrap();
        let pin: Vec<u8> = (0..32).map(|i| u8::from_str_radix(&self.cert_pin[2 * i..2 * i + 2], 16).unwrap()).collect();
        let eps: Vec<&str> = eps.iter().map(|e| e.trim_start_matches("https://")).collect();
        let code: String = s.code.clone().unwrap_or_default().chars().filter(|c| *c != '-').collect();
        format!("battalion://pair?v=2&e={}&c={}&k={code}", eps.join(","), base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(pin))
    }

    /// Revoke every paired device (their next request gets 401).
    pub fn revoke_all(&self) {
        self.state.lock().unwrap().devices.clear();
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for MockPc {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve(tcp: TcpStream, cfg: Arc<rustls::ServerConfig>, st: Arc<Mutex<MockState>>, rq: Arc<AtomicUsize>) {
    let _ = tcp.set_nonblocking(false);
    let _ = tcp.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let Ok(conn) = rustls::ServerConnection::new(cfg) else { return };
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    let mut rd = BufReader::new(&mut tls);
    let mut line = String::new();
    if rd.read_line(&mut line).unwrap_or(0) == 0 {
        return; // the client refused the handshake (a wrong pin), or went away
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
    let (mut auth, mut len) = (String::new(), 0usize);
    loop {
        let mut h = String::new();
        if rd.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "authorization" => auth = v.trim().to_string(),
                "content-length" => len = v.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    let mut body = vec![0u8; len.min(64 << 10)];
    let _ = rd.read_exact(&mut body);
    drop(rd);
    rq.fetch_add(1, Ordering::SeqCst);
    let (status, ctype, out) = route(&method, &path, &auth, &body, &st);
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", out.len());
    let _ = tls.write_all(head.as_bytes());
    let _ = tls.write_all(&out);
    let _ = tls.flush();
    tls.conn.send_close_notify();
    let _ = tls.flush();
}

fn json(status: &'static str, v: serde_json::Value) -> (&'static str, &'static str, Vec<u8>) {
    (status, "application/json", v.to_string().into_bytes())
}

fn route(method: &str, path: &str, auth: &str, body: &[u8], st: &Mutex<MockState>) -> (&'static str, &'static str, Vec<u8>) {
    let mut s = st.lock().unwrap();
    if method == "POST" && path == "/v1/pair" {
        let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
        let given = v["code"].as_str().unwrap_or("").to_string();
        // spent on first use, right or wrong
        let live = s.code.take();
        if live.as_deref() != Some(given.as_str()) {
            return json("401 Unauthorized", serde_json::json!({"error":"pair code is wrong, used or expired"}));
        }
        let id = format!("dev{}", s.devices.len() + 1);
        let secret: String = (0..32).map(|i| char::from(b'A' + ((i * 7 + s.devices.len() * 3 + 11) % 26) as u8)).collect();
        s.devices.insert(id.clone(), secret.clone());
        return json("200 OK", serde_json::json!({"deviceId": id, "secret": secret}));
    }
    let ok = auth.strip_prefix("Bearer ").and_then(|b| b.split_once('.')).is_some_and(|(id, sec)| s.devices.get(id).is_some_and(|x| x == sec));
    if !ok {
        return json("401 Unauthorized", serde_json::json!({"error":"this phone is no longer paired"}));
    }
    if method != "GET" {
        return json("405 Method Not Allowed", serde_json::json!({"error":"read only"}));
    }
    match path {
        "/v1/hello" => json("200 OK", serde_json::json!({"name": s.name, "pub": s.key_line, "repo": "My apps", "serverTime": 0})),
        "/v1/catalog.json" => match std::fs::read(s.repo.join("catalog.json")) {
            Ok(b) => ("200 OK", "application/json", b),
            Err(_) => json("404 Not Found", serde_json::json!({"error":"no catalog"})),
        },
        p => {
            let segs: Vec<&str> = p.trim_start_matches('/').split('/').collect();
            let safe = |x: &str| !x.is_empty() && x != "." && x != ".." && x.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c));
            if segs.len() == 4 && segs[0] == "v1" && segs[1] == "apps" && safe(segs[2]) && safe(segs[3]) {
                if let Ok(b) = std::fs::read(s.repo.join("apps").join(segs[2]).join(segs[3])) {
                    return ("200 OK", "application/octet-stream", b);
                }
            }
            json("404 Not Found", serde_json::json!({"error":"not found"}))
        }
    }
}
