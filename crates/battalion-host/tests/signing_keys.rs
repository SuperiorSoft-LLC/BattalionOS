// SPDX-License-Identifier: MPL-2.0
//! KEYS-UI-1 (docs/signing-keys.md): the signing keys page's host side, through the same `ShellApi::call` the page uses. Every key
//! here is a throwaway made in the test. Each of the page's four rules has a test.

mod common;

use battalion_host::armory::{InboxEvent, SignOffer};
use battalion_host::shell::{access, CoreParts, HostKind, Pick, ShellApi, ShellCore, ShellCtx, ShellError, ShellHooks};
use battalion_host::{Paths, Principal, Transport};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const PASS: &str = "correct horse battery";
const KEY_PASSWORD: &str = "throwaway-key-password-7391";
const BACKUP_PASS: &str = "another long passphrase";
const ALL: &[&str] = &["os_signing_keys", "os_signing_key_make", "os_signing_key_add", "os_signing_key_backup", "os_signing_key_remove", "os_signing_requests", "os_signing_answer"];

type Picked = Arc<Mutex<Option<PathBuf>>>;

struct Hooks {
    kind: HostKind,
    picked: Picked,
}
impl ShellHooks for Hooks {
    fn host_kind(&self) -> HostKind {
        self.kind
    }
    fn pick(&self, _label: &str, _what: &Pick) -> Result<Option<String>, ShellError> {
        Ok(self.picked.lock().unwrap().clone().map(|p| p.display().to_string()))
    }
}

struct Pc {
    dir: common::TestDir,
    paths: Paths,
    api: Arc<ShellApi>,
    picked: Picked,
    /// Every answer and error any call gave.
    said: Mutex<String>,
}

fn ctx(label: &str, transport: Transport) -> ShellCtx {
    ShellCtx { principal: Principal::owner(), label: label.into(), transport }
}

impl Pc {
    fn of(tag: &str, kind: HostKind) -> Pc {
        let dir = common::TestDir::new(tag);
        let paths = Paths::new(dir.join("home"));
        paths.ensure().unwrap();
        common::test_home::pin_files_root(&paths.os_json(), &dir.join("files"));
        let sup = battalion_host::Supervisor::new(paths.clone());
        let (who, login, _) = battalion_host::auth::start(&paths);
        let cheap = battalion_host::keyvault::VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..Default::default() };
        let core = ShellCore::new(CoreParts {
            paths: paths.clone(),
            sup: sup.clone(),
            sups: battalion_host::supervisor::Supervisors::new(sup.clone()),
            session: battalion_host::Session::new(who),
            login,
            auth: battalion_host::auth::Providers::shipped(),
            armory: Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup, "0.2.0")),
            pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
            vault: battalion_host::keyvault::KeyVault::open_with(&paths, &cheap),
            cap_dispatch: None,
            net_grants: Arc::new(battalion_host::net::Grants::open(&paths)),
            openwith: battalion_host::modules::openwith_slot(&paths),
            catalog: battalion_host::modules::openwith_slot(&paths),
        });
        let picked: Picked = Default::default();
        let api = ShellApi::new(core, battalion_host::caps::Events::new(256), Box::new(Hooks { kind, picked: picked.clone() }));
        let pc = Pc { dir, paths, api, picked, said: Mutex::default() };
        pc.call("os_keystore_create", json!({"passphrase": PASS})).unwrap();
        pc
    }
    fn new(tag: &str) -> Pc {
        Pc::of(tag, HostKind::Desktop)
    }
    fn call(&self, cmd: &str, args: Value) -> Result<Value, String> {
        let r = self.api.call(&ctx(access::MAIN, Transport::Local), cmd, args).map_err(|e| e.message);
        self.said.lock().unwrap().push_str(&format!("{cmd}: {r:?}\n"));
        r
    }
    fn pick(&self, p: &Path) {
        *self.picked.lock().unwrap() = Some(p.to_path_buf());
    }
    fn keys(&self) -> Vec<Value> {
        self.call("os_signing_keys", Value::Null).unwrap()["keys"].as_array().unwrap().clone()
    }
    fn make(&self, kind: &str, name: &str) -> String {
        self.call("os_signing_key_make", json!({"kind": kind, "name": name})).unwrap()["id"].as_str().unwrap().to_string()
    }
    /// A job's request, as `bos-app sign` writes it, read by the OS.
    fn ask(&self, rid: &str, file: &Path) -> SignOffer {
        let inbox = self.paths.inbox_dir();
        std::fs::create_dir_all(&inbox).unwrap();
        let req = json!({"schema": 1, "op": "sign", "folder": file.display().to_string(), "agent": "release job", "args": {"name": "My OS", "version": "1.2.3"}});
        std::fs::write(inbox.join(format!("{rid}.json")), req.to_string()).unwrap();
        let ev = self.api.core.armory.process_inbox();
        let [e @ InboxEvent::SignOffer(o)] = ev.as_slice() else { panic!("expected one sign request, got {ev:?}") };
        assert!(e.approval_request(1).is_none(), "a paired phone is never offered a signature");
        o.clone()
    }
    fn answer_of(&self, rid: &str) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.paths.inbox_dir().join(format!("{rid}.result.json"))).unwrap()).unwrap()
    }
    /// Rule 1: `secret` is in no answer, no event and no file of the whole test folder but those in `except`.
    fn never_said(&self, secret: &str, except: &[&Path]) {
        assert!(secret.len() > 12);
        assert!(!self.said.lock().unwrap().contains(secret), "an answer carries a secret");
        let (_, ev) = self.api.events().since(0, std::time::Duration::ZERO);
        assert!(ev.iter().all(|e| !e.data.to_string().contains(secret)), "an event carries a secret");
        let (mut stack, mut seen) = (vec![self.dir.join("")], 0);
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if !except.contains(&p.as_path()) {
                    seen += 1;
                    let b = std::fs::read(&p).unwrap_or_default();
                    assert!(!b.windows(secret.len()).any(|w| w == secret.as_bytes()), "{} carries a secret", p.display());
                }
            }
        }
        assert!(seen > 1, "the scan read the home");
    }
}

