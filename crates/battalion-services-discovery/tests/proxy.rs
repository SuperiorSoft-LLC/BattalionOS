// SPDX-License-Identifier: MPL-2.0
//! CM-A9 "done when": a test app calls a Starbase stand-in through the OS without holding the key.
//!
//! The stand-in is a real HTTP server on 127.0.0.1:0 that answers `/api/posts` only with `Authorization: Bearer <key>`. The
//! test app is a real `app.json` (the OS's own manifest check) with `services.connect:starbase`; its page only ever sends and
//! sees the JSON of `os_services_fetch`, and the key appears in neither.

use battalion_app_api::{Manifest, CONTRACT};
use battalion_services_api::{schemas, ServiceManifest};
use battalion_services_discovery::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const KEY: &str = "sb-admin-7f3c9d2e4a1b";
const P: &str = "windows-x86_64";

/// A Starbase stand-in. `/api/posts` needs the key; `/api/echo` hands back the authorization header it got (a careless
/// service); `/api/health` is open. Records each authorization header it saw.
fn starbase() -> (String, Arc<Mutex<Vec<String>>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr().to_ip().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for mut rq in server.incoming_requests() {
            let auth = rq.headers().iter().find(|h| h.field.equiv("authorization")).map(|h| h.value.as_str().to_string()).unwrap_or_default();
            log.lock().unwrap().push(auth.clone());
            let mut body = String::new();
            let _ = rq.as_reader().read_to_string(&mut body);
            let ok = auth == format!("Bearer {KEY}");
            let (code, text) = match (rq.method().as_str(), rq.url()) {
                (_, "/api/health") => (200, r#"{"ok":true}"#.to_string()),
                (_, "/api/echo") => (200, format!(r#"{{"youSent":"{auth}"}}"#)),
                ("GET", u) if u.starts_with("/api/posts") && ok => (200, r#"[{"id":1,"title":"Hello"}]"#.to_string()),
                ("POST", "/api/posts") if ok => (201, format!(r#"{{"created":{body}}}"#)),
                _ if !ok => (401, r#"{"error":"bad key"}"#.to_string()),
                _ => (404, "{}".to_string()),
            };
            let h = tiny_http::Header::from_bytes("Set-Cookie", format!("sid={KEY}")).unwrap();
            let _ = rq.respond(tiny_http::Response::from_string(text).with_status_code(code).with_header(h));
        }
    });
    (base, seen)
}

/// The engine stand-in: Starbase installed on This PC (the fixture's `discover`, `${proxy.url}` filled) and, optionally, on a
/// server.
struct Dir {
    offers: Vec<Offer>,
}
impl Directory for Dir {
    fn offers(&self, name: &str) -> Vec<Offer> {
        self.offers.iter().filter(|o| o.discover.name == name).cloned().collect()
    }
    fn secret(&self, _target: &str, service: &str, secret: &str) -> Option<String> {
        (service == "starbase" && secret == "admin_api_key").then(|| KEY.to_string())
    }
}

fn offer(target: &str, this_pc: bool, internal: &str) -> Offer {
    let m = ServiceManifest::parse(schemas::fixtures::STARBASE).unwrap();
    let mut discover = m.discover.unwrap();
    discover.url = format!("https://starbase.{target}.example");
    Offer { target: target.into(), this_pc, service: m.id, discover, internal: internal.into(), healthy: true }
}

/// A real app.json: a page-only test app asking for `services.connect:starbase` (and nothing that reads the key).
fn test_app(perms: Value) -> (String, Vec<String>) {
    let j = json!({"manifest": 1, "id": "starbase-reader", "name": "Starbase reader", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "ui": {"entry": "ui/index.html"}, "permissions": perms});
    let m = Manifest::parse(&j.to_string(), P, CONTRACT).unwrap();
    (m.id, m.permissions)
}

fn os(offers: Vec<Offer>, choices: Box<dyn AppChoices>, remote: Option<Box<dyn Transport>>) -> Discovery {
    Discovery::new(Box::new(Dir { offers }), choices, Box::new(LoopbackTransport), remote, Limits::default())
}

#[test]
fn a_test_app_calls_starbase_through_the_os_without_the_key() {
    let (base, seen) = starbase();
    let os = os(vec![offer("this-pc", true, &base)], Box::new(NoChoices), None);
    let (app, perms) = test_app(json!(["services.connect:starbase"]));

    // Without the OS the stand-in refuses: the key is really needed.
    let direct = ureq::get(&format!("{base}/api/posts")).call();
    assert!(matches!(direct, Err(ureq::Error::Status(401, _))));

    // resolve: target, public url, kind, health; no key, no internal address.
    let r = os.page_call(&app, &perms, RESOLVE, &json!({"name": "starbase"})).unwrap();
    assert_eq!(r, json!({"target": "this-pc", "url": "https://starbase.this-pc.example", "kind": "http", "healthy": true}));

    // fetch: the page sends a path (and even a forged Authorization); the OS adds the real key.
    let args = json!({"name": "starbase", "path": "/api/posts?limit=5", "headers": {"Authorization": "Bearer forged", "Accept": "application/json"}});
    let res = os.page_call(&app, &perms, FETCH, &args).unwrap();
    assert_eq!(res["status"], 200);
    assert_eq!(res["body"], r#"[{"id":1,"title":"Hello"}]"#);
    assert_eq!(seen.lock().unwrap().last().unwrap(), &format!("Bearer {KEY}"), "the forged header was dropped and the OS's key sent");

    let post = os.page_call(&app, &perms, FETCH, &json!({"name": "starbase", "path": "/api/posts", "method": "post", "body": "{\"t\":\"x\"}"})).unwrap();
    assert_eq!((post["status"].as_u64(), post["body"].as_str()), (Some(201), Some(r#"{"created":{"t":"x"}}"#)));

    // A service that echoes the key: the page still never sees it (body redacted, Set-Cookie dropped).
    let echo = os.page_call(&app, &perms, FETCH, &json!({"name": "starbase", "path": "/api/echo"})).unwrap();
    assert_eq!(echo["body"], r#"{"youSent":"Bearer [redacted]"}"#);
    for v in [&r, &res, &post, &echo, &args] {
        assert!(!v.to_string().contains(KEY), "the key reached the page: {v}");
        assert!(!v.to_string().contains(&base), "the internal address reached the page: {v}");
    }
    assert!(echo["headers"].get("set-cookie").is_none());

    // The page may not ask for the key, even with the direct permission.
    let (app2, perms2) = test_app(json!(["services.connect:starbase", "services.credentials:starbase"]));
    let e = os.page_call(&app2, &perms2, CREDENTIALS, &json!({"name": "starbase"})).unwrap_err();
    assert_eq!(e.code(), "permission");
    assert!(os.credentials(&app2, &perms2, "starbase", Caller::Page).is_err());
}

#[test]
fn permission_is_per_service_name() {
    let (base, seen) = starbase();
    let os = os(vec![offer("this-pc", true, &base)], Box::new(NoChoices), None);
    for perms in [json!([]), json!(["network"]), json!(["services.connect:postgres"]), json!(["services.credentials:starbase"])] {
        let (app, p) = test_app(perms.clone());
        let e = os.page_call(&app, &p, FETCH, &json!({"name": "starbase", "path": "/api/posts"})).unwrap_err();
        assert_eq!(e.code(), "permission", "{perms}");
        assert!(e.to_string().contains("services.connect:starbase"));
        assert_eq!(os.page_call(&app, &p, RESOLVE, &json!({"name": "starbase"})).unwrap_err().code(), "permission");
    }
    assert!(seen.lock().unwrap().is_empty(), "a refused call never reached the service");
}

#[test]
fn bad_paths_never_leave_the_os() {
    let (base, seen) = starbase();
    let os = os(vec![offer("this-pc", true, &base)], Box::new(NoChoices), None);
    let (app, perms) = test_app(json!(["services.connect:starbase"]));
    for path in ["//evil.example/x", "http://evil.example/", "/a/../../etc", "api/posts", "/x@evil"] {
        let e = os.page_call(&app, &perms, FETCH, &json!({"name": "starbase", "path": path})).unwrap_err();
        assert_eq!(e.code(), "bad_args", "{path}");
    }
    assert_eq!(os.page_call(&app, &perms, FETCH, &json!({"name": "starbase", "path": "/", "method": "CONNECT"})).unwrap_err().code(), "bad_args");
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn process_part_reads_credentials_with_the_direct_permission() {
    let os = os(vec![offer("this-pc", true, "http://127.0.0.1:1")], Box::new(NoChoices), None);
    let (app, perms) = test_app(json!(["services.credentials:starbase"]));
    let b = os.credentials(&app, &perms, "starbase", Caller::Process).unwrap();
    assert_eq!((b.target.as_str(), b.url.as_str(), b.credentials.get("admin_api_key").map(String::as_str)), ("this-pc", "http://127.0.0.1:1", Some(KEY)));
    let (app, perms) = test_app(json!(["services.connect:starbase"]));
    assert_eq!(os.credentials(&app, &perms, "starbase", Caller::Process).unwrap_err().code(), "permission");
}

struct Picked(&'static str);
impl AppChoices for Picked {
    fn picked(&self, _: &str, _: &str) -> Option<String> {
        Some(self.0.into())
    }
}

/// The resolution order of 8.3: picked target, else This PC, else the only one, else the person chooses.
#[test]
fn resolution_order() {
    let (app, perms) = test_app(json!(["services.connect:starbase"]));
    let target = |os: &Discovery| os.resolve(&app, &perms, "starbase").map(|r| r.target);
    let pc = || offer("this-pc", true, "http://127.0.0.1:1");
    let a = || offer("srv-a", false, "http://starbase:3000");
    let b = || offer("srv-b", false, "http://starbase:3000");
    assert_eq!(target(&os(vec![pc(), a()], Box::new(Picked("srv-a")), None)).unwrap(), "srv-a");
    assert_eq!(target(&os(vec![pc()], Box::new(Picked("srv-b")), None)).unwrap_err().code(), "not_found");
    assert_eq!(target(&os(vec![a(), pc(), b()], Box::new(NoChoices), None)).unwrap(), "this-pc");
    assert_eq!(target(&os(vec![b()], Box::new(NoChoices), None)).unwrap(), "srv-b");
    let e = target(&os(vec![a(), b()], Box::new(NoChoices), None)).unwrap_err();
    assert_eq!(e, DiscoveryError::Choose { name: "starbase".into(), targets: vec!["srv-a".into(), "srv-b".into()] });
    assert_eq!(target(&os(vec![], Box::new(NoChoices), None)).unwrap_err().code(), "not_found");
}

/// A server's service goes over the server transport (the tunnel), to the internal address, with the key added by the OS.
#[test]
fn a_server_service_goes_over_the_tunnel() {
    struct Tunnel(Arc<Mutex<Vec<Outbound>>>);
    impl Transport for Tunnel {
        fn send(&self, req: &Outbound, _: &Limits) -> Result<Reply, String> {
            self.0.lock().unwrap().push(req.clone());
            Ok(Reply { status: 200, headers: vec![], body: b"[]".to_vec() })
        }
    }
    let (app, perms) = test_app(json!(["services.connect:starbase"]));
    let no_tunnel = os(vec![offer("srv-a", false, "http://starbase:3000")], Box::new(NoChoices), None);
    assert_eq!(no_tunnel.fetch(&app, &perms, "starbase", &AppRequest { path: "/api/posts".into(), ..Default::default() }).unwrap_err().code(), "not_available");

    let calls = Arc::new(Mutex::new(Vec::new()));
    let os = os(vec![offer("srv-a", false, "http://starbase:3000/")], Box::new(NoChoices), Some(Box::new(Tunnel(calls.clone()))));
    let r = os.fetch(&app, &perms, "starbase", &AppRequest { path: "/api/posts".into(), ..Default::default() }).unwrap();
    assert_eq!(r.status, 200);
    let c = calls.lock().unwrap();
    assert_eq!((c[0].method.as_str(), c[0].url.as_str()), ("GET", "http://starbase:3000/api/posts"));
    assert!(c[0].headers.contains(&("authorization".into(), format!("Bearer {KEY}"))));
}

/// The loopback transport refuses a non-loopback internal address before any key is sent.
#[test]
fn loopback_transport_never_sends_off_the_machine() {
    let (app, perms) = test_app(json!(["services.connect:starbase"]));
    let os = os(vec![offer("this-pc", true, "http://203.0.113.9:3000")], Box::new(NoChoices), None);
    let e = os.fetch(&app, &perms, "starbase", &AppRequest { path: "/api/posts".into(), ..Default::default() }).unwrap_err();
    assert_eq!(e.code(), "upstream");
    assert!(!e.to_string().contains(KEY));
}
