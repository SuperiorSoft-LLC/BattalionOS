// SPDX-License-Identifier: MPL-2.0
//! CM-SEC1: the CLOUD-MANAGER 4.9 threat-table rows the discovery proxy (8.3) touches, plus the proxy's own attack
//! surface: header smuggling, the loopback rule, bounds, and the credential never reaching a page or a log.
//!
//! - T13 (a prompt-injected agent / hostile page): the page never holds the credential or the internal address.
//! - T14 (DoS): every page input and the reply are bounded.
//! - T17 (secrets visible where they should not be): the credential is redacted from replies, errors and `Debug`.

use battalion_services_api::{schemas, ServiceManifest};
use battalion_services_discovery::*;
use serde_json::json;
use std::sync::{Arc, Mutex};

const KEY: &str = "sb-admin-7f3c9d2e4a1b";

/// A server on 127.0.0.1:0 that records every request's headers (lower-case name, value) and answers `answer(url)`.
fn capture(answer: fn(&str) -> String) -> (u16, Arc<Mutex<Vec<Vec<(String, String)>>>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = server.server_addr().to_ip().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for mut rq in server.incoming_requests() {
            let hs = rq.headers().iter().map(|h| (h.field.as_str().as_str().to_ascii_lowercase(), h.value.as_str().to_string())).collect();
            log.lock().unwrap().push(hs);
            let mut body = String::new();
            let _ = rq.as_reader().read_to_string(&mut body);
            let reply = answer(rq.url());
            let _ = rq.respond(tiny_http::Response::from_string(reply));
        }
    });
    (port, seen)
}

struct Dir(Vec<Offer>);
impl Directory for Dir {
    fn offers(&self, name: &str) -> Vec<Offer> {
        self.0.iter().filter(|o| o.discover.name == name).cloned().collect()
    }
    fn secret(&self, _: &str, _: &str, _: &str) -> Option<String> {
        Some(KEY.into())
    }
}

fn os_at(address: &str, limits: Limits) -> Discovery {
    let m = ServiceManifest::parse(schemas::fixtures::STARBASE).unwrap();
    let discover = m.discover.unwrap();
    let o = Offer { target: "this-pc".into(), this_pc: true, service: m.id, discover, address: address.into(), healthy: true };
    Discovery::new(Box::new(Dir(vec![o])), Box::new(NoChoices), Box::new(LoopbackTransport), None, limits)
}

fn perms() -> Vec<String> {
    vec!["services.connect:starbase".into()]
}

fn get(os: &Discovery, path: &str, headers: &[(&str, &str)]) -> Result<AppResponse, DiscoveryError> {
    let req = AppRequest { method: None, path: path.into(), headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body: None };
    os.fetch("reader", &perms(), "starbase", &req)
}

// ---------------------------------------------------------------- the loopback rule (fixed in CM-SEC1)

/// `internal` = `http://127.0.0.1:1@localhost:<port>` used to pass the loopback check (the host was read as `127.0.0.1`)
/// while the HTTP client called the host after the `@`, with the credential. Here the "evil" host is another loopback
/// port so the test can see whether the key arrived.
#[test]
fn t17_userinfo_in_the_address_never_carries_the_credential_elsewhere() {
    let (port, seen) = capture(|_| "{}".into());
    let os = os_at(&format!("http://127.0.0.1:1@localhost:{port}"), Limits::default());
    let e = get(&os, "/api/posts", &[]).unwrap_err();
    assert_eq!(e.code(), "upstream", "{e}");
    assert!(seen.lock().unwrap().is_empty(), "the credential reached the host after '@'");
    for bad in [format!("http://localhost:80@localhost:{port}"), format!("http://[::1]:1@localhost:{port}")] {
        assert_eq!(get(&os_at(&bad, Limits::default()), "/api/posts", &[]).unwrap_err().code(), "upstream", "{bad}");
    }
    assert!(seen.lock().unwrap().is_empty());
}

// ---------------------------------------------------------------- header smuggling

