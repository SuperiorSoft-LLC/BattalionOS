// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-5: the phone's collection sync client against the real PC share server (pcrepo on loopback, port 0, pinned TLS
//! 1.3), with a temp PC home + Files root and a temp phone home + Files root; never the person's own. Covers: a full round
//! trip both ways (app open, debounced local change, a pc.collection notice, Sync now), a conflict and its pick, tombstones
//! both ways, an unreachable PC then the catch-up through the second endpoint (home Wi-Fi first, overlay after), an old PC
//! that does not speak collections, and consent declined / not now moving no data.

#[path = "../src/test_dir.rs"]
mod test_dir;

use battalion_app_api::manifest::CollectionAccess;
use battalion_host::armory::pcrepo::{tls, PcRepo, Settings};
use battalion_host::armory::pcsource;
use battalion_host::armory::pcsync::{self, state, GRANTED, OLD_PC_TEXT, PENDING};
use battalion_host::collections::Collection;
use battalion_host::collsync::{self, FileReplica, Pick};
use battalion_host::Paths;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

/// One raw HTTP call over the PC's pinned TLS (the pairing and the PC-side checks; the phone itself uses `pcsource`).
fn send(addr: SocketAddr, pin: &str, method: &str, path: &str, bearer: Option<&str>, body: &str) -> (u16, Value) {
    let cfg = tls::pinned_client_config(pin).unwrap();
    let conn = rustls::ClientConnection::new(cfg, "battalionos-pc".try_into().unwrap()).unwrap();
    let sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut s = rustls::StreamOwned::new(conn, sock);
    let auth = bearer.map(|b| format!("Authorization: Bearer {b}\r\n")).unwrap_or_default();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: pc\r\n{auth}Connection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    s.flush().unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").expect("a response head");
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_slice(&buf[end + 4..]).unwrap_or(Value::Null))
}

fn registry() -> BTreeMap<String, Collection> {
    let apps = |id: &str| BTreeMap::from([(id.to_string(), CollectionAccess::ReadWrite)]);
    BTreeMap::from([
        ("events".to_string(), Collection { title: "Calendar events".into(), apps: apps("cal-me"), sync_wanted: true }),
        ("notes".to_string(), Collection { title: "Notes".into(), apps: apps("notes-me"), sync_wanted: true }),
    ])
}

fn rec(id: &str, title: &str) -> Value {
    json!({"id": id, "title": title})
}

fn write(records: &Path, id: &str, title: &str) {
    std::fs::create_dir_all(records).unwrap();
    std::fs::write(records.join(format!("{id}.json")), rec(id, title).to_string()).unwrap();
}

fn title(records: &Path, id: &str) -> Option<String> {
    let t = std::fs::read_to_string(records.join(format!("{id}.json"))).ok()?;
    serde_json::from_str::<Value>(&t).ok()?["title"].as_str().map(str::to_string)
}

/// A port nothing listens on (bound, then freed).
fn dead_endpoint() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let p = l.local_addr().unwrap().port();
    drop(l);
    format!("https://127.0.0.1:{p}")
}

struct World {
    _dir: tempfile::TempDir,
    repo: PcRepo,
    addr: SocketAddr,
    pin: String,
    /// The PC's events records.
    pc_records: PathBuf,
    phone: Paths,
    /// The phone's events records.
    phone_records: PathBuf,
    /// This phone's device id on the PC (= the PC source id on the phone, the link's peer).
    dev: String,
    bearer: String,
}

impl World {
    fn pc(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        send(self.addr, &self.pin, method, path, Some(&self.bearer), &body.to_string())
    }

    /// Points the phone's paired PC at `endpoints` (in the PC's order).
    fn endpoints(&self, endpoints: Vec<String>) {
        let os: Value = serde_json::from_slice(&std::fs::read(self.phone.os_json()).unwrap()).unwrap();
        let mut os = os;
        os["armory"]["pcSources"][0]["endpoints"] = json!(endpoints);
        os["armory"]["pcSources"][0].as_object_mut().unwrap().remove("lastOk");
        std::fs::write(self.phone.os_json(), os.to_string()).unwrap();
    }

