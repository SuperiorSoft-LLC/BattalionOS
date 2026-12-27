// SPDX-License-Identifier: MPL-2.0
//! SERVER-KIT-1: "Add a server" through the shell's own command (`os_server_setup`) on a temporary home: which kit is taken, what is
//! refused before anything reaches a server, and that neither the password nor the pairing link is ever in an answer. The SSH side is
//! tested in battalion-server-setup; `a_real_server` runs the whole way against packaging/server/kit-proof.sh.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use base64::Engine;
use battalion_desktop::server_setup::{by_hand, Desk};
use battalion_host::armory::osupdate::OsFeed;
use battalion_host::peerupdate::OsPackages;
use battalion_host::shell::{access, CoreParts, Pick, ShellApi, ShellCore, ShellCtx, ShellError, ShellHooks};
use battalion_host::{Paths, Principal, Transport};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DOMAIN: &str = "os.example.com";
const FINGERPRINT: &str = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// A throwaway minisign key.
struct Key(ed25519_dalek::SigningKey);
impl Key {
    fn new(seed: u8) -> Key {
        Key(ed25519_dalek::SigningKey::from_bytes(&[seed; 32]))
    }
    fn public(&self) -> String {
        let mut b = b"Ed".to_vec();
        b.extend([9u8; 8]);
        b.extend(self.0.verifying_key().to_bytes());
        b64(format!("untrusted comment: test\n{}\n", b64(&b)).as_bytes())
    }
    fn sign(&self, data: &[u8]) -> String {
        use blake2::Digest;
        use ed25519_dalek::Signer;
        let sig = self.0.sign(&blake2::Blake2b512::digest(data)).to_bytes();
        let mut bin = b"ED".to_vec();
        bin.extend([9u8; 8]);
        bin.extend(sig);
        let global = self.0.sign(&[&sig[..], b"t"].concat()).to_bytes();
        b64(format!("untrusted comment: test\n{}\ntrusted comment: t\n{}\n", b64(&bin), b64(&global)).as_bytes())
    }
}