/// A throwaway password-protected key file in the minisign form; returns its secret line and its public key.
fn key_file(at: &Path) -> (String, String) {
    let k = minisign::KeyPair::generate_encrypted_keypair(Some(KEY_PASSWORD.into())).unwrap();
    let text = k.sk.to_box(None).unwrap().into_string();
    std::fs::write(at, &text).unwrap();
    (text.lines().nth(1).unwrap().to_string(), k.pk.to_base64())
}

fn verifies(public: &str, signature: &str, data: &[u8]) -> bool {
    let (pk, sig) = (minisign_verify::PublicKey::from_base64(public).unwrap(), minisign_verify::Signature::decode(signature).unwrap());
    pk.verify(data, &sig, false).is_ok()
}

#[test]
fn a_new_key_is_shown_as_facts_only() {
    let pc = Pc::new("bos-keys-make");
    assert!(pc.keys().is_empty());
    let id = pc.make("os", "  BattalionOS updates ");
    let k = &pc.keys()[0];
    assert_eq!((k["id"].as_str(), k["kind"].as_str(), k["name"].as_str()), (Some(id.as_str()), Some("os"), Some("BattalionOS updates")));
    assert!(k["made"].as_u64().unwrap() > 0 && k["lastUsed"].is_null() && k["backup"].is_null());
    let mut fields: Vec<&str> = k.as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort();
    assert_eq!(fields, ["added", "backup", "backupThere", "canSign", "id", "kind", "lastUsed", "made", "name", "public"], "a new field must be a fact, never a secret");
    assert!(pc.call("os_signing_key_make", json!({"kind": "android", "name": "A"})).unwrap_err().starts_with("cannot-make"));
    assert!(pc.call("os_signing_key_make", json!({"kind": "os", "name": "  "})).unwrap_err().starts_with("bad-name"));
    // Locked: the code the page's unlock sheet listens for.
    pc.call("os_keystore_lock", Value::Null).unwrap();
    assert!(pc.call("os_signing_keys", Value::Null).unwrap_err().starts_with("locked"));
}