    fn real(&self) -> String {
        format!("https://127.0.0.1:{}", self.addr.port())
    }

    fn replica(&self) -> FileReplica {
        FileReplica::open(&self.phone_records, &self.phone.root().join("sync"), "events", collsync::Settings::default(), false).unwrap()
    }

    /// Ask, allow on the PC, and run the first round.
    fn grant(&self) {
        assert_eq!(pcsync::request(&self.phone, &self.dev, "events", "cal-me").unwrap(), PENDING);
        assert_eq!(self.repo.answer_collection(&self.dev, "events", true).unwrap(), "granted");
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.repo.stop();
    }
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    // The PC.
    let pc_home = Paths::new(dir.path().join("pc-home"));
    pc_home.ensure().unwrap();
    let pc_files = dir.path().join("pc-files");
    std::fs::write(pc_home.os_json(), json!({"fs": {"root": pc_files}}).to_string()).unwrap();
    let pc_records = pc_files.join("Collections/events/records");
    write(&pc_records, "e1", "dentist");
    write(&pc_records, "e2", "standup");
    let repo = PcRepo::with_settings(pc_home, Settings { port: 0, io_timeout_ms: 10_000, notice_scan_ms: 3_600_000, collection_scan_ms: 3_600_000, requests_per_minute: 10_000, ..Settings::default() });
    repo.set_collections_source(Arc::new(registry));
    let st = repo.set_sharing(true, false).unwrap();
    assert!(st.error.is_none(), "{:?}", st.error);
    let pin = st.cert_pin.unwrap();
    let addr = repo.listening().unwrap();
    // Pair the phone (what pc_pair does: the device id and secret, then /v1/hello's pub).
    let offer = repo.pair().unwrap();
    let (status, v) = send(addr, &pin, "POST", "/v1/pair", None, &json!({"code": offer.code, "deviceName": "Pixel 8"}).to_string());
    assert_eq!(status, 200);
    let dev = v["deviceId"].as_str().unwrap().to_string();
    let secret = v["secret"].as_str().unwrap().to_string();
    let bearer = format!("{dev}.{secret}");
    let (_, hello) = send(addr, &pin, "GET", "/v1/hello", Some(&bearer), "");
    // The phone.
    let phone = Paths::new(dir.path().join("phone-home"));
    phone.ensure().unwrap();
    let phone_files = dir.path().join("phone-files");
    std::fs::create_dir_all(&phone_files).unwrap();
    let source = json!({"id": dev, "name": "Test PC", "endpoints": [format!("https://127.0.0.1:{}", addr.port())], "cert": pin, "pub": hello["pub"], "pairedAt": now()});
    std::fs::write(phone.os_json(), json!({"fs": {"root": phone_files}, "armory": {"pcSources": [source]}}).to_string()).unwrap();
    let keys = phone.root().join("keys/pc-sources");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join(format!("{dev}.secret")), &secret).unwrap();
    let phone_records = phone_files.join("Collections/events/records");
    World { _dir: dir, repo, addr, pin, pc_records, phone, phone_records, dev, bearer }
}