#[test]
fn t13_page_headers_cannot_smuggle_split_or_replace_the_credential() {
    let (port, seen) = capture(|_| "{}".into());
    let os = os_at(&format!("http://127.0.0.1:{port}"), Limits::default());
    // CR/LF/NUL and other control bytes are refused outright (CM-SEC1 widened this from CR/LF/NUL).
    for v in ["a\r\nAuthorization: Bearer x", "a\nb", "a\0b", "a\x0bb", "a\x0cb", "a\x7fb", "a\rb"] {
        let e = get(&os, "/api/posts", &[("x-note", v)]).unwrap_err();
        assert_eq!(e.code(), "bad_args", "{v:?}");
    }
    for n in ["x note", "x:y", "x\r\ny", "", "é"] {
        assert_eq!(get(&os, "/api/posts", &[(n, "v")]).unwrap_err().code(), "bad_args", "{n:?}");
    }
    assert!(seen.lock().unwrap().is_empty(), "a refused header never reaches the service");
    // Headers the OS owns are dropped, and the call still runs with the OS's own credential, once.
    let owned = [
        ("Authorization", "Bearer page-key"),
        ("authorization", "Basic cGFnZQ=="),
        ("Proxy-Authorization", "x"),
        ("Cookie", "sid=page"),
        ("Host", "evil.example"),
        ("Content-Length", "999"),
        ("Transfer-Encoding", "chunked"),
        ("Connection", "upgrade"),
        ("Upgrade", "websocket"),
        ("TE", "trailers"),
        ("Forwarded", "for=1.2.3.4"),
        ("X-Forwarded-For", "1.2.3.4"),
        ("X-Forwarded-Host", "evil.example"),
        ("Proxy-Connection", "keep-alive"),
    ];
    get(&os, "/api/posts", &owned).unwrap();
    let got = seen.lock().unwrap().pop().unwrap();
    let auth: Vec<&String> = got.iter().filter(|(k, _)| k == "authorization").map(|(_, v)| v).collect();
    assert_eq!(auth, vec![&format!("Bearer {KEY}")]);
    for (k, v) in &got {
        assert!(!v.contains("page") && !v.contains("evil") && !v.contains("1.2.3.4"), "{k}: {v} leaked through");
        assert!(!matches!(k.as_str(), "cookie" | "transfer-encoding" | "forwarded" | "upgrade" | "te") && !k.starts_with("x-forwarded-") && !k.starts_with("proxy-"), "{k} leaked through");
    }
    assert!(got.iter().any(|(k, v)| k == "host" && v.starts_with("127.0.0.1")), "the Host is the OS's");
}

#[test]
fn t13_a_page_names_a_path_never_a_host() {
    // CM-SEC2 added the ..; path-parameter climb and double encoding (%252e).
    let (port, seen) = capture(|_| "{}".into());
    let os = os_at(&format!("http://127.0.0.1:{port}"), Limits::default());
    for bad in ["//evil.example/x", "@evil/x", "/u@evil", "http://evil.example/", "/..", "/a/%2e%2E/b", "/a\\..\\b", "/a#@evil", "/a b", "/a/..;/b", "/..;x", "/a/..%3B/b", "/a/%252e%252e/b", "/a/%25%32%65%25%32%65/b", "/a\tb"] {
        assert_eq!(get(&os, bad, &[]).unwrap_err().code(), "bad_args", "{bad}");
    }
    assert!(seen.lock().unwrap().is_empty());
    for m in ["CONNECT", "TRACE", "OPTIONS", "GET /x HTTP/1.1\r\n"] {
        let req = AppRequest { method: Some(m.into()), path: "/api/posts".into(), ..Default::default() };
        assert_eq!(os.fetch("reader", &perms(), "starbase", &req).unwrap_err().code(), "bad_args", "{m:?}");
    }
}

// ---------------------------------------------------------------- the credential and the page