#[test]
fn a_key_file_and_its_password_go_in_and_never_come_out() {
    let pc = Pc::new("bos-keys-add");
    let file = pc.dir.join("my.key");
    let (secret, public) = key_file(&file);
    pc.pick(&file);
    let add = |kind: &str, pw: &str| pc.call("os_signing_key_add", json!({"kind": kind, "name": "Updates", "password": pw}));
    assert!(add("os", "wrong").unwrap_err().starts_with("wrong-key-password"));
    assert!(pc.keys().is_empty(), "a key that does not open is not kept");
    let k = add("os", KEY_PASSWORD).unwrap();
    assert_eq!((k["public"].as_str(), k["made"].is_null()), (Some(public.as_str()), true), "a key file carries no date");
    // The same key as the Tauri signer writes it (the text in base64) is the same key.
    use base64::Engine;
    let tauri = pc.dir.join("tauri.key");
    std::fs::write(&tauri, base64::engine::general_purpose::STANDARD.encode(std::fs::read(&file).unwrap())).unwrap();
    pc.pick(&tauri);
    assert!(add("program", KEY_PASSWORD).unwrap_err().starts_with("already-here"));
    // Not a key; an Android key store is only an Android key.
    let other = pc.dir.join("notes.txt");
    std::fs::write(&other, "shopping list").unwrap();
    pc.pick(&other);
    assert!(add("os", "").unwrap_err().starts_with("not-a-key"));
    assert!(add("android", "").unwrap_err().starts_with("not-a-key"));
    let jks = pc.dir.join("android.jks");
    std::fs::write(&jks, [0xFE, 0xED, 0xFE, 0xED, 0, 0, 0, 2]).unwrap();
    pc.pick(&jks);
    assert!(add("apps", "x").unwrap_err().starts_with("not-a-key"));
    assert_eq!(add("android", "x").unwrap()["canSign"], false);
    // Cancelled dialog: nothing happens.
    *pc.picked.lock().unwrap() = None;
    assert!(add("os", KEY_PASSWORD).unwrap().is_null());
    assert_eq!(pc.keys().len(), 2);
    pc.never_said(KEY_PASSWORD, &[]);
    pc.never_said(&secret, &[&file]);
}

#[test]
fn a_backup_needs_the_person_and_brings_the_key_back_elsewhere() {
    let pc = Pc::new("bos-keys-backup");
    let file = pc.dir.join("my.key");
    let (secret, public) = key_file(&file);
    pc.pick(&file);
    let id = pc.call("os_signing_key_add", json!({"kind": "program", "name": "My Program", "password": KEY_PASSWORD})).unwrap()["id"].as_str().unwrap().to_string();
    let usb = pc.dir.join("usb");
    std::fs::create_dir_all(&usb).unwrap();
    pc.pick(&usb);
    let back = |pass: &str, own: &str| pc.call("os_signing_key_backup", json!({"id": id, "passphrase": pass, "backupPassphrase": own}));
    assert!(back("not the passphrase", BACKUP_PASS).unwrap_err().starts_with("wrong-passphrase"), "unlocked is not enough");
    assert!(back(PASS, "short").unwrap_err().starts_with("weak-backup-passphrase"));
    assert_eq!(std::fs::read_dir(&usb).unwrap().count(), 0);
    let k = back(PASS, BACKUP_PASS).unwrap();
    let at = usb.join("my-program-key-backup.boskey");
    assert_eq!((k["backup"]["path"].as_str(), k["backupThere"].as_bool()), (Some(at.to_str().unwrap()), Some(true)));
    let first = std::fs::read(&at).unwrap();
    back(PASS, BACKUP_PASS).unwrap();
    assert_eq!(std::fs::read(&at).unwrap(), first, "a backup is never written over");
    assert!(usb.join("my-program-key-backup-2.boskey").is_file());
    let left: Vec<_> = std::fs::read_dir(pc.paths.vault_dir()).unwrap().flatten().filter(|e| e.path().is_dir()).collect();
    assert!(left.is_empty(), "no working folder is left: {left:?}");

    // Another computer: the backup passphrase opens it, the keystore's does not; the key and its password work there.
    let other = Pc::new("bos-keys-restore");
    other.pick(&at);
    let add = |pw: &str| other.call("os_signing_key_add", json!({"kind": "os", "name": "", "password": pw}));
    assert!(add(PASS).unwrap_err().starts_with("wrong-backup-passphrase"));
    let r = add(BACKUP_PASS).unwrap();
    assert_eq!((r["name"].as_str(), r["kind"].as_str(), r["public"].as_str()), (Some("My Program"), Some("program"), Some(public.as_str())));
    let msi = other.dir.join("a.msi");
    std::fs::write(&msi, b"bytes").unwrap();
    let o = other.ask("r1", &msi);
    other.call("os_signing_answer", json!({"rid": "r1", "allow": true, "key": r["id"], "sha256": o.sha256, "passphrase": PASS})).unwrap();
    assert!(verifies(&public, other.answer_of("r1")["result"]["signature"].as_str().unwrap(), b"bytes"));
    let damaged = other.dir.join("damaged.boskey");
    std::fs::write(&damaged, "{}").unwrap();
    other.pick(&damaged);
    assert!(add(BACKUP_PASS).unwrap_err().starts_with("bad-backup"));
    for p in [&pc, &other] {
        p.never_said(KEY_PASSWORD, &[]);
        p.never_said(BACKUP_PASS, &[]);
        p.never_said(&secret, &[&file]);
    }
}

