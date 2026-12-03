// SPDX-License-Identifier: MPL-2.0
//! Threat-model rows with code in the manager binary (design `CLOUD-MANAGER.md` section 10; CM-SEC3):
//!
//! - **T11** a bad manager release: only a release signed by the pinned release key, named as the manager, and
//!   approved by a device starts a takeover; a forged or stale watchdog touches nothing; a commit is final.
//! - **CM-SEC4 M2** downgrade: a correctly signed release older than the running manager is refused unless the args
//!   approve a downgrade, and that approval changes the plan the device signs.
//! - **T12** the bootstrap token: no command-line option can carry it, and it never reaches the state volume or a log.
//! - **T14** DoS on the API: a body over the limit is refused after at most `max + 1` bytes, a lying length at once;
//!   a client that stalls or drips its body is cut off by the socket read timeout and the request deadline (CM-SEC4 M1).
//!
//! The takeover runs on the in-memory `Fake` of `takeover::tests`; nothing here touches Docker.

use crate::manager::Manager;
use crate::release::{manifest_json, MANAGER_ID};
use crate::takeover::tests::Fake;
use crate::takeover::{self, CView, CloneSpec, Ctx, Phase, SelfRuntime};
use battalion_host::armory::devicekey::DeviceKey;
use battalion_services_api::command::CommandRequest;
use battalion_services_api::{Authorizer, Principal, Proof, Refusal};
use serde_json::json;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

const NAME: &str = "battalion-cloud-manager";
const OLD: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000000";

fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

/// The fake behind an `Arc`, so a test can look at the containers after the manager used it.
struct Shared(Arc<Fake>);