#[test]
fn t13_the_page_never_gets_the_credential_or_the_internal_address() {
    let (port, _) = capture(|u| if u == "/echo" { format!(r#"{{"youSent":"Bearer {KEY}"}}"#) } else { "{}".into() });
    let address = format!("http://127.0.0.1:{port}");
    let os = os_at(&address, Limits::default());
    let page = |cmd: &str, args: serde_json::Value| os.page_call("reader", &["services.connect:starbase".into(), "services.credentials:starbase".into()], cmd, &args);
    // Even with the direct permission, a page is refused the credentials call.
    assert_eq!(page(CREDENTIALS, json!({"name": "starbase"})).unwrap_err().code(), "permission");
    assert_eq!(os.credentials("reader", &["services.credentials:starbase".into()], "starbase", Caller::Page).unwrap_err().code(), "permission");
    let r = page(RESOLVE, json!({"name": "starbase"})).unwrap().to_string();
    assert!(!r.contains(KEY) && !r.contains(&address), "{r}");
    let r = page(FETCH, json!({"name": "starbase", "path": "/echo"})).unwrap().to_string();
    assert!(!r.contains(KEY), "an echoed credential is redacted: {r}");
}

/// CM-SEC1 finding, fixed in CM-SEC2: a service that echoes the credential encoded (base64, percent-encoded, JSON `\u`
/// escapes) no longer hands it to the page; the body and the headers are redacted.
#[test]
fn t17_an_encoded_echo_of_the_credential_is_redacted() {
    let (port, _) = capture(|_| {
        // base64("Bearer sb-admin-7f3c9d2e4a1b"), the key with a JSON escape, the key percent-encoded.
        r#"{"b64":"QmVhcmVyIHNiLWFkbWluLTdmM2M5ZDJlNGExYg==","esc":"sb-admin-7f3c9d2e4a1\u0062","pct":"%73%62-admin-7f3c9d2e4a1b"}"#.into()
    });
    let os = os_at(&format!("http://127.0.0.1:{port}"), Limits::default());
    let body = get(&os, "/x", &[]).unwrap().body;
    for leak in ["QmVhcmVyIHNiLWFkbWluLTdmM2M5ZDJlNGExYg", r"4a1\u0062", "%73%62-admin"] {
        assert!(!body.contains(leak), "{leak} in {body}");
    }
    assert_eq!(body.matches("[redacted]").count(), 3, "{body}");
}

#[test]
fn t17_debug_of_an_outbound_call_hides_the_credential() {
    let o = Outbound { method: "GET".into(), url: "http://127.0.0.1:1/x".into(), headers: vec![("authorization".into(), format!("Bearer {KEY}")), ("accept".into(), "a/b".into())], body: b"hi".to_vec() };
    let d = format!("{o:?}");
    assert!(!d.contains(KEY), "{d}");
    assert!(d.contains("a/b"));
}

// ---------------------------------------------------------------- bounds (T14)

#[test]
fn t14_every_page_input_and_the_reply_are_bounded() {
    let (port, seen) = capture(|u| if u == "/big" { "x".repeat(4096) } else { "{}".into() });
    let limits = Limits { max_path: 64, max_body: 16, max_reply: 1024, max_headers: 2, timeout_ms: 5_000 };
    let os = os_at(&format!("http://127.0.0.1:{port}"), limits);
    assert_eq!(get(&os, &format!("/{}", "a".repeat(64)), &[]).unwrap_err().code(), "bad_args");
    assert_eq!(get(&os, "/x", &[("a", "1"), ("b", "2"), ("c", "3")]).unwrap_err().code(), "bad_args");
    assert_eq!(get(&os, "/x", &[("a", &"v".repeat(4097))]).unwrap_err().code(), "bad_args");
    let req = AppRequest { method: Some("POST".into()), path: "/x".into(), body: Some("b".repeat(17)), ..Default::default() };
    assert_eq!(os.fetch("reader", &perms(), "starbase", &req).unwrap_err().code(), "bad_args");
    assert!(seen.lock().unwrap().is_empty(), "nothing over a bound is sent");
    assert_eq!(get(&os, "/big", &[]).unwrap_err().code(), "upstream", "a reply over the bound is refused, not buffered");
}

#[test]
fn t13_no_permission_no_call() {
    let (port, seen) = capture(|_| "{}".into());
    let os = os_at(&format!("http://127.0.0.1:{port}"), Limits::default());
    for p in [vec![], vec!["services.connect:other".to_string()], vec!["services.credentials:starbase".to_string()]] {
        let req = AppRequest { path: "/x".into(), ..Default::default() };
        assert_eq!(os.fetch("reader", &p, "starbase", &req).unwrap_err().code(), "permission", "{p:?}");
    }
    assert_eq!(os.resolve("reader", &perms(), "../starbase").unwrap_err().code(), "permission");
    assert!(seen.lock().unwrap().is_empty());
}