#[test]
fn removing_a_key_needs_the_person() {
    let pc = Pc::new("bos-keys-remove");
    let id = pc.make("apps", "Apps");
    assert!(pc.call("os_signing_key_remove", json!({"id": id, "passphrase": ""})).unwrap_err().starts_with("wrong-passphrase"));
    assert!(pc.call("os_signing_key_remove", json!({"id": id})).is_err());
    assert_eq!(pc.keys().len(), 1);
    pc.call("os_signing_key_remove", json!({"id": id, "passphrase": PASS})).unwrap();
    assert!(pc.keys().is_empty());
    assert!(pc.call("os_signing_key_remove", json!({"id": id, "passphrase": PASS})).unwrap_err().starts_with("no-key"));
}

/// Rule 2: not an app, not a browser or a paired computer, not a phone or server, not a person without the right.
#[test]
fn only_the_os_window_on_this_computer_reaches_the_keys() {
    let pc = Pc::new("bos-keys-who");
    let id = pc.make("os", "OS");
    let file = pc.dir.join("a.msi");
    std::fs::write(&file, b"x").unwrap();
    let o = pc.ask("r1", &file);
    let args = || json!({"kind": "os", "name": "N", "password": "", "id": id, "passphrase": PASS, "backupPassphrase": BACKUP_PASS, "rid": "r1", "allow": true, "key": id, "sha256": o.sha256});
    pc.pick(pc.dir.join("").as_path());
    for cmd in ALL {
        for label in ["app-files", "win-files-1", "login", "term-1"] {
            assert!(pc.api.call(&ctx(label, Transport::Local), cmd, args()).is_err(), "{cmd} from {label}");
        }
        let e = pc.api.call(&ctx(access::MAIN, Transport::Remote), cmd, args()).unwrap_err();
        assert_eq!(e.code, "denied", "{cmd} over the network: {e}");
        for (role, may) in [("admin", true), ("user", false), ("guest", false)] {
            let roles = battalion_host::userreg::Roles::default();
            let rights = battalion_host::userreg::RIGHTS.iter().filter(|r| roles.has_right(role, r)).map(|r| r.to_string()).collect();
            let who = Principal { uid: battalion_host::UserId::new("sam").unwrap(), role: role.into(), rights, method: "t".into() };
            assert_eq!(access::authorize_os(access::MAIN, &who, cmd).is_ok(), may, "{cmd} as {role}");
        }
    }
    assert_eq!(pc.answer_of("r1")["state"], "waiting", "none of them answered it");
    assert_eq!(pc.keys().len(), 1);
    // An app's own keystore calls cannot name the keys.
    let app = pc.api.core.vault.app("files").unwrap();
    for n in [format!("../../os/signing/{id}"), format!("os/signing/{id}")] {
        assert!(app.value_get(&n).is_err() && !app.remove(&n).unwrap_or(false), "{n}");
    }
    assert!(app.list().unwrap().is_empty());
    for kind in [HostKind::Mobile, HostKind::Server] {
        let h = Pc::of("bos-keys-kind", kind);
        assert!(h.call("os_signing_keys", Value::Null).unwrap_err().contains("[denied]"), "{kind:?}");
    }
}