#[test]
fn a_full_round_trip_both_ways_on_open_local_change_notice_and_sync_now() {
    let w = world();
    // The app opens: the PC speaks collections and nothing was asked, so the sheet asks; no data moves yet.
    let open = pcsync::on_app_open(&w.phone, &registry(), "cal-me", "Calendar", now());
    assert_eq!(open.sheet.len(), 1);
    assert_eq!(open.sheet[0].text, "Calendar wants your PC's Calendar events. Sync Calendar events with Test PC?");
    assert!(open.rounds.is_empty() && !w.phone_records.exists());
    w.grant();

    // Opening the app again syncs: the PC's records arrive.
    let open = pcsync::on_app_open(&w.phone, &registry(), "cal-me", "Calendar", now());
    assert!(open.sheet.is_empty());
    assert_eq!(open.rounds.len(), 1);
    let r = &open.rounds[0];
    assert_eq!((r.state.as_str(), r.consent.as_str(), r.pulled), (state::SYNCED, GRANTED, 2), "{r:?}");
    assert_eq!(title(&w.phone_records, "e1").as_deref(), Some("dentist"));

    // A change on the phone goes out once the changes are quiet for scanDebounceMs.
    write(&w.phone_records, "p1", "from phone");
    write(&w.phone_records, "e1", "dentist 3pm");
    let t = now();
    pcsync::local_change(&w.phone, "events", t);
    assert!(pcsync::run_due(&w.phone, t + 1).is_empty(), "debounced");
    let due = pcsync::run_due(&w.phone, t + collsync::Settings::default().scan_debounce_ms);
    assert_eq!((due.len(), due[0].pushed), (1, 2), "{due:?}");
    assert_eq!(title(&w.pc_records, "p1").as_deref(), Some("from phone"));
    assert_eq!(title(&w.pc_records, "e1").as_deref(), Some("dentist 3pm"));
    assert!(pcsync::run_due(&w.phone, t + 60_000).is_empty(), "nothing due after it synced");

    // A change on the PC: the journal watcher queues a pc.collection notice; the notice job's call syncs it.
    w.repo.scan_collections().unwrap();
    write(&w.pc_records, "e2", "standup moved");
    assert_eq!(w.repo.scan_collections().unwrap(), 1);
    let notices = pcsource::fetch_pc_notices(&w.phone);
    assert!(notices.iter().any(|n| pcsync::notice_slug(n).as_deref() == Some("events")));
    let rounds = pcsync::on_notices(&w.phone, &notices, now());
    assert_eq!(rounds.len(), 1, "one round however many notices");
    assert_eq!(title(&w.phone_records, "e2").as_deref(), Some("standup moved"));

    // Sync now: a round with nothing to do.
    let now_rounds = pcsync::sync_now(&w.phone, None, now());
    assert_eq!((now_rounds.len(), now_rounds[0].state.as_str(), now_rounds[0].pulled, now_rounds[0].pushed), (1, state::SYNCED, 0, 0));
    let view = pcsync::status(&w.phone, &registry());
    let ev = view.iter().find(|v| v.slug == "events").unwrap();
    assert_eq!((ev.pc_name.as_str(), ev.title.as_str(), ev.pc_speaks, ev.link.consent.as_str(), ev.conflicts), ("Test PC", "Calendar events", Some(true), GRANTED, 0));
    assert!(ev.link.last_sync.is_some());
}

#[test]
fn a_conflict_keeps_both_sides_and_a_pick_made_on_the_phone_reaches_the_pc() {
    let w = world();
    w.grant();
    pcsync::sync_now(&w.phone, None, now());
    write(&w.phone_records, "e1", "phone side");
    write(&w.pc_records, "e1", "pc side");
    let r = pcsync::sync_now(&w.phone, Some("events"), now()).remove(0);
    assert_eq!(r.conflicts, vec!["e1".to_string()], "{r:?}");
    // Nothing is overwritten: each device keeps its own until the pick.
    assert_eq!(title(&w.phone_records, "e1").as_deref(), Some("phone side"));
    assert_eq!(title(&w.pc_records, "e1").as_deref(), Some("pc side"));
    assert_eq!(pcsync::status(&w.phone, &registry()).iter().find(|v| v.slug == "events").unwrap().conflicts, 1);
    // The PC also holds the phone's side (keep) and marks the record.
    let (_, waiting) = w.pc("POST", "/v1/collections/events/resolve", &json!({"id": "e1", "rev": "9-0000000000000000"}));
    assert_eq!(waiting["state"], "waiting");

    // The person keeps the PC's version on the phone; the next round pushes the pick and closes the PC's conflict too.
    let mut rep = w.replica();
    collsync::resolve(&mut rep, &w.dev, "e1", Pick::Other).unwrap();
    drop(rep);
    let r = pcsync::sync_now(&w.phone, None, now()).remove(0);
    assert!(r.conflicts.is_empty() && r.pushed == 1, "{r:?}");
    assert_eq!(title(&w.phone_records, "e1").as_deref(), Some("pc side"));
    assert_eq!(title(&w.pc_records, "e1").as_deref(), Some("pc side"));
    let (_, closed) = w.pc("POST", "/v1/collections/events/resolve", &json!({"id": "e1", "rev": "9-0000000000000000"}));
    assert_eq!(closed["state"], "not-in-conflict", "the PC's link closed the conflict");
}