impl SelfRuntime for Shared {
    fn inspect(&self, k: &str) -> Result<Option<CView>, String> {
        self.0.inspect(k)
    }
    fn resolve_image(&self, r: &str, d: &str) -> Result<String, String> {
        self.0.resolve_image(r, d)
    }
    fn clone_container(&self, src: &str, s: &CloneSpec) -> Result<String, String> {
        self.0.clone_container(src, s)
    }
    fn start(&self, id: &str) -> Result<(), String> {
        self.0.start(id)
    }
    fn remove(&self, id: &str) -> Result<(), String> {
        self.0.remove(id)
    }
    fn rename(&self, id: &str, name: &str) -> Result<(), String> {
        self.0.rename(id, name)
    }
    fn set_restart(&self, id: &str, p: &str) -> Result<(), String> {
        self.0.set_restart(id, p)
    }
    fn ping(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The serving manager's own container, and the one release image the registry has.
fn fake() -> Arc<Fake> {
    let f = Fake { images: vec![digest('b')], ..Default::default() };
    f.c.lock().unwrap().insert(
        "id-old".into(),
        CView { id: "id-old".into(), name: NAME.into(), image: OLD.into(), running: true, status: "running".into(), restart: "unless-stopped".into(), cmd: vec!["serve".into()] },
    );
    Arc::new(f)
}

fn names(f: &Fake) -> Vec<String> {
    f.c.lock().unwrap().values().map(|c| c.name.clone()).collect()
}

fn settings() -> takeover::Settings {
    takeover::Settings { window_ms: 60_000, lock_ms: 1_000, poll_ms: 5 }
}

/// A device approval stand-in: the signature path itself is `DeviceSigned`'s and has its own threat tests.
struct Approved;
impl Authorizer for Approved {
    fn authorize(&self, _: &CommandRequest, _: &Proof, _: Option<&str>) -> Result<Principal, Refusal> {
        Ok(Principal::Local)
    }
}

fn manager_with(dir: &Path, f: &Arc<Fake>, release_key: Option<String>) -> Manager {
    let u = crate::manager::Updater {
        root: dir.to_path_buf(),
        name: NAME.into(),
        state_arg: "/state".into(),
        rt: Box::new(Shared(f.clone())),
        settings: settings(),
        release_key,
        pending: Mutex::new(None),
    };
    crate::manager::tests::manager(dir).with_updater(u)
}

fn update_req_down(manifest: &str, minisig: &str) -> CommandRequest {
    CommandRequest { op: "manager.update".into(), subject: String::new(), args: json!({"manifest": manifest, "minisig": minisig, "downgrade": true}), plan_sha256: None, proof: Proof::None }
}

fn update_req(manifest: &str, minisig: &str) -> CommandRequest {
    CommandRequest { op: "manager.update".into(), subject: String::new(), args: json!({"manifest": manifest, "minisig": minisig}), plan_sha256: None, proof: Proof::None }
}

fn sign(k: &DeviceKey, text: &str) -> String {
    k.sign_with(text.as_bytes(), "manager release", "signature from minisign secret key")
}

fn release_text(version: &str) -> String {
    manifest_json(version, "ghcr.io/example/bos-cloud-manager", &digest('b'), "linux/amd64")
}

// ---- T11 ----

#[test]
fn t11_without_a_device_approval_no_release_starts_a_takeover() {
    let dir = tempfile::tempdir().unwrap();
    let (k, f) = (DeviceKey::generate().unwrap(), fake());
    let m = manager_with(dir.path(), &f, Some(k.public_line()));
    let text = release_text("0.2.0");
    // A correctly signed release, but no device signature over it (`manager.update` is a signed op: a session is not
    // enough either).
    assert_eq!(m.handle(&update_req(&text, &sign(&k, &text))).refusal(), Some(Refusal::SignatureRequired));
    assert_eq!(names(&f), vec![NAME.to_string()]);
    assert!(m.handover().is_none());
}

#[test]
fn t11_only_a_release_signed_by_the_pinned_key_and_named_as_the_manager_starts_a_takeover() {
    let dir = tempfile::tempdir().unwrap();
    let (k, other, f) = (DeviceKey::generate().unwrap(), DeviceKey::generate().unwrap(), fake());
    let text = release_text("0.2.0");

    // No release key pinned: self-update is off, whoever signed.
    let m = manager_with(dir.path(), &f, None).with_authorizer(Arc::new(Approved));
    assert_eq!(m.handle(&update_req(&text, &sign(&k, &text))).refusal(), Some(Refusal::ManifestSignature));

    let m = manager_with(dir.path(), &f, Some(k.public_line())).with_authorizer(Arc::new(Approved));
    // Signed by another key; no signature at all; a signature over other bytes.
    assert_eq!(m.handle(&update_req(&text, &sign(&other, &text))).refusal(), Some(Refusal::ManifestSignature));
    assert_eq!(m.handle(&update_req(&text, "")).refusal(), Some(Refusal::ManifestSignature));
    let tampered = text.replace(&digest('b'), &digest('c'));
    assert_eq!(m.handle(&update_req(&tampered, &sign(&k, &text))).refusal(), Some(Refusal::ManifestSignature));
    // Signed by the release key, but a service's manifest, not the manager's.
    let service = text.replace(MANAGER_ID, "starbase");
    assert_eq!(m.handle(&update_req(&service, &sign(&k, &service))).refusal(), Some(Refusal::ManifestInvalid));
    // A signed release whose image the registry does not have under that digest: refused, nothing made.
    let missing = text.replace(&digest('b'), &digest('d'));
    assert_eq!(m.handle(&update_req(&missing, &sign(&k, &missing))).refusal(), Some(Refusal::DigestMismatch));
    assert_eq!(names(&f), vec![NAME.to_string()], "no refused release made a container");
    assert!(m.handover().is_none());

    // The real thing: the takeover starts, and a second one while it is open is busy.
    let r = m.handle(&update_req(&text, &sign(&k, &text)));
    assert!(r.ok, "{r:?}");
    assert!(m.handover().is_some());
    assert_eq!(names(&f).len(), 3, "{:?}", names(&f));
    assert_eq!(m.handle(&update_req(&text, &sign(&k, &text))).refusal(), Some(Refusal::Busy));
}

fn ctx<'a>(dir: &Path, f: &'a Fake) -> Ctx<'a> {
    Ctx { root: dir.to_path_buf(), name: NAME.into(), rt: f, settings: settings() }
}

fn release() -> takeover::Release {
    takeover::Release { version: "0.2.0".into(), reference: "ghcr.io/example/bos-cloud-manager".into(), digest: digest('b'), manifest_sha256: "ab".repeat(32) }
}

#[test]
fn t11_a_watchdog_or_rollback_for_another_takeover_touches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let f = fake();
    let c = ctx(dir.path(), &f);
    let r = takeover::prepare(&c, &release(), "/state").unwrap();
    let before = names(&f);
    // A watchdog started by hand (or left from an older takeover) with a tx that is not the open one.
    takeover::watch(&c, "forged-tx").unwrap();
    takeover::rollback(&c, "forged-tx", "abuse").unwrap();
    assert_eq!(c.read().unwrap().unwrap().phase, Phase::Prepared);
    assert_eq!(names(&f), before);
    // `next` waiting under another tx never takes the serving lock.
    assert!(matches!(takeover::await_release(&c, "forged-tx").unwrap(), takeover::Wait::Abandon(_)));
    assert!(takeover::commit(&c, "forged-tx").is_err());
    assert_eq!(c.read().unwrap().unwrap().tx, r.tx);
}