/// Rules 3 and 4: the job gets a signature only for the bytes shown, and only with the passphrase.
#[test]
fn a_release_job_gets_a_signature_and_nothing_else() {
    let pc = Pc::new("bos-keys-sign");
    let key = pc.dir.join("my.key");
    let (secret, public) = key_file(&key);
    pc.pick(&key);
    let id = pc.call("os_signing_key_add", json!({"kind": "os", "name": "OS", "password": KEY_PASSWORD})).unwrap()["id"].clone();
    let msi = pc.dir.join("BattalionOS_1.2.3.msi");
    std::fs::write(&msi, vec![7u8; 300_000]).unwrap();
    let o = pc.ask("r1", &msi);
    assert_eq!((o.name.as_str(), o.version.as_str(), o.agent.as_str(), o.size), ("My OS", "1.2.3", "release job", 300_000));
    assert_eq!(o.sha256, battalion_host::armory::sha256_hex(&vec![7u8; 300_000]));
    assert_eq!(pc.call("os_signing_requests", Value::Null).unwrap()["requests"][0]["sha256"], json!(o.sha256));

    let answer = |rid: &str, pass: Value, sha: &str| pc.call("os_signing_answer", json!({"rid": rid, "allow": true, "key": id, "sha256": sha, "passphrase": pass}));
    for pass in [json!("guess guess guess"), json!(""), Value::Null] {
        assert!(answer("r1", pass, &o.sha256).unwrap_err().starts_with("wrong-passphrase"), "a click alone signs nothing");
        assert_eq!(pc.answer_of("r1")["state"], "waiting");
    }
    assert!(pc.keys()[0]["lastUsed"].is_null());
    answer("r1", json!(PASS), &o.sha256).unwrap();
    let r = pc.answer_of("r1");
    assert_eq!((r["state"].as_str(), r["result"]["publicKey"].as_str()), (Some("done"), Some(public.as_str())));
    assert_eq!(r["result"].as_object().unwrap().len(), 2, "the signature and the public key, nothing else");
    assert!(verifies(&public, r["result"]["signature"].as_str().unwrap(), &vec![7u8; 300_000]));
    assert!(pc.keys()[0]["lastUsed"].as_u64().unwrap() > 0);
    assert!(answer("r1", json!(PASS), &o.sha256).unwrap_err().starts_with("gone"), "one answer per request");

    // The file is swapped after it was shown: no signature.
    let o = pc.ask("r2", &msi);
    std::fs::write(&msi, b"something else").unwrap();
    assert!(answer("r2", json!(PASS), &o.sha256).unwrap_err().starts_with("changed"));
    let r = pc.answer_of("r2");
    assert_eq!((r["state"].as_str(), r.get("result")), (Some("failed"), None));

    // Don't allow needs no passphrase.
    pc.ask("r3", &msi);
    pc.call("os_signing_answer", json!({"rid": "r3", "allow": false})).unwrap();
    assert_eq!(pc.answer_of("r3")["state"], "declined");
    let audit = pc.api.core.pc_repo.approvals_audit(10);
    assert_eq!(audit.iter().filter(|a| a.app_id == "os.signing" && a.by == "pc").count(), 3, "every answer is in the audit log");
    pc.never_said(KEY_PASSWORD, &[]);
    pc.never_said(&secret, &[&key]);
    pc.never_said(PASS, &[]);
}

/// The job's own side: `bos-app sign` asks, waits, and prints the signature.
#[test]
fn bos_app_sign_asks_and_hands_back_the_signature() {
    let pc = Pc::new("bos-keys-cli");
    let id = pc.make("os", "OS");
    let file = pc.dir.join("a.bin");
    std::fs::write(&file, b"payload").unwrap();
    let cli = |extra: &[&str]| {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_bos-app"));
        c.arg("--home").arg(pc.paths.root()).args(extra).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        c
    };
    assert_eq!(cli(&["sign", "a.bin", "--name", "X"]).output().unwrap().status.code(), Some(64));
    let job = cli(&["sign", file.to_str().unwrap(), "--name", "My OS", "--version", "1.0.0", "--agent", "job", "--wait", "60"]).spawn().unwrap();
    let o = (0..300)
        .find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            pc.api.core.armory.process_inbox();
            pc.api.core.armory.sign_pending().pop()
        })
        .expect("the request arrived");
    pc.call("os_signing_answer", json!({"rid": o.rid, "allow": true, "key": id, "sha256": o.sha256, "passphrase": PASS})).unwrap();
    let out = job.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(verifies(pc.keys()[0]["public"].as_str().unwrap(), v["result"]["signature"].as_str().unwrap(), b"payload"));
}