#[test]
fn tombstones_both_ways_and_nothing_is_lost() {
    let w = world();
    w.grant();
    pcsync::sync_now(&w.phone, None, now());
    // Deleted on the phone: gone on the PC.
    std::fs::remove_file(w.phone_records.join("e2.json")).unwrap();
    pcsync::sync_now(&w.phone, None, now());
    assert!(!w.pc_records.join("e2.json").exists());
    // Deleted on the PC: gone on the phone, its last version kept (Restore works from it).
    std::fs::remove_file(w.pc_records.join("e1.json")).unwrap();
    let r = pcsync::sync_now(&w.phone, None, now()).remove(0);
    assert_eq!(r.state, state::SYNCED, "{r:?}");
    assert!(!w.phone_records.join("e1.json").exists());
    let mut rep = w.replica();
    let gone: Vec<String> = collsync::deleted(&mut rep).unwrap().into_iter().map(|d| d.id).collect();
    assert!(gone.contains(&"e1".to_string()) && gone.contains(&"e2".to_string()), "{gone:?}");
    // Restore on the phone brings it back on both.
    collsync::restore(&mut rep, "e1").unwrap();
    drop(rep);
    pcsync::sync_now(&w.phone, None, now());
    assert_eq!(title(&w.pc_records, "e1").as_deref(), Some("dentist"));
}

#[test]
fn an_unreachable_pc_changes_nothing_backs_off_and_catches_up_through_the_next_endpoint() {
    let w = world();
    w.grant();
    pcsync::sync_now(&w.phone, None, now());
    // The PC is out of reach (its only endpoint answers nothing); the phone keeps working on its replica.
    let dead = dead_endpoint();
    w.endpoints(vec![dead.clone()]);
    write(&w.phone_records, "p1", "offline edit");
    let t = now();
    pcsync::local_change(&w.phone, "events", t);
    let base = collsync::Settings::default();
    let r = pcsync::run_due(&w.phone, t + base.scan_debounce_ms).remove(0);
    assert_eq!(r.state, state::OFFLINE, "{r:?}");
    assert!(r.message.as_deref().unwrap_or_default().contains("offline"));
    assert_eq!(title(&w.phone_records, "p1").as_deref(), Some("offline edit"), "nothing lost");
    // No error loop: the automatic rounds wait (doubling), the change stays due.
    let t1 = t + base.scan_debounce_ms;
    let link = pcsync::status(&w.phone, &registry()).into_iter().find(|v| v.slug == "events").unwrap().link;
    assert_eq!((link.failures, link.next_try), (1, t1 + base.retry_base_ms));
    assert_eq!(pcsync::run_due(&w.phone, t1 + 1)[0].state, "waiting");
    assert_eq!(pcsync::on_app_open(&w.phone, &registry(), "cal-me", "Calendar", t1 + 1).rounds[0].state, "waiting");
    pcsync::run_due(&w.phone, t1 + base.retry_base_ms);
    let link = pcsync::status(&w.phone, &registry()).into_iter().find(|v| v.slug == "events").unwrap().link;
    assert_eq!((link.failures, link.next_try), (2, t1 + base.retry_base_ms + 2 * base.retry_base_ms), "doubled");

    // The PC is reachable again at its other address (home network down, the overlay up; or the reverse): the next round
    // goes out through it, remembers it, and the change made offline reaches the PC.
    w.endpoints(vec![dead, w.real()]);
    let late = t1 + base.retry_max_ms + 1;
    let r = pcsync::run_due(&w.phone, late).remove(0);
    assert_eq!((r.state.as_str(), r.pushed), (state::SYNCED, 1), "{r:?}");
    assert_eq!(title(&w.pc_records, "p1").as_deref(), Some("offline edit"));
    assert_eq!(pcsource::pc_sources(&w.phone)[0].last_ok.as_deref(), Some(w.real().as_str()));
    let link = pcsync::status(&w.phone, &registry()).into_iter().find(|v| v.slug == "events").unwrap().link;
    assert_eq!((link.failures, link.next_try, link.state.as_str()), (0, 0, state::SYNCED));
}

