// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-4: the PC's `/v1/collections` routes and the collection consent, end to end over the real share server
//! (loopback, port 0, pinned TLS 1.3, a temp home and a temp Files root; never the person's own). Covers: auth, 404 for a
//! collection not granted, paging and reset, push accept / conflict / refuse, keep and resolve, the definition ETag, the
//! share switch, consent asked on the PC and answered by a signed phone decision, and the `pc.collection` notice.

use battalion_app_api::manifest::CollectionAccess;
use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcrepo::approvals::{self, SignedAnswer};
use battalion_host::armory::pcrepo::collections::{binding, KIND_COLLECTION};
use battalion_host::armory::pcrepo::{tls, PcRepo, Settings};
use battalion_host::collections::Collection;
use battalion_host::collsync::Doc;
use battalion_host::Paths;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

struct Resp {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn header(&self, name: &str) -> Option<String> {
        self.headers.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
    }
}

struct Pc {
    addr: SocketAddr,
    pin: String,
}

impl Pc {
    fn send(&self, method: &str, path: &str, bearer: Option<&str>, extra: &str, body: &str) -> Resp {
        let cfg = tls::pinned_client_config(&self.pin).unwrap();
        let conn = rustls::ClientConnection::new(cfg, "battalionos-pc".try_into().unwrap()).unwrap();
        let sock = TcpStream::connect(self.addr).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut s = rustls::StreamOwned::new(conn, sock);
        let auth = bearer.map(|b| format!("Authorization: Bearer {b}\r\n")).unwrap_or_default();
        write!(s, "{method} {path} HTTP/1.1\r\nHost: pc\r\n{auth}{extra}Connection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        s.flush().unwrap();
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf);
        let end = buf.windows(4).position(|w| w == b"\r\n\r\n").expect("a response head");
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
        Resp { status, headers: head, body: buf[end + 4..].to_vec() }
    }
    fn get(&self, path: &str, bearer: &str) -> Resp {
        self.send("GET", path, Some(bearer), "", "")
    }
    fn post(&self, path: &str, bearer: &str, body: &Value) -> Resp {
        self.send("POST", path, Some(bearer), "", &body.to_string())
    }
}

struct World {
    _dir: tempfile::TempDir,
    records: PathBuf,
    repo: PcRepo,
    pc: Pc,
}

fn registry() -> BTreeMap<String, Collection> {
    let mut m = BTreeMap::new();
    let apps = |id: &str| BTreeMap::from([(id.to_string(), CollectionAccess::ReadWrite)]);
    m.insert("events".to_string(), Collection { title: "Calendar events".into(), apps: apps("cal-me"), sync_wanted: true });
    m.insert("notes".to_string(), Collection { title: "Notes".into(), apps: apps("notes-me"), sync_wanted: true });
    m.insert("local".to_string(), Collection { title: "Local only".into(), apps: apps("loc-me"), sync_wanted: false });
    m
}

fn rec(id: &str, title: &str) -> Value {
    json!({"id": id, "title": title})
}