#[test]
fn t11_a_committed_takeover_is_final_and_a_late_rollback_does_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let f = fake();
    let c = ctx(dir.path(), &f);
    let r = takeover::prepare(&c, &release(), "/state").unwrap();
    assert!(takeover::release(&c, &r.tx).unwrap());
    takeover::commit(&c, &r.tx).unwrap();
    // The watchdog wakes late (or is restarted) and tries to roll back.
    takeover::rollback(&c, &r.tx, "late").unwrap();
    takeover::watch(&c, &r.tx).unwrap();
    assert_eq!(c.read().unwrap().unwrap().phase, Phase::Committed);
    let me = f.by_name(NAME).unwrap();
    assert_eq!((me.image.as_str(), me.running), (digest('b').as_str(), true), "the new manager keeps the name");
    // A release for a settled takeover changes nothing either.
    assert!(!takeover::release(&c, &r.tx).unwrap());
}

#[test]
fn t11_the_new_manager_gets_no_crash_controls_and_cannot_re_pin_keys() {
    assert!(takeover::CRASH_ENV.contains(&"BATTALION_KILL_AT") && takeover::CRASH_ENV.contains(&"BATTALION_HANG_AT"));
    let old: Vec<String> = ["serve", "--config", "/c.json", "--new-control-key", "--new-pair-code", "--takeover-tx", "x"].iter().map(|s| s.to_string()).collect();
    let next = takeover::next_cmd(&old, "t1");
    assert!(!next.iter().any(|a| a == "--new-control-key" || a == "--new-pair-code"), "{next:?}");
    assert_eq!(next.iter().filter(|a| *a == "--takeover-tx").count(), 1);
}

// ---- T12 ----

#[test]
fn t12_no_command_line_option_can_carry_the_bootstrap_token() {
    assert!(!crate::SERVE_OPTS.iter().any(|o| o.contains("token") || o.contains("bootstrap")), "{:?}", crate::SERVE_OPTS);
    let raw: Vec<String> = ["--bootstrap-token", "tok-secret"].iter().map(|s| s.to_string()).collect();
    let e = crate::Args::parse(&raw, crate::SERVE_FLAGS).and_then(|a| a.check(crate::SERVE_OPTS)).err().unwrap();
    assert!(e.contains("unknown option") && !e.contains("tok-secret"), "{e}");
}

#[test]
fn t12_the_bootstrap_token_never_reaches_the_state_volume_or_a_debug_print() {
    let dir = tempfile::tempdir().unwrap();
    let text = r#"{"schema":1,"apiUrl":"https://api.example.test","serverId":"srv-1","bootstrapToken":"tok-very-secret-123"}"#;
    let cfg = crate::config::merge(crate::config::parse(text.as_bytes()).unwrap(), &crate::config::Flags::default());
    assert!(!format!("{cfg:?}").contains("tok-very-secret-123"));
    let s = crate::state::StateDir::open(dir.path()).unwrap();
    s.set_dial_home(cfg.api_url.as_deref(), cfg.server_id.as_deref()).unwrap();
    let m = crate::manager::tests::manager(dir.path());
    let _ = m.handle(&CommandRequest { op: "hello".into(), subject: String::new(), args: json!(null), plan_sha256: None, proof: Proof::None });
    for e in std::fs::read_dir(dir.path()).unwrap() {
        let p = e.unwrap().path();
        if p.is_file() {
            let body = std::fs::read(&p).unwrap();
            assert!(!String::from_utf8_lossy(&body).contains("tok-very-secret-123"), "{}", p.display());
        }
    }
    drop(cfg);
}

// ---- T14 ----

/// A body that never ends, counting what the server read of it.
struct Endless<'a>(&'a mut usize);
impl Read for Endless<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        buf.fill(b' ');
        *self.0 += buf.len();
        Ok(buf.len())
    }
}

#[test]
fn t14_an_oversized_body_is_refused_after_at_most_the_limit() {
    use tiny_http::Method;
    let dir = tempfile::tempdir().unwrap();
    let m = crate::manager::tests::manager(dir.path());
    let max = 4096;
    // No length sent, an endless body: read stops one byte past the limit.
    let mut n = 0;
    let (s, r) = crate::http::route(&m, &Method::Post, "/v1/cmd", None, &mut Endless(&mut n), max);
    assert_eq!((s, r.refusal()), (400, Some(Refusal::BadRequest)));
    assert!(n <= max + 1 + 8192, "read {n} bytes for a {max}-byte limit");
    // A length over the limit: refused before a byte is read.
    let mut n = 0;
    let (s, _) = crate::http::route(&m, &Method::Post, "/v1/cmd", Some(max + 1), &mut Endless(&mut n), max);
    assert_eq!((s, n), (400, 0));
}

// ---- T14 / CM-SEC4 M1: a stalled or dripping body must not freeze the manager ----