#[test]
fn consent_declined_or_not_now_moves_no_data() {
    let w = world();
    // Not now: remembered, the sheet does not ask again.
    pcsync::not_now(&w.phone, &w.dev, "events");
    assert!(pcsync::on_app_open(&w.phone, &registry(), "cal-me", "Calendar", now()).sheet.is_empty());
    assert!(pcsync::sync_now(&w.phone, None, now()).is_empty(), "nothing linked");
    // Settings > Sync turns it on later: asked; the person declines on the PC.
    assert_eq!(pcsync::request(&w.phone, &w.dev, "events", "cal-me").unwrap(), PENDING);
    let pending = pcsync::sync_now(&w.phone, None, now()).remove(0);
    assert_eq!((pending.state.as_str(), pending.consent.as_str()), (state::NO_CONSENT, PENDING));
    assert_eq!(w.repo.answer_collection(&w.dev, "events", false).unwrap(), "declined");
    let r = pcsync::sync_now(&w.phone, None, now());
    assert_eq!((r.len(), r[0].consent.as_str(), r[0].state.as_str(), r[0].pulled), (1, "declined", state::NO_CONSENT, 0));
    assert!(pcsync::sync_now(&w.phone, None, now()).is_empty(), "declined: never asked again by a round");
    let view = pcsync::status(&w.phone, &registry());
    assert_eq!(view.iter().find(|v| v.slug == "events").unwrap().link.consent, "declined");
    assert!(!w.phone_records.exists(), "no record reached the phone");
    // A collection the PC does not offer is refused in a sentence.
    let e = pcsync::request(&w.phone, &w.dev, "nope", "x").unwrap_err();
    assert!(e.to_string().contains("no app that syncs this"), "{e}");
    // The PC turns a granted collection off: the phone stops (no data), keeps its records, and knows to ask again.
    assert_eq!(pcsync::request(&w.phone, &w.dev, "notes", "notes-me").unwrap(), PENDING);
    w.repo.answer_collection(&w.dev, "notes", true).unwrap();
    assert_eq!(pcsync::sync_now(&w.phone, Some("notes"), now())[0].state, state::SYNCED);
    w.repo.set_collection(&w.dev, "notes", false).unwrap();
    let off = pcsync::sync_now(&w.phone, Some("notes"), now());
    assert_eq!((off.len(), off[0].consent.as_str(), off[0].state.as_str()), (1, pcsync::OFF, state::NO_CONSENT), "{off:?}");
    assert!(pcsync::sync_now(&w.phone, Some("notes"), now()).is_empty(), "off: no round until asked again");
}