fn write(records: &Path, id: &str, title: &str) {
    std::fs::create_dir_all(records).unwrap();
    std::fs::write(records.join(format!("{id}.json")), rec(id, title).to_string()).unwrap();
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    let files = dir.path().join("files");
    std::fs::write(paths.os_json(), json!({"fs": {"root": files}}).to_string()).unwrap();
    let records = files.join("Collections/events/records");
    write(&records, "e1", "dentist");
    write(&records, "e2", "standup");
    std::fs::write(files.join("Collections/events/collection.json"), r#"{"fields":[{"name":"title"}]}"#).unwrap();
    let repo = PcRepo::with_settings(paths.clone(), Settings { port: 0, io_timeout_ms: 10_000, notice_scan_ms: 3_600_000, collection_scan_ms: 3_600_000, requests_per_minute: 1_000, ..Settings::default() });
    repo.set_collections_source(Arc::new(registry));
    let st = repo.set_sharing(true, false).unwrap();
    assert!(st.error.is_none(), "{:?}", st.error);
    let pin = st.cert_pin.unwrap();
    let pc = Pc { addr: repo.listening().unwrap(), pin };
    World { _dir: dir, records, repo, pc }
}

/// Pair a device (with `key` registered when given): its id and bearer.
fn pair(w: &World, name: &str, key: Option<&DeviceKey>) -> (String, String) {
    let offer = w.repo.pair().unwrap();
    let mut body = json!({"code": offer.code, "deviceName": name});
    if let Some(k) = key {
        body["key"] = json!(k.public_line());
    }
    let r = w.pc.send("POST", "/v1/pair", None, "", &body.to_string());
    assert_eq!(r.status, 200);
    let v = r.json();
    let id = v["deviceId"].as_str().unwrap().to_string();
    (id.clone(), format!("{id}.{}", v["secret"].as_str().unwrap()))
}

fn ids(v: &Value) -> Vec<String> {
    v["items"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn routes_need_the_bearer_serve_only_granted_collections_and_page_push_keep_resolve() {
    let w = world();
    let (dev, bearer) = pair(&w, "Pixel 8", None);
    let (_dev2, bearer2) = pair(&w, "Tablet", None);
    let pc = &w.pc;

    // The PC says it speaks collections; every route needs the bearer.
    assert_eq!(pc.get("/v1/hello", &bearer).json()["collections"], 1);
    assert_eq!(pc.send("GET", "/v1/collections", None, "", "").status, 401);
    assert_eq!(pc.send("GET", "/v1/collections/events/changes", Some("nope.nope"), "", "").status, 401);
    assert!(!w.repo.status().collections, "the share switch is off until the first allow");

    // Nothing granted: an empty list, and 404 (never 403) for a real, an unknown and a junk slug.
    assert_eq!(pc.get("/v1/collections", &bearer).json(), json!({"collections": []}));
    for p in ["/v1/collections/events/changes", "/v1/collections/nope/changes", "/v1/collections/..%2F/changes", "/v1/collections/events/definition"] {
        assert_eq!(pc.get(p, &bearer).status, 404, "{p}");
    }

    // The phone asks; the PC window prompts; the person allows.
    assert_eq!(pc.post("/v1/collections/request", &bearer, &json!({"slug": "nope", "appId": "cal-me"})).status, 404);
    assert_eq!(pc.post("/v1/collections/request", &bearer, &json!({"slug": "local", "appId": "loc-me"})).status, 404, "not offered for sync");
    assert_eq!(pc.post("/v1/collections/request", &bearer, &json!({"slug": "events", "appId": "other-app"})).status, 404);
    assert_eq!(pc.post("/v1/collections/request", &bearer, &json!({"slug": "events", "appId": "cal-me"})).json()["state"], "pending");
    assert_eq!(pc.post("/v1/collections/request", &bearer, &json!({"slug": "events"})).json()["state"], "pending", "asked once");
    let prompts = w.repo.collection_prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].prompt, "Pixel 8 wants to sync your Calendar events (2 records)");
    let ev = w.repo.take_collection_events();
    assert_eq!((ev.len(), ev[0].kind.as_str(), ev[0].slug.as_str()), (1, "requested", "events"));
    assert_eq!(pc.get("/v1/collections/events/changes", &bearer).status, 404, "pending is not granted");
    assert_eq!(w.repo.answer_collection(&dev, "events", true).unwrap(), "granted");
    assert!(w.repo.answer_collection(&dev, "events", true).is_err(), "answered already");
    assert!(w.repo.collection_prompts().is_empty());
    assert!(w.repo.status().collections, "the first allow turned the share switch on");
    assert_eq!(pc.post("/v1/collections/request", &bearer, &json!({"slug": "events"})).json()["state"], "granted");

    // Granted to this device only: the other paired device still gets 404.
    assert_eq!(pc.get("/v1/collections/events/changes", &bearer2).status, 404);
    assert_eq!(pc.get("/v1/collections", &bearer2).json(), json!({"collections": []}));

    // The list.
    let list = pc.get("/v1/collections", &bearer).json();
    let c = &list["collections"][0];
    assert_eq!((c["slug"].as_str(), c["title"].as_str(), c["count"].as_u64()), (Some("events"), Some("Calendar events"), Some(2)));
    assert_eq!(c["definitionHash"].as_str().unwrap().len(), 16);

    // Paging: one record a page, then the journal position; then an empty page; a junk cursor resets.
    let p1 = pc.get("/v1/collections/events/changes?limit=1", &bearer).json();
    assert_eq!((ids(&p1), p1["more"].as_bool(), p1["reset"].as_bool()), (vec!["e1".to_string()], Some(true), Some(false)));
    let cur = p1["cursor"].as_str().unwrap().replace(':', "%3A");
    let p2 = pc.get(&format!("/v1/collections/events/changes?cursor={cur}&limit=1"), &bearer).json();
    assert_eq!((ids(&p2), p2["more"].as_bool()), (vec!["e2".to_string()], Some(false)));
    assert_eq!(p2["items"][0]["values"]["title"], "standup");
    let end = p2["cursor"].as_str().unwrap().to_string();
    let p3 = pc.get(&format!("/v1/collections/events/changes?cursor={end}"), &bearer).json();
    assert!(ids(&p3).is_empty() && p3["cursor"] == end.as_str());
    assert_eq!(pc.get("/v1/collections/events/changes?cursor=999999", &bearer).json()["reset"], true);
    assert_eq!(pc.get("/v1/collections/events/changes?cursor=h1%3A..", &bearer).json()["reset"], true);
    let heads = pc.get("/v1/collections/events/heads?limit=1", &bearer).json();
    assert_eq!((heads["heads"][0]["id"].as_str(), heads["after"].as_str()), (Some("e1"), Some("e1")));
    assert_eq!(pc.get("/v1/collections/events/heads?after=e1", &bearer).json()["after"], Value::Null);

    // Definition with ETag.
    let d = pc.get("/v1/collections/events/definition", &bearer);
    assert_eq!(d.status, 200);
    assert_eq!(d.json()["fields"][0]["name"], "title");
    let etag = d.header("etag").unwrap();
    assert_eq!(pc.send("GET", "/v1/collections/events/definition", Some(&bearer), &format!("If-None-Match: {etag}\r\n"), "").status, 304);

    // Push: create accepted, edit accepted, a stale edit is a conflict, a bad rev refused; each on its own.
    let e1 = p1["items"][0]["rev"].as_str().unwrap().to_string();
    let create = Doc::new("p1", None, Some(rec("p1", "from phone")));
    let edit = Doc::new("e1", Some(&e1), Some(rec("e1", "dentist 3pm")));
    let stale = Doc::new("e2", Some("1-0000000000000000"), Some(rec("e2", "stale")));
    let mut bad = Doc::new("p2", None, Some(rec("p2", "x")));
    bad.rev = "1-ffffffffffffffff".into();
    let item = |d: &Doc, expect: Option<&str>| {
        let mut v = serde_json::to_value(d).unwrap();
        v["expect"] = json!(expect);
        v
    };
    let body = json!({"items": [item(&create, None), item(&edit, Some(&e1)), item(&stale, Some("1-0000000000000000")), item(&bad, None)]});
    let r = pc.post("/v1/collections/events/push", &bearer, &body);
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let states: Vec<String> = r.json()["results"].as_array().unwrap().iter().map(|x| x["state"].as_str().unwrap().to_string()).collect();
    assert_eq!(states, ["accepted", "accepted", "conflict", "refused"]);
    assert!(std::fs::read_to_string(w.records.join("p1.json")).unwrap().contains("from phone"));
    assert!(std::fs::read_to_string(w.records.join("e1.json")).unwrap().contains("3pm"));
    assert!(!w.records.join("p2.json").exists());
    assert_eq!(pc.get("/v1/collections/events/push", &bearer).status, 405);
    assert_eq!(pc.send("POST", "/v1/collections/events/push", Some(&bearer), "", "not json").status, 400);
    // Repeated push: idempotent.
    let again = pc.post("/v1/collections/events/push", &bearer, &json!({"items": [item(&create, None)]})).json();
    assert_eq!(again["results"][0]["state"], "accepted");

    // Keep (a conflict side from the phone) marks the record; resolve waits for the pick, then closes it.
    let theirs = Doc::new("e2", p2["items"][0]["rev"].as_str(), Some(rec("e2", "phone side")));
    assert_eq!(pc.post("/v1/collections/events/keep", &bearer, &json!({"docs": [theirs]})).json()["kept"], 1);
    assert_eq!(pc.post("/v1/collections/events/resolve", &bearer, &json!({"id": "e2", "rev": "9-0000000000000000"})).json()["state"], "waiting");
    let e2 = p2["items"][0]["rev"].as_str().unwrap().to_string();
    let pick = Doc::new("e2", Some(&e2), Some(rec("e2", "picked")));
    assert_eq!(pc.post("/v1/collections/events/push", &bearer, &json!({"items": [item(&pick, Some(&e2))]})).json()["results"][0]["state"], "accepted");
    assert_eq!(pc.post("/v1/collections/events/resolve", &bearer, &json!({"id": "e2", "rev": pick.rev})).json()["state"], "resolved");
    assert_eq!(pc.post("/v1/collections/events/resolve", &bearer, &json!({"id": "e2", "rev": pick.rev})).json()["state"], "not-in-conflict");

    // The share switch off stops serving every collection; on again serves.
    w.repo.set_collections(false).unwrap();
    assert_eq!(pc.get("/v1/collections/events/changes", &bearer).status, 404);
    assert_eq!(pc.get("/v1/collections", &bearer).json(), json!({"collections": []}));
    w.repo.set_collections(true).unwrap();
    assert_eq!(pc.get("/v1/collections/events/changes", &bearer).status, 200);

    // Sync off for this device keeps every record; a later request asks again.
    assert_eq!(w.repo.set_collection(&dev, "events", false).unwrap(), "off");
    assert_eq!(pc.get("/v1/collections/events/changes", &bearer).status, 404);
    assert!(w.records.join("p1.json").is_file() && w.records.join("e1.json").is_file());
    assert_eq!(pc.post("/v1/collections/request", &bearer, &json!({"slug": "events"})).json()["state"], "pending");
    w.repo.answer_collection(&dev, "events", true).unwrap();
    assert_eq!(pc.get("/v1/collections/events/changes", &bearer).status, 200);

    // Revoke: 401, and the consent of that device is gone (a new pairing asks again).
    w.repo.revoke(&dev).unwrap();
    assert_eq!(pc.get("/v1/collections", &bearer).status, 401);
    assert!(w.repo.collection_consents().iter().all(|c| c.device_id != dev));
    assert!(w.records.join("p1.json").is_file(), "revoke deletes no record");
    w.repo.stop();
}

#[test]
fn a_change_on_the_pc_queues_a_pc_collection_notice_for_the_granted_phone_only() {
    let w = world();
    let (dev, bearer) = pair(&w, "Pixel 8", None);
    let (_dev2, bearer2) = pair(&w, "Tablet", None);
    let pc = &w.pc;
    pc.post("/v1/collections/request", &bearer, &json!({"slug": "events"}));
    w.repo.answer_collection(&dev, "events", true).unwrap();
    // The first look only records where the journal is.
    assert_eq!(w.repo.scan_collections().unwrap(), 0);
    assert_eq!(w.repo.scan_collections().unwrap(), 0, "nothing changed");
    // An app (or an agent) writes a record on the PC.
    write(&w.records, "e3", "new on the PC");
    assert_eq!(w.repo.scan_collections().unwrap(), 1);
    let notices = pc.get("/v1/notices", &bearer).json();
    let n = notices["notices"].as_array().unwrap().iter().find(|n| n["kind"] == KIND_COLLECTION).expect("a pc.collection notice");
    assert_eq!((n["route"].as_str(), n["tag"].as_str()), (Some("collection:events"), Some("collection-events")));
    assert!(pc.get("/v1/notices", &bearer2).json()["notices"].as_array().unwrap().iter().all(|n| n["kind"] != KIND_COLLECTION), "not granted: no notice");
    // The phone reads the changes: its own push afterwards does not notice it back.
    let page = pc.get("/v1/collections/events/changes", &bearer).json();
    assert!(!page["more"].as_bool().unwrap());
    let d = Doc::new("p9", None, Some(rec("p9", "phone")));
    pc.post("/v1/collections/events/push", &bearer, &json!({"items": [serde_json::to_value(&d).unwrap()]}));
    assert_eq!(w.repo.scan_collections().unwrap(), 0, "its own push is not noticed back");
    // Sharing's collections switch off: no notice.
    w.repo.set_collections(false).unwrap();
    write(&w.records, "e4", "later");
    assert_eq!(w.repo.scan_collections().unwrap(), 0);
    w.repo.stop();
}

#[test]
fn a_change_made_while_the_pc_was_closed_is_noticed_after_the_start() {
    // COLL-SYNC-5: the watcher's marks live in <home>/sync/watch-marks.json, not only in memory.
    let w = world();
    let (dev, bearer) = pair(&w, "Pixel 8", None);
    w.pc.post("/v1/collections/request", &bearer, &json!({"slug": "events"}));
    w.repo.answer_collection(&dev, "events", true).unwrap();
    assert_eq!(w.repo.scan_collections().unwrap(), 0, "the first look records");
    let home = w._dir.path().join("home");
    assert!(home.join("sync/watch-marks.json").is_file());
    w.repo.stop();
    // BattalionOS is closed; an agent (or the person in Files) writes a record.
    write(&w.records, "e3", "while closed");
    let again = PcRepo::with_settings(Paths::new(home.clone()), Settings { port: 0, notice_scan_ms: 3_600_000, collection_scan_ms: 3_600_000, ..Settings::default() });
    again.set_collections_source(Arc::new(registry));
    let st = again.set_sharing(true, false).unwrap();
    // The watcher's thread looks once at once on start, so that look (not a second one called here) may be the one that
    // notices: either way the phone is told, and a second look finds nothing new.
    let pc = Pc { addr: again.listening().unwrap(), pin: st.cert_pin.unwrap() };
    let told = |pc: &Pc| pc.get("/v1/notices", &bearer).json()["notices"].as_array().unwrap().iter().filter(|n| n["route"] == "collection:events").count();
    // AUDIT-FIX-1 (CODE-AUDIT-1 finding 5): whoever looked first (this call or the thread), the phone holds exactly one notice.
    // Counting `sent` too double-counted the notice this call pushed when it won the race.
    let sent = again.scan_collections().unwrap();
    assert!(sent <= 1, "one change, at most one notice from this look");
    for _ in 0..100 {
        if told(&pc) > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(told(&pc), 1, "noticed once on the first look after the start");
    assert_eq!(again.scan_collections().unwrap(), 0, "the change is told once");
    assert_eq!(told(&pc), 1, "still one notice after a second look");
    again.stop();
}

#[test]
fn the_phone_answers_the_sync_request_with_a_signed_decision() {
    let w = world();
    let key = DeviceKey::generate().unwrap();
    let (dev, bearer) = pair(&w, "Pixel 8", Some(&key));
    let pc = &w.pc;
    // Switch off ("Approve app requests from this phone", on by default since OS-APPROVE-REMOTE-1): the request is not
    // offered to the phone (the PC window still prompts).
    assert!(w.repo.set_device_gate(&dev, approvals::Gate::Requests, false).unwrap());
    pc.post("/v1/collections/request", &bearer, &json!({"slug": "notes"}));
    assert!(pc.get("/v1/approvals", &bearer).json()["approvals"].as_array().unwrap().is_empty());
    assert_eq!(w.repo.collection_prompts().len(), 1);
    // Off and on again with the phone's switch on: asked again, and offered to the phone.
    w.repo.answer_collection(&dev, "notes", false).unwrap();
    assert_eq!(pc.post("/v1/collections/request", &bearer, &json!({"slug": "notes"})).json()["state"], "declined", "a decline is remembered");
    w.repo.set_collection(&dev, "notes", true).unwrap();
    w.repo.set_collection(&dev, "notes", false).unwrap();
    assert!(w.repo.set_device_gate(&dev, approvals::Gate::Requests, true).unwrap());
    assert_eq!(pc.post("/v1/collections/request", &bearer, &json!({"slug": "notes"})).json()["state"], "pending");
    let list = pc.get("/v1/approvals", &bearer).json();
    let req: approvals::ApprovalRequest = serde_json::from_value(list["approvals"][0].clone()).unwrap();
    assert_eq!((req.kind.as_str(), req.version.as_str(), req.app_id.as_str(), req.records), (approvals::KIND_COLLECTION_SYNC, "notes", "notes-me", Some(0)));
    assert_eq!(req.sha256, binding(&dev, "notes"));
    let notices = pc.get("/v1/notices", &bearer).json();
    assert!(notices["notices"].as_array().unwrap().iter().any(|n| n["route"] == format!("approve:{}", req.rid) && n["title"] == "Approve sync: Notes"));

    let sign = |decision: &str, sha: &str, nonce: &str| {
        let mut a = SignedAnswer { v: Some(approvals::ANSWER_V1), rid: req.rid.clone(), app_id: req.app_id.clone(), version: req.version.clone(), sha256: sha.into(), decision: decision.into(), at: now(), nonce: nonce.into(), signature: String::new() };
        a.signature = key.sign(approvals::message(&dev, &a).as_bytes(), approvals::DOMAIN);
        serde_json::to_value(&a).unwrap()
    };
    // Bound to this device and collection: another binding is refused.
    let wrong = pc.post("/v1/approvals/answer", &bearer, &sign("approve", &binding(&dev, "events"), "nonce-aaaaaaaaaaaaaaaa"));
    assert_eq!(wrong.status, 403);
    let ok = pc.post("/v1/approvals/answer", &bearer, &sign("approve", &req.sha256, "nonce-bbbbbbbbbbbbbbbb"));
    assert_eq!(ok.status, 200, "{}", String::from_utf8_lossy(&ok.body));
    // Granted at once, the PC prompt closed, and nothing handed to the installer.
    assert!(w.repo.collection_prompts().is_empty());
    let c = w.repo.collection_consents().into_iter().find(|c| c.slug == "notes").unwrap();
    assert_eq!((c.consent.state.as_str(), c.consent.by.as_str()), ("granted", format!("phone:{dev}").as_str()));
    assert!(w.repo.take_remote_answers().is_empty());
    assert!(w.repo.take_collection_events().iter().any(|e| e.kind == "answered" && e.state == "granted"));
    assert_eq!(pc.get("/v1/collections/notes/changes", &bearer).status, 200);
    // First answer wins.
    assert_eq!(pc.post("/v1/approvals/answer", &bearer, &sign("decline", &req.sha256, "nonce-cccccccccccccccc")).status, 409);
    w.repo.stop();
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}