fn kit(version: &str) -> Vec<u8> {
    let mut files: Vec<(String, &str)> = vec![("VERSION".into(), version), ("PLATFORM".into(), "linux-x86_64-server"), ("bin/bos-server".into(), "x"), ("ui/index.html".into(), "x"), ("install.sh".into(), "x")];
    for a in battalion_host::serverkit::apps() {
        files.push((format!("bundled/{a}-1.0.0-linux-x86_64.bosapp"), "x"));
        files.push((format!("bundled/{a}-1.0.0-linux-x86_64.bosapp.minisig"), "x"));
    }
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    for (n, t) in &files {
        let mut h = tar::Header::new_gnu();
        h.set_size(t.len() as u64);
        h.set_mode(0o644);
        tar.append_data(&mut h, format!("./{n}"), t.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

struct Hooks {
    desk: Arc<Desk>,
    os: OsPackages,
    folder: PathBuf,
}
impl ShellHooks for Hooks {
    fn server_setup(&self, api: &ShellApi, ctx: &ShellCtx, args: &mut Value) -> Result<Value, ShellError> {
        self.desk.call(api, ctx, args)
    }
    fn os_packages(&self) -> Option<OsPackages> {
        Some(self.os.clone())
    }
    fn pick(&self, _label: &str, _what: &Pick) -> Result<Option<String>, ShellError> {
        Ok(Some(self.folder.display().to_string()))
    }
}

struct World {
    root: PathBuf,
    _tmp: tempfile::TempDir,
    api: Arc<ShellApi>,
}

impl World {
    fn new(pubkey: String, setup: Value) -> World {
        let tmp = tempfile::tempdir().unwrap();
        World::at_home(tmp.path().to_path_buf(), tmp, pubkey, setup)
    }
    fn at_home(root: PathBuf, tmp: tempfile::TempDir, pubkey: String, setup: Value) -> World {
        let paths = Paths::new(root.join("os"));
        paths.ensure().unwrap();
        test_home::pin_files_root(&paths.os_json(), &root.join("owner-files"));
        let mut doc: Value = serde_json::from_slice(&std::fs::read(paths.os_json()).unwrap()).unwrap();
        doc["serverSetup"] = json!({"kitDir": root.join("carried"), "connectMs": 3000});
        doc["serverSetup"].as_object_mut().unwrap().extend(setup.as_object().unwrap().clone());
        std::fs::write(paths.os_json(), doc.to_string()).unwrap();
        for d in ["carried", "saved"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let sup = battalion_host::Supervisor::new(paths.clone());
        let (who, login, _) = battalion_host::auth::start(&paths);
        let core = ShellCore::new(CoreParts {
            paths: paths.clone(),
            sups: battalion_host::supervisor::Supervisors::new(sup.clone()),
            session: battalion_host::Session::new(who),
            login,
            auth: battalion_host::auth::Providers::shipped(),
            armory: Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0")),
            sup,
            pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
            vault: battalion_host::keyvault::KeyVault::open(&paths),
            cap_dispatch: None,
            net_grants: Arc::new(battalion_host::net::Grants::open(&paths)),
            openwith: battalion_host::modules::openwith_slot(&paths),
            catalog: battalion_host::modules::openwith_slot(&paths),
        });
        let feed = OsFeed { url: file_url(&root.join("latest.json")), pubkey, platform: "windows-x86_64".into() };
        let os = OsPackages { version: "0.2.0".into(), feed, prerelease_list: None, apply: None, how: "self" };
        let hooks = Hooks { desk: Arc::default(), os, folder: root.join("saved") };
        World { api: ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(hooks)), root, _tmp: tmp }
    }
    fn at(&self, f: &str) -> PathBuf {
        self.root.join(f)
    }
    /// In the update source of this computer.
    fn publish(&self, version: &str, signer: &Key) {
        let bytes = kit(version);
        std::fs::write(self.at("kit.tar.gz"), &bytes).unwrap();
        let entry = json!({"url": file_url(&self.at("kit.tar.gz")), "signature": signer.sign(&bytes), "sha256": battalion_host::peerupdate::sha256_file(&self.at("kit.tar.gz")).unwrap(), "size": bytes.len()});
        std::fs::write(self.at("latest.json"), json!({"version": version, "notes": "", "platforms": {"linux-x86_64-server": entry}}).to_string()).unwrap();
    }
    /// Beside the program.
    fn carry(&self, version: &str, signer: &Key) {
        let bytes = kit(version);
        std::fs::write(self.at(&format!("carried/bos-server-{version}-linux-x86_64.tar.gz")), &bytes).unwrap();
        std::fs::write(self.at("carried/kit.json"), json!({"version": version, "sigs": {"signature": signer.sign(&bytes)}}).to_string()).unwrap();
    }
    fn call_from(&self, transport: Transport, args: Value) -> Result<Value, ShellError> {
        self.api.call(&ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport }, "os_server_setup", args)
    }
    fn call(&self, args: Value) -> Result<Value, ShellError> {
        self.call_from(Transport::Local, args)
    }
    fn code(&self, args: Value) -> String {
        self.call(args).unwrap_err().code
    }
    fn job(&self) -> Value {
        self.call(json!({"step": "state"})).unwrap()["job"].clone()
    }
    fn ended(&self, within: Duration) -> Value {
        let end = Instant::now() + within;
        loop {
            let j = self.job();
            if j["running"] == false {
                return j;
            }
            assert!(Instant::now() < end, "still running: {j}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn unlocked(self) -> World {
        self.api.core.vault.create("correct horse battery").unwrap();
        self
    }
}

/// A port of this computer nothing listens on.
fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn start(port: u16) -> Value {
    json!({"step": "start", "address": "127.0.0.1", "port": port, "user": "root", "fingerprint": FINGERPRINT, "domain": DOMAIN, "signIn": "password", "password": "hunter2-secret"})
}

#[test]
fn the_newest_kit_is_taken_from_the_source_or_from_beside_the_program() {
    let k = Key::new(7);
    let w = World::new(k.public(), json!({}));
    let kit_now = || w.call(json!({"step": "state", "check": true})).unwrap();
    let none = kit_now();
    assert_eq!(none["kit"], Value::Null);
    assert!(none["note"].as_str().unwrap().starts_with("There is no server kit for BattalionOS 0.2.0 yet"), "{none}");
    let size = |f: &str| std::fs::metadata(w.at(f)).unwrap().len();
    w.carry("0.3.0", &k);
    let carried = json!({"version": "0.3.0", "here": true, "size": size("carried/bos-server-0.3.0-linux-x86_64.tar.gz"), "olderThan": null});
    assert_eq!(kit_now()["kit"], carried);
    w.publish("0.3.1", &k);
    assert_eq!(kit_now()["kit"], json!({"version": "0.3.1", "here": false, "size": size("kit.tar.gz"), "olderThan": null}));
    w.publish("0.2.9", &k);
    assert_eq!(kit_now()["kit"], carried);
    // Looking downloads nothing.
    assert!(!w.at("os/server-kit").exists());
}

/// SERVER-KIT-2: an update source that is behind this computer, and one whose newest BattalionOS came without a kit.
#[test]
fn an_older_or_missing_kit_is_said() {
    let k = Key::new(7);
    let w = World::new(k.public(), json!({}));
    let kit_now = || w.call(json!({"step": "state", "check": true})).unwrap();
    w.publish("0.1.9", &k);
    assert_eq!((&kit_now()["kit"]["version"], &kit_now()["kit"]["olderThan"]), (&json!("0.1.9"), &json!("0.2.0")));
    std::fs::write(w.at("latest.json"), json!({"version": "0.3.0", "platforms": {"windows-x86_64": {"url": "x.msi", "signature": "s"}}}).to_string()).unwrap();
    let s = kit_now();
    assert_eq!(s["kit"], Value::Null);
    let note = s["note"].as_str().unwrap();
    assert!(note.contains("no server kit for BattalionOS 0.2.0") && note.contains("install the newest one"), "{note}");
}

/// SERVER-KIT-2: signed by the right key, but not the file the source names.
#[test]
fn a_kit_with_another_checksum_than_its_source_says_is_not_kept() {
    let k = Key::new(7);
    let w = World::new(k.public(), json!({}));
    w.publish("0.3.1", &k);
    let mut feed: Value = serde_json::from_slice(&std::fs::read(w.at("latest.json")).unwrap()).unwrap();
    feed["platforms"]["linux-x86_64-server"]["sha256"] = json!("0".repeat(64));
    std::fs::write(w.at("latest.json"), feed.to_string()).unwrap();
    w.call(json!({"step": "save"})).unwrap();
    let j = w.ended(Duration::from_secs(20));
    assert!(j["error"]["text"].as_str().unwrap().contains("SHA-256 differs"), "{j}");
    assert_eq!(std::fs::read_dir(w.at("os/server-kit")).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(w.at("saved")).unwrap().count(), 0);
}

#[test]
fn a_kit_by_another_key_is_never_sent_or_saved() {
    let w = World::new(Key::new(7).public(), json!({})).unlocked();
    for source in [true, false] {
        if source { w.publish("0.3.1", &Key::new(8)) } else { w.carry("0.3.2", &Key::new(8)) }
        for args in [start(closed_port()), json!({"step": "save"})] {
            w.call(args).unwrap();
            let j = w.ended(Duration::from_secs(20));
            assert_eq!((&j["error"]["code"], &j["step"]), (&json!("kit"), &json!("kit")), "{j}");
        }
    }
    assert_eq!(std::fs::read_dir(w.at("saved")).unwrap().count(), 0);
}

#[test]
fn a_kit_is_saved_with_the_line_that_checks_it_first() {
    let k = Key::new(7);
    let w = World::new(k.public(), json!({}));
    w.publish("0.3.1", &k);
    w.call(json!({"step": "save", "domain": DOMAIN})).unwrap();
    let s = w.ended(Duration::from_secs(20))["saved"].clone();
    let name = "bos-server-0.3.1-linux-x86_64.tar.gz";
    assert_eq!(s["file"], name);
    assert_eq!(std::fs::read(w.at("saved").join(name)).unwrap(), std::fs::read(w.at("kit.tar.gz")).unwrap());
    assert!(w.at("saved/kit.json").is_file());
    let sha = battalion_host::peerupdate::sha256_file(&w.at("kit.tar.gz")).unwrap();
    let line = s["command"].as_str().unwrap();
    assert!(line.starts_with(&format!("echo '{sha}  {name}' | sha256sum -c - && ")), "{line}");
    assert!(line.ends_with(&format!("--sha256 {sha} --domain {DOMAIN}")), "{line}");
    // What is no name never gets into a command.
    assert!(by_hand(name, &sha, "x; reboot").ends_with("--domain <the server's name>"));
}

#[test]
fn what_is_missing_is_said_before_anything_starts() {
    let w = World::new(Key::new(7).public(), json!({}));
    assert_eq!(w.call_from(Transport::Remote, json!({"step": "state"})).unwrap_err().code, "denied");
    assert_eq!(w.code(start(22)), "no_vault");
    let w = w.unlocked();
    for (field, bad) in [("address", json!("a b")), ("address", json!("-oProxyCommand=x")), ("port", json!(0)), ("user", json!("")), ("user", json!("-x")), ("domain", json!("10.0.0.1")), ("domain", json!("a;b.com")), ("fingerprint", json!("")), ("signIn", json!("file")), ("password", json!(""))] {
        let mut a = start(22);
        a[field] = bad.clone();
        assert_eq!(w.code(a), "bad_args", "{field} {bad}");
    }
    w.api.core.vault.lock();
    assert_eq!(w.code(start(22)), "locked");
    assert_eq!(w.call(json!({"step": "state"})).unwrap()["job"], Value::Null);
}

#[test]
fn a_server_that_does_not_answer_is_said_and_the_password_is_in_no_answer() {
    let k = Key::new(7);
    let w = World::new(k.public(), json!({})).unlocked();
    w.publish("0.3.1", &k);
    w.call(start(closed_port())).unwrap();
    let mut all = String::new();
    let j = w.ended(Duration::from_secs(20));
    all.push_str(&w.call(json!({"step": "state", "check": true})).unwrap().to_string());
    assert_eq!(j["error"]["code"], "connection", "{j}");
    assert_eq!((j["canPair"].as_bool(), j["peer"].is_null()), (Some(false), true));
    assert!(!all.contains("hunter2"), "{all}");
    assert_eq!(w.code(json!({"step": "pair"})), "bad_args");
    // Its own key for servers is there to be copied, and is made once.
    let key = w.call(json!({"step": "state"})).unwrap()["key"].clone();
    assert!(key.as_str().unwrap().starts_with("ssh-ed25519 "));
    assert_eq!(w.call(json!({"step": "state"})).unwrap()["key"], key);
    // The kit of the last time is used again; an older one goes.
    w.publish("0.3.2", &k);
    w.call(start(closed_port())).unwrap();
    w.ended(Duration::from_secs(20));
    let kept: Vec<_> = std::fs::read_dir(w.at("os/server-kit")).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(kept, ["bos-server-0.3.2-linux-x86_64.tar.gz"]);
}

/// SERVER-KIT-2: the kit packaging/server/release-kit.ps1 made and publish-kit.mjs put in a local source, found and taken by "Add a
/// server" as on a person's own computer: the source is linked, its signature and checksum count, nothing else is asked.
/// KIT_REPO: the local source; KIT_CONF: the tauri.conf.json the kit was made from; KIT_OS: the version of this computer.
#[test]
#[ignore = "needs a kit made by packaging/server/release-kit.ps1"]
fn a_released_kit_is_found_in_a_linked_source() {
    let var = |n: &str| std::env::var(n).expect(n);
    let conf: Value = serde_json::from_slice(&std::fs::read(var("KIT_CONF")).unwrap()).unwrap();
    let w = World::new(conf["plugins"]["updater"]["pubkey"].as_str().unwrap().into(), json!({}));
    w.api.core.armory.link_local_repo("Dev", Path::new(&var("KIT_REPO"))).unwrap();
    let s = w.call(json!({"step": "state", "check": true})).unwrap();
    println!("{}", json!({"kit": s["kit"], "note": s["note"]}));
    assert_eq!((&s["kit"]["version"], &s["kit"]["here"]), (&json!(var("KIT_OS")), &json!(false)), "{s}");
    assert!(!w.at("os/server-kit").exists(), "looking must not download");
    w.call(json!({"step": "save", "domain": DOMAIN})).unwrap();
    let j = w.ended(Duration::from_secs(120));
    assert_eq!(j["error"], Value::Null, "{j}");
    let saved = w.at("saved").join(j["saved"]["file"].as_str().unwrap());
    assert_eq!(std::fs::metadata(&saved).unwrap().len(), s["kit"]["size"].as_u64().unwrap());
    println!("{}", j["saved"]["command"]);
}

/// The whole way, against the empty server of packaging/server/kit-proof.sh, from inside its network (the desktop must reach
/// https://os.test). KIT_PROOF: its folder, with the throwaway key's public half as `pubkey`. BattalionOS trusts the public authorities
/// only, so for the pairing this is built from a scratch copy whose battalion-host/src/tls.rs also trusts the test authority's root.
#[test]
#[ignore = "needs packaging/server/kit-proof.sh"]
fn a_real_server() {
    let qa = PathBuf::from(std::env::var("KIT_PROOF").expect("KIT_PROOF"));
    let text = |f: &str| std::fs::read_to_string(qa.join(f)).unwrap().trim().to_string();
    // KIT_HOME: an empty folder that keeps this desktop's home, for a BattalionOS that goes on with the pairing (a site over the link).
    let tmp = tempfile::tempdir().unwrap();
    let home = std::env::var("KIT_HOME").map_or(tmp.path().to_path_buf(), PathBuf::from);
    let w = World::at_home(home.clone(), tmp, text("pubkey"), json!({"kitDir": qa.join("kit"), "acmeDirectory": "https://172.31.252.20:14000/dir", "acmeRoot": qa.join("ca/ca.pem"), "connectMs": 15000})).unlocked();
    let key = w.call(json!({"step": "key", "address": "os.test"})).unwrap();
    println!("{key}");
    let args = json!({"step": "start", "address": "os.test", "user": "ann", "fingerprint": key["fingerprint"], "domain": "os.test", "signIn": "password", "password": text("pw")});
    w.call(args).unwrap();
    let (mut step, mut shown) = (Value::Null, 0);
    let end = Instant::now() + Duration::from_secs(1500);
    let j = loop {
        let j = w.job();
        if j["step"] != step {
            step = j["step"].clone();
            println!("== {step}");
        }
        for l in j["lines"].as_array().unwrap().iter().skip(shown) {
            println!("   {l}");
        }
        shown = j["lines"].as_array().unwrap().len();
        if j["running"] == false {
            break j;
        }
        assert!(Instant::now() < end, "too long");
        std::thread::sleep(Duration::from_millis(300));
    };
    assert_eq!(j["error"], Value::Null, "{j}");
    let id = j["peer"]["id"].as_str().unwrap().to_string();
    std::fs::write(home.join("peer-id"), &id).unwrap();
    let online = || w.api.core.peer_links.is_online(&id);
    while !online() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("paired with {} and online: {}", j["peer"]["name"], online());
    let check = w.api.call(&ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local }, "os_peer_setup", json!({"id": id, "step": "check", "apps": ["services", "files", "armory"], "ports": [80, 443]}));
    println!("the server says: {:?}", check.map(|v| v.to_string()));
}