/// A PC from before COLL-SYNC-4: its `/v1/hello` has no `"collections"`. It records every path it is asked for.
fn old_pc(dir: &Path) -> (String, String, Arc<Mutex<Vec<String>>>) {
    let id = tls::Identity::load_or_create(dir).unwrap();
    let pin = id.pin();
    let cfg = id.server_config().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ep = format!("https://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let cfg = cfg.clone();
            let log = log.clone();
            std::thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(cfg) else { return };
                let mut s = rustls::StreamOwned::new(conn, stream);
                let mut r = BufReader::new(&mut s);
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    return;
                }
                let path = line.split(' ').nth(1).unwrap_or("").to_string();
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
                        break;
                    }
                }
                log.lock().unwrap().push(path.clone());
                let (status, body) = if path == "/v1/hello" { ("200 OK", json!({"name": "Old PC", "pub": "x"}).to_string()) } else { ("404 Not Found", json!({"error": "not found"}).to_string()) };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = s.flush();
                s.conn.send_close_notify();
                let _ = s.flush();
            });
        }
    });
    (ep, pin, seen)
}

#[test]
fn an_old_pc_gives_update_your_pc_and_no_data_call() {
    let dir = tempfile::tempdir().unwrap();
    let (ep, pin, seen) = old_pc(&dir.path().join("old-pc"));
    let phone = Paths::new(dir.path().join("phone-home"));
    phone.ensure().unwrap();
    let files = dir.path().join("phone-files");
    std::fs::create_dir_all(&files).unwrap();
    let source = json!({"id": "oldpc1", "name": "Old PC", "endpoints": [ep], "cert": pin, "pub": "x"});
    std::fs::write(phone.os_json(), json!({"fs": {"root": files}, "armory": {"pcSources": [source]}}).to_string()).unwrap();
    std::fs::create_dir_all(phone.root().join("keys/pc-sources")).unwrap();
    std::fs::write(phone.root().join("keys/pc-sources/oldpc1.secret"), "s3cret").unwrap();

    // No sheet: the PC cannot sync.
    let open = pcsync::on_app_open(&phone, &registry(), "cal-me", "Calendar", now());
    assert!(open.sheet.is_empty(), "{open:?}");
    // A round (say the link was granted before the PC went back to an older BattalionOS) stops at hello.
    let r = pcsync::round(&phone, "oldpc1", "events", true, now());
    assert_eq!((r.state.as_str(), r.message.as_deref()), (state::OLD_PC, Some(OLD_PC_TEXT)));
    let view = pcsync::status(&phone, &registry());
    assert!(view.iter().all(|v| v.pc_speaks == Some(false)));
    let seen = seen.lock().unwrap().clone();
    assert!(!seen.is_empty() && seen.iter().all(|p| p == "/v1/hello"), "no data call: {seen:?}");
}

/// COLL-SYNC-12 (QA NOTE-3): after the PC declined, the person on the phone can ask again (the sheet's Allow, Settings >
/// Sync's on): the PC prompts anew. A plain request (a round) never does, so a decline is not asked again by itself.
#[test]
fn coll_sync_12_after_a_decline_the_phone_asks_again_and_the_pc_prompts_anew() {
    let w = world();
    assert_eq!(pcsync::request(&w.phone, &w.dev, "events", "cal-me").unwrap(), PENDING);
    assert_eq!(w.repo.answer_collection(&w.dev, "events", false).unwrap(), "declined");
    assert!(w.repo.collection_prompts().is_empty(), "answered: no prompt left");
    // A round's request: still declined, no prompt.
    assert_eq!(pcsync::request(&w.phone, &w.dev, "events", "cal-me").unwrap(), "declined");
    assert!(w.repo.collection_prompts().is_empty(), "a round never asks again");
    // The person asks again: pending, and the PC shows the prompt again.
    assert_eq!(pcsync::request_again(&w.phone, &w.dev, "events", "cal-me").unwrap(), PENDING);
    let prompts = w.repo.collection_prompts();
    assert_eq!(prompts.len(), 1, "the PC prompts again");
    // Allowed this time: data moves.
    assert_eq!(w.repo.answer_collection(&w.dev, "events", true).unwrap(), GRANTED);
    let o = pcsync::sync_now(&w.phone, Some("events"), now());
    assert_eq!(o.len(), 1);
    assert_eq!(o[0].state, state::SYNCED, "{o:?}");
    assert_eq!(title(&w.phone_records, "e1").as_deref(), Some("dentist"));
}

