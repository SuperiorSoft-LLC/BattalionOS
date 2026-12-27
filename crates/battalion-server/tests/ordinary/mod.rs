// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPS-1: what the page of the ordinary app (fixtures/ordinary-app) asks of its address, and what it must get, the same in every
//! place an app is opened: here at a server and through a paired computer's link (tests/remote_apps.rs), and on its own computer
//! (battalion-desktop tests/remote_apps.rs). A real browser does the same with scripts/remote-apps/run.mjs.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// One browser at one address: it sends that address's cookies, and names its page in what it asks.
pub struct Page {
    pub addr: SocketAddr,
    pub host: String,
    pub jar: Vec<(String, String)>,
}

pub struct Answer {
    pub status: u16,
    pub head: String,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn headers(&self, name: &str) -> Vec<String> {
        self.head.lines().filter_map(|l| l.split_once(':')).filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()).collect()
    }
}

impl Page {
    pub fn new(addr: SocketAddr, host: &str) -> Page {
        Page { addr, host: host.into(), jar: Vec::new() }
    }
    pub fn origin(&self) -> String {
        format!("http://{}", self.host)
    }
    fn cookies(&self) -> String {
        // Both kinds of each cookie are sent, as Chromium does.
        let all: Vec<String> = self.jar.iter().chain(&self.jar).map(|(n, v)| format!("{n}={v}")).collect();
        if all.is_empty() { String::new() } else { format!("Cookie: {}\r\n", all.join("; ")) }
    }
    pub fn open(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> TcpStream {
        let mut s = TcpStream::connect(self.addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let extra: String = headers.iter().map(|(n, v)| format!("{n}: {v}\r\n")).collect();
        let len = if body.is_empty() && method != "POST" { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
        s.write_all(format!("{method} {path} HTTP/1.1\r\nHost: {}\r\n{}{extra}{len}\r\n", self.host, self.cookies()).as_bytes()).unwrap();
        s.write_all(body).unwrap();
        s
    }
    pub fn raw(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Answer {
        let mut out = Vec::new();
        let _ = self.open(method, path, headers, body).read_to_end(&mut out);
        let i = out.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(out.len());
        let head = String::from_utf8_lossy(&out[..i]).to_string();
        Answer { status: head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0), head, body: out[i..].to_vec() }
    }
    pub fn get(&self, path: &str) -> Answer {
        self.raw("GET", path, &[("Sec-Fetch-Site", "same-origin")], b"")
    }
    pub fn post(&self, path: &str, body: &[u8]) -> Answer {
        self.raw("POST", path, &[("Origin", &self.origin()), ("Sec-Fetch-Site", "same-origin")], body)
    }
    /// Keep the cookies an answer sets.
    pub fn keep(&mut self, a: &Answer) {
        for c in a.headers("set-cookie") {
            let (n, v) = c.split(';').next().unwrap().split_once('=').unwrap();
            self.jar.retain(|(k, _)| k != n);
            self.jar.push((n.into(), v.into()));
        }
    }
}

/// Everything the page does works.
pub fn works(page: &mut Page) {
    // Its files, by addresses that start with `/`; `/` is its page.
    let index = page.get("/ui/index.html");
    assert!(index.status == 200 && index.text().contains("<h1>Ordinary App</h1>"), "{}", index.head);
    assert!(index.text().find("data-bos=\"own-cookies\"").unwrap() < index.text().find("/assets/app.js").unwrap());
    assert!(page.get("/").text().contains("<h1>Ordinary App</h1>"));
    for (file, kind) in [("/assets/app.js", "text/javascript"), ("/assets/style.css", "text/css"), ("/sw.js", "text/javascript")] {
        let a = page.get(file);
        assert!(a.status == 200 && a.headers("content-type")[0].starts_with(kind), "{file}: {}", a.head);
    }
    // Its program: the same address, what it says and what it refuses.
    assert_eq!(page.get("/api/hello?who=you").text(), r#"{"hello":"you"}"#);
    for path in ["/api/nothing", "/v1/session", "/v1/call"] {
        let a = page.get(path);
        assert_eq!((a.status, a.text().as_str()), (404, r#"{"error":"not found"}"#), "{path} is the app's, whatever the OS has there");
    }
    let about = page.get("/about");
    assert!(about.status == 200 && about.text().contains("a page the program makes"));
    assert!(about.headers("content-security-policy").iter().any(|c| c.contains("default-src 'self'")), "its pages have the app's policy: {}", about.head);
    // A sign-in of its own. It hears its own cookies, each once, and none of the OS's.
    assert_eq!(page.get("/api/me").status, 401);
    let login = page.post("/api/login", b"");
    assert_eq!(login.status, 200, "{}{}", login.head, login.text());
    let set = login.headers("set-cookie");
    assert_eq!(set.len(), 4, "{set:?}");
    assert!(set.iter().all(|c| c.contains("Secure; SameSite=None") && !c.contains("Lax")) && set.iter().filter(|c| c.ends_with("; Partitioned")).count() == 2, "{set:?}");
    page.keep(&login);
    let me: serde_json::Value = serde_json::from_slice(&page.get("/api/me").body).unwrap();
    assert_eq!(me, serde_json::json!({"signedIn": true, "cookie": "session=abc123; theme=dark"}));
    // A redirect, written either way, stays at this address.
    for old in ["/api/old", "/api/old-full"] {
        let a = page.get(old);
        assert_eq!((a.status, a.headers("location")), (302, vec!["/api/hello?who=you".to_string()]), "{old}");
    }
    // Up and down.
    let big = vec![1u8; 3_000_000];
    assert_eq!(page.post("/api/upload", &big).text(), r#"{"bytes":3000000,"sum":3000000}"#);
    let file = page.get("/api/report.csv");
    assert_eq!((file.headers("content-disposition"), file.text().as_str()), (vec!["attachment; filename=\"report.csv\"".to_string()], "a,b\r\n1,2\r\n"));
    // Events as they happen: the program never ends this answer.
    let mut s = page.open("GET", "/api/events", &[("Accept", "text/event-stream")], b"");
    let (mut seen, mut b) = (String::new(), [0u8; 512]);
    while !seen.contains("data: 2\n") {
        let n = s.read(&mut b).unwrap();
        assert!(n > 0, "the stream ended: {seen}");
        seen.push_str(&String::from_utf8_lossy(&b[..n]));
    }
    drop(s);
    // A socket on its own address.
    let mut w = socket(page, &page.origin()).expect("the socket opens");
    w.send(tungstenite::Message::text("hi")).unwrap();
    assert_eq!(w.read().unwrap().to_text().unwrap(), "echo hi");
    // Pages of other addresses reach none of it.
    for other in ["https://evil.example", "http://localhost:1", "null"] {
        assert_eq!(page.raw("POST", "/api/login", &[("Origin", other)], b"").status, 403, "{other}");
        assert!(socket(page, other).is_none(), "{other}");
    }
    assert_eq!(page.raw("GET", "/api/me", &[("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Mode", "no-cors")], b"").status, 403);
}

pub fn socket(page: &Page, origin: &str) -> Option<tungstenite::WebSocket<TcpStream>> {
    let s = TcpStream::connect(page.addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut req = tungstenite::client::IntoClientRequest::into_client_request(format!("ws://{}/ws", page.host)).unwrap();
    req.headers_mut().insert("Origin", origin.parse().unwrap());
    if !page.jar.is_empty() {
        req.headers_mut().insert("Cookie", page.cookies()["Cookie: ".len()..].trim().parse().unwrap());
    }
    tungstenite::client::client(req, s).ok().map(|(w, _)| w)
}