/// A real loopback server with short limits; the accept loop runs on its own thread.
fn served(dir: &Path, io: std::time::Duration, deadline: std::time::Duration) -> (std::net::SocketAddr, Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>) {
    use std::sync::atomic::AtomicBool;
    let m = crate::manager::tests::manager(dir);
    let server = crate::http::bind("127.0.0.1:0".parse().unwrap(), io).unwrap();
    let addr = server.server_addr().to_ip().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let limits = crate::http::Limits { max_body_bytes: 4096, deadline };
    let t = std::thread::spawn(move || crate::http::serve(&server, &m, limits, std::time::Duration::from_millis(20), &s2));
    (addr, stop, t)
}

/// Start a POST that promises 100 bytes and sends 10.
fn stalled_post(addr: std::net::SocketAddr) -> std::net::TcpStream {
    use std::io::Write;
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(s, "POST /v1/cmd HTTP/1.1\r\nHost: x\r\nContent-Length: 100\r\n\r\n{{\"op\":\"st").unwrap();
    s
}

fn status_of(s: &mut std::net::TcpStream) -> String {
    s.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let mut raw = Vec::new();
    let _ = s.read_to_end(&mut raw);
    String::from_utf8_lossy(&raw).split_whitespace().nth(1).unwrap_or("").to_string()
}

#[test]
fn t14_a_client_that_stalls_mid_body_does_not_freeze_the_manager() {
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let (addr, stop, t) = served(dir.path(), Duration::from_millis(300), Duration::from_secs(30));
    let mut stalled = stalled_post(addr);
    // Let the loop pick the stalled request up first.
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    let hello = crate::http::probe_hello(addr, Duration::from_secs(10));
    assert!(hello.is_ok(), "{hello:?}");
    assert!(started.elapsed() < Duration::from_secs(5), "hello waited {:?} behind a stalled body", started.elapsed());
    // The stalled client was cut off with 408 (or its socket closed), never served.
    let st = status_of(&mut stalled);
    assert!(st == "408" || st.is_empty(), "stalled client got {st:?}");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    t.join().unwrap();
}

#[test]
fn t14_a_client_that_drips_the_body_under_the_read_timeout_is_cut_off_at_the_deadline() {
    use std::io::Write;
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    // Read timeout 1 s, but the whole body must arrive within 700 ms.
    let (addr, stop, t) = served(dir.path(), Duration::from_secs(1), Duration::from_millis(700));
    let mut drip = stalled_post(addr);
    let dripper = {
        let mut d = drip.try_clone().unwrap();
        std::thread::spawn(move || {
            // One byte every 200 ms: each read succeeds well inside the read timeout.
            for _ in 0..40 {
                std::thread::sleep(Duration::from_millis(200));
                if d.write_all(b" ").is_err() {
                    break;
                }
            }
        })
    };
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    let hello = crate::http::probe_hello(addr, Duration::from_secs(10));
    assert!(hello.is_ok(), "{hello:?}");
    assert!(started.elapsed() < Duration::from_secs(4), "hello waited {:?} behind a dripping body", started.elapsed());
    let st = status_of(&mut drip);
    assert!(st == "408" || st.is_empty(), "dripping client got {st:?}");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    t.join().unwrap();
    dripper.join().unwrap();
}

// ---- CM-SEC4 M2 ----

#[test]
fn m2_an_older_signed_manager_release_is_refused_unless_a_downgrade_is_approved() {
    let dir = tempfile::tempdir().unwrap();
    let (k, f) = (DeviceKey::generate().unwrap(), fake());
    let m = manager_with(dir.path(), &f, Some(k.public_line())).with_authorizer(Arc::new(Approved));
    // One patch below the running manager.
    let running = battalion_app_api::Version::parse(crate::manager::VERSION).unwrap();
    assert!(running.parts != [0, 0, 0], "the test needs a version to go below");
    let below = if running.parts[2] > 0 {
        format!("{}.{}.{}", running.parts[0], running.parts[1], running.parts[2] - 1)
    } else if running.parts[1] > 0 {
        format!("{}.{}.99", running.parts[0], running.parts[1] - 1)
    } else {
        format!("{}.99.99", running.parts[0] - 1)
    };
    let text = release_text(&below);
    let sig = sign(&k, &text);
    assert_eq!(m.handle(&update_req(&text, &sig)).refusal(), Some(Refusal::Downgrade));
    assert!(m.handover().is_none());
    assert_eq!(names(&f), vec![NAME.to_string()], "a refused downgrade made no container");

    // The approval is part of the signed plan: the same release with and without it hashes differently.
    let plain = crate::release::UpdateArgs { manifest: text.clone(), minisig: sig.clone(), downgrade: false };
    let down = crate::release::UpdateArgs { downgrade: true, ..plain.clone() };
    assert_ne!(plain.plan_sha256(), down.plan_sha256());
    assert_eq!(plain.plan_sha256(), battalion_services_api::sha256_hex(text.as_bytes()), "an upgrade's plan is unchanged");

    let r = m.handle(&update_req_down(&text, &sig));
    assert!(r.ok, "{r:?}");
    assert!(m.handover().is_some());
}