/// PHONE-SYNC-LIVE-1: a PC remembered as "does not speak collections" (checked while it ran an older BattalionOS) is asked
/// again on the next app open; once it says collections:1 the sheet asks. Before, the remembered "no" stuck for good.
#[test]
fn a_pc_remembered_as_old_is_checked_again_on_open() {
    let w = world();
    let client = w.phone.root().join("sync").join(pcsync::CLIENT_FILE);
    std::fs::create_dir_all(client.parent().unwrap()).unwrap();
    std::fs::write(&client, json!({"schema": 1, "pcs": {w.dev.clone(): {"speaks": false}}}).to_string()).unwrap();
    let open = pcsync::on_app_open(&w.phone, &registry(), "cal-me", "Calendar", now());
    assert_eq!(open.sheet.len(), 1, "{open:?}");
    assert!(pcsync::status(&w.phone, &registry()).iter().all(|v| v.pc_speaks == Some(true)));
    // The PC kept the build the phone named itself as (X-Battalion-Client), not the HTTP library's default.
    fn find(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { find(&p, out) } else if p.file_name().is_some_and(|n| n == "devices.json") { out.push(p) }
        }
    }
    let mut found = Vec::new();
    find(w._dir.path(), &mut found);
    let text = std::fs::read_to_string(found.first().expect("the PC's devices.json")).unwrap();
    assert!(text.contains(pcsource::client()) && !text.contains("ureq/"), "{text}");
}

/// PHONE-SYNC-LIVE-1: every call to a paired PC names the build (`BattalionOS-<side>/<version>`), so the PC's devices.json
/// and os.log say which phone build called.
#[test]
fn pc_calls_name_the_build() {
    assert!(pcsource::client().starts_with("BattalionOS-"), "{}", pcsource::client());
    assert_eq!(pcsource::client_string(" 0.1.27-dev.1 ").rsplit('/').next(), Some("0.1.27-dev.1"));
}

/// MOD-SYNC-2: the same rounds with the engine as the signed wasm module in the `sync.` slot: the policy (PC check, consent,
/// back-off, the pick) is the compiled-in code, the data part is the module's steps over the REAL `pclink.call` (pinned TLS to
/// the share server) and `syncfs.*` (the phone's two roots).
#[cfg(feature = "wasm")]
mod wasm_engine {
    use super::*;
    use battalion_host::armory::devicekey::DeviceKey;
    use battalion_host::caps::{Dispatch, Events};
    use battalion_host::collsync::module::{self as sync, os_caller, Sync};
    use battalion_host::hostcall::{HostBus, PclinkCap, SyncfsCap};
    use battalion_host::modhost::{install_module, swap_installed, ModuleFiles};
    use battalion_host::modules::{ModuleSettings, Slot};

    fn sync_wasm() -> Vec<u8> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/sync");
        let root = crate::test_dir::TestDir::new("bos-sync-wasm-build");
        let dir = root.join("v1");
        let ok = std::process::Command::new("cargo").current_dir(&src).env("CARGO_TARGET_DIR", &dir).args(["build", "--release", "--target", "wasm32-unknown-unknown", "--quiet"]).status().unwrap().success();
        assert!(ok, "the sync module builds");
        std::fs::read(dir.join("wasm32-unknown-unknown/release/bos_module_sync.wasm")).unwrap()
    }

    fn wasm_slot(w: &World) -> (Arc<Slot>, Arc<Dispatch>) {
        let settings = ModuleSettings { state_write_ms: 0, ..ModuleSettings::default() };
        let bus = HostBus::with_settings(&w.phone, settings.clone());
        let dispatch = Arc::new(Dispatch::new(vec![Arc::new(PclinkCap::new(w.phone.clone())), Arc::new(SyncfsCap::new(w.phone.clone()))], Events::new(4)));
        bus.bind(&dispatch);
        let slot = Slot::new(sync::PREFIX, Some(sync::PERMISSION), Arc::new(Sync::new("1.0.0", &w.phone)), settings).unwrap();
        slot.set_adapter(sync::adapter(&w.phone));
        slot.set_host(bus.clone());
        bus.grant("sync", &["syncfs".into(), "pclink".into()]).unwrap();
        let key = DeviceKey::generate().unwrap();
        let bytes = sync_wasm();
        let manifest = r#"{"id":"sync","version":"1.1.0","category":"sync","prefix":"sync.","provides":[{"api":"bos.sync","version":"1.0.0"}],"permissions":["syncfs","pclink"],"runtime":"wasm","entry":"module.wasm"}"#;
        let files = ModuleFiles { manifest_json: manifest.into(), minisig: key.sign(&bytes, "t"), wasm: bytes, pq: None };
        install_module(&w.phone, &key.public_line(), &files).unwrap();
        assert_eq!(swap_installed(&w.phone, &[slot.clone()], &key.public_line(), "sync", "1.1.0").unwrap(), "1.1.0");
        (slot, dispatch)
    }

    fn now_round(slot: &Slot) -> Value {
        slot.call(&os_caller(), "sync.now", &json!({ "slug": "events" })).unwrap()[0].clone()
    }

    #[test]
    fn rounds_conflicts_and_a_pick_through_the_wasm_engine() {
        let w = world();
        w.grant();
        let (slot, _dispatch) = wasm_slot(&w);
        let r = now_round(&slot);
        assert_eq!((r["state"].as_str(), r["pulled"].as_u64()), (Some(state::SYNCED), Some(2)), "{r}");
        assert_eq!(title(&w.phone_records, "e1").as_deref(), Some("dentist"));

        // a conflict: both sides kept, nothing overwritten
        write(&w.phone_records, "e1", "phone side");
        write(&w.pc_records, "e1", "pc side");
        write(&w.phone_records, "p1", "from phone");
        let r = now_round(&slot);
        assert_eq!((r["conflicts"].clone(), r["pushed"].as_u64()), (json!(["e1"]), Some(1)), "{r}");
        assert_eq!(title(&w.pc_records, "p1").as_deref(), Some("from phone"));
        assert_eq!(title(&w.pc_records, "e1").as_deref(), Some("pc side"));
        let (_, waiting) = w.pc("POST", "/v1/collections/events/resolve", &json!({"id": "e1", "rev": "9-0000000000000000"}));
        assert_eq!(waiting["state"], "waiting", "the module handed the phone's side to the PC");

        // the pick (a call the module does not serve: the compiled-in code), then the module's round pushes it and closes the PC's
        assert_eq!(slot.call(&os_caller(), "sync.resolve", &json!({"peer": w.dev, "slug": "events", "id": "e1", "pick": "other"})).unwrap(), json!({"copy": null}));
        let r = now_round(&slot);
        assert_eq!((r["conflicts"].clone(), r["pushed"].as_u64()), (json!([]), Some(1)), "{r}");
        assert_eq!(title(&w.phone_records, "e1").as_deref(), Some("pc side"));
        let (_, closed) = w.pc("POST", "/v1/collections/events/resolve", &json!({"id": "e1", "rev": "9-0000000000000000"}));
        assert_eq!(closed["state"], "not-in-conflict", "the module's finish resolved the pick on the PC");

        // a delete on the phone reaches the PC (a tombstone: the module removes through syncfs.remove on the next pull too)
        std::fs::remove_file(w.phone_records.join("e2.json")).unwrap();
        now_round(&slot);
        assert!(!w.pc_records.join("e2.json").exists());
        std::fs::remove_file(w.pc_records.join("p1.json")).unwrap();
        let r = now_round(&slot);
        assert_eq!(r["state"], state::SYNCED, "{r}");
        assert!(!w.phone_records.join("p1.json").exists(), "the PC's delete removed the phone's file through syncfs.remove");
        assert_eq!(slot.version(), "1.1.0", "no rollback: the module never failed");
    }
}
