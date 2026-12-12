// SPDX-License-Identifier: MPL-2.0
//! OS-CAPS-2: `ssh.upload`, `ssh.download` and `ssh.exec` `stdinFile` through the capability, against an in-process SSH server
//! on 127.0.0.1:0 (no Docker, no real server). The server logs in any key (the app's own, from the OS keystore), pins its host
//! key, and plays a POSIX box for exactly the commands the OS sends: `sh -c '<upload script>'`, `wc -c < <path>`,
//! `cat -- <path>`, and any other command as "count my stdin" (`wc -c`). Its files live in memory.
//!
//! Proves: bytes arrive unchanged past the old 512 KiB stdin cap, both ways; the upload goes through `<path>.bos-part` and a
//! `mv`; a short write is caught; a download lands in the app's own folder only when complete; the size cap is a setting;
//! progress events reach the calling app only; bad paths are refused before any network.

use battalion_desktop::ssh_caps::{SshCap, SshCapSettings};
use battalion_host::caps::{Caller, Capability, Events};
use battalion_host::keyvault::{KeyVault, VaultSettings};
use battalion_host::Paths;
use russh::server::{Auth, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

#[derive(Clone)]
struct Box_ {
    files: Files,
    commands: Arc<Mutex<Vec<String>>>,
    running: HashMap<ChannelId, (String, Vec<u8>)>,
}

/// The word `sh_quote` wrote, read back (`'a'\''b'` = `a'b`).
fn unquote(word: &str) -> String {
    let (mut out, mut inside) = (String::new(), false);
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => inside = !inside,
            '\\' if !inside => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

impl Box_ {
    /// What the box answers once the command's stdin ended: `(status, stdout, stderr)`.
    fn run(&self, command: &str, stdin: Vec<u8>) -> (u32, Vec<u8>, Vec<u8>) {
        let mut files = self.files.lock().unwrap();
        if let Some(script) = command.strip_prefix("sh -c ") {
            let script = unquote(script);
            let target = unquote(script.rsplit("wc -c < ").next().unwrap());
            assert!(script.contains("cat > '") && script.contains(".bos-part' ") && script.contains("mv -f --"), "{script}");
            let held = if target.ends_with("lie.bin") { stdin.len() - 1 } else { stdin.len() };
            files.insert(target, stdin);
            return (0, format!("{held}\n").into_bytes(), Vec::new());
        }
        if let Some(p) = command.strip_prefix("wc -c < ") {
            return match files.get(&unquote(p)) {
                Some(f) => (0, format!("   {}\n", f.len()).into_bytes(), Vec::new()),
                None => (1, Vec::new(), b"sh: cannot open: No such file".to_vec()),
            };
        }
        if let Some(p) = command.strip_prefix("cat -- ") {
            return match files.get(&unquote(p)) {
                Some(f) => (0, f.clone(), Vec::new()),
                None => (1, Vec::new(), b"cat: No such file".to_vec()),
            };
        }
        (0, format!("{}\n", stdin.len()).into_bytes(), Vec::new())
    }
}

impl russh::server::Handler for Box_ {
    type Error = russh::Error;

    async fn auth_publickey(&mut self, _: &str, _: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(&mut self, _channel: Channel<Msg>, reply: russh::server::ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        self.commands.lock().unwrap().push(command.clone());
        self.running.insert(channel, (command, Vec::new()));
        session.channel_success(channel)?;
        Ok(())
    }

    async fn data(&mut self, channel: ChannelId, data: &[u8], _: &mut Session) -> Result<(), Self::Error> {
        if let Some((_, buf)) = self.running.get_mut(&channel) {
            buf.extend_from_slice(data);
        }
        Ok(())
    }

    async fn channel_eof(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        let Some((command, stdin)) = self.running.remove(&channel) else { return Ok(()) };
        let (status, out, err) = self.run(&command, stdin);
        let handle = session.handle();
        // Sent from a task: a big answer waits on the client's window, which only opens while this handler is not blocking.
        tokio::spawn(async move {
            for chunk in out.chunks(32 * 1024) {
                if handle.data(channel, chunk.to_vec()).await.is_err() {
                    return;
                }
            }
            if !err.is_empty() {
                let _ = handle.extended_data(channel, 1, err).await;
            }
            let _ = handle.exit_status_request(channel, status).await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });
        Ok(())
    }
}

struct World {
    _rt: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    port: u16,
    host_key: String,
    files: Files,
    commands: Arc<Mutex<Vec<String>>>,
    events: Arc<Events>,
    vault: KeyVault,
}

impl World {
    fn new() -> World {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let key = russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[7; 32]));
        let host_key = key.public_key().fingerprint(russh::keys::HashAlg::Sha256).to_string();
        let files: Files = Arc::default();
        let commands: Arc<Mutex<Vec<String>>> = Arc::default();
        let b = Box_ { files: files.clone(), commands: commands.clone(), running: HashMap::new() };
        let port = rt.block_on(async {
            let config = Arc::new(russh::server::Config { keys: vec![key], auth_rejection_time: Duration::from_millis(1), ..Default::default() });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                while let Ok((sock, _)) = listener.accept().await {
                    let (config, b) = (config.clone(), b.clone());
                    tokio::spawn(async move {
                        if let Ok(session) = russh::server::run_stream(config, sock, b).await {
                            let _ = session.await;
                        }
                    });
                }
            });
            port
        });
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let vault = KeyVault::open_with(&Paths::new(&root), &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
        vault.create("correct horse battery").unwrap();
        World { _rt: rt, _dir: dir, root, port, host_key, files, commands, events: Events::new(256), vault }
    }

    fn cap(&self, settings: SshCapSettings) -> SshCap {
        SshCap::new(Paths::new(&self.root), self.vault.clone(), settings).with_events(self.events.clone())
    }

    fn args(&self, more: Value) -> Value {
        let mut a = json!({"host": "127.0.0.1", "port": self.port, "user": "deploy", "hostKey": self.host_key});
        for (k, v) in more.as_object().unwrap() {
            a[k] = v.clone();
        }
        a
    }

    fn data(&self, app: &str) -> std::path::PathBuf {
        let d = self.root.join("data").join(app);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}

fn caller(id: &str) -> Caller {
    Caller { id: id.into(), permissions: vec!["ssh".into()], user: battalion_host::UserId::owner() }
}

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 % 253) as u8).collect()
}

#[test]
fn a_file_goes_up_and_comes_back_unchanged_with_progress() {
    let w = World::new();
    let cap = w.cap(SshCapSettings { progress_every_bytes: 256 * 1024, ..SshCapSettings::default() });
    let a = caller("example-a");
    let payload = bytes(3 * 1024 * 1024 + 17);
    std::fs::create_dir_all(w.data("example-a").join("dumps")).unwrap();
    std::fs::write(w.data("example-a").join("dumps/db.sql"), &payload).unwrap();

    let up = cap.call(&a, "ssh.upload", &w.args(json!({"file": "dumps/db.sql", "path": "/srv/it's here/db.sql", "mode": "600", "id": "move-1"}))).unwrap();
    assert_eq!((up["path"].clone(), up["bytes"].clone(), up["id"].clone()), (json!("/srv/it's here/db.sql"), json!(payload.len()), json!("move-1")));
    assert_eq!(w.files.lock().unwrap().get("/srv/it's here/db.sql"), Some(&payload), "every byte arrived, past the 512 KiB inline stdin cap");
    let script = w.commands.lock().unwrap().last().unwrap().clone();
    assert!(script.contains("chmod 600"), "{script}");

    let (_, events) = w.events.since(0, Duration::ZERO);
    let mine: Vec<&Value> = events.iter().filter(|e| e.kind == "ssh.progress" && e.for_app("example-a")).map(|e| &e.data).collect();
    assert!(mine.len() >= 3, "progress while it moves: {mine:?}");
    assert!(mine.iter().all(|d| d["id"] == "move-1" && d["op"] == "upload" && d["total"] == payload.len()));
    assert_eq!((mine.last().unwrap()["done"].clone(), mine.last().unwrap()["ok"].clone(), mine.last().unwrap()["bytes"].clone()), (json!(true), json!(true), json!(payload.len())));
    assert!(events.iter().filter(|e| e.kind == "ssh.progress").all(|e| !e.for_app("example-b")), "another app hears nothing");

    let down = cap.call(&a, "ssh.download", &w.args(json!({"path": "/srv/it's here/db.sql", "file": "back/db.sql"}))).unwrap();
    assert_eq!((down["file"].clone(), down["bytes"].clone()), (json!("back/db.sql"), json!(payload.len())));
    assert_eq!(std::fs::read(w.data("example-a").join("back/db.sql")).unwrap(), payload);
    assert!(!w.data("example-a").join("back/db.sql.bos-part").exists());
    let (_, events) = w.events.since(0, Duration::ZERO);
    let last = events.iter().rev().find(|e| e.kind == "ssh.progress").unwrap();
    assert_eq!((last.data["op"].clone(), last.data["done"].clone(), last.data["ok"].clone()), (json!("download"), json!(true), json!(true)));
}

#[test]
fn a_big_stdin_streams_from_a_file() {
    let w = World::new();
    let cap = w.cap(SshCapSettings::default());
    let a = caller("example-a");
    let payload = bytes(2 * 1024 * 1024);
    std::fs::write(w.data("example-a").join("image.tar"), &payload).unwrap();
    let r = cap.call(&a, "ssh.exec", &w.args(json!({"command": "load-image", "stdinFile": "image.tar"}))).unwrap();
    assert_eq!(r["status"], 0);
    use base64::Engine;
    let out = base64::engine::general_purpose::STANDARD.decode(r["stdout"].as_str().unwrap()).unwrap();
    assert_eq!(String::from_utf8(out).unwrap().trim(), payload.len().to_string(), "the command read the whole file on stdin");
    // Inline stdin keeps its cap; both at once is refused.
    let big = base64::engine::general_purpose::STANDARD.encode(bytes(600 * 1024));
    assert_eq!(cap.call(&a, "ssh.exec", &w.args(json!({"command": "x", "stdin": big}))).unwrap_err().code, "too-large");
    assert_eq!(cap.call(&a, "ssh.exec", &w.args(json!({"command": "x", "stdin": "YQ==", "stdinFile": "image.tar"}))).unwrap_err().code, "bad-args");
}

#[test]
fn limits_paths_and_partial_transfers_are_refused() {
    let w = World::new();
    let a = caller("example-a");
    std::fs::write(w.data("example-a").join("x.bin"), bytes(4096)).unwrap();
    let small = w.cap(SshCapSettings { max_transfer_bytes: 1024, ..SshCapSettings::default() });
    assert_eq!(small.call(&a, "ssh.upload", &w.args(json!({"file": "x.bin", "path": "x.bin"}))).unwrap_err().code, "too-large");
    assert_eq!(small.call(&a, "ssh.exec", &w.args(json!({"command": "cat", "stdinFile": "x.bin"}))).unwrap_err().code, "too-large");
    w.files.lock().unwrap().insert("/big".into(), bytes(4096));
    assert_eq!(small.call(&a, "ssh.download", &w.args(json!({"path": "/big", "file": "big.bin"}))).unwrap_err().code, "too-large");
    assert!(!w.data("example-a").join("big.bin").exists());

    let cap = w.cap(SshCapSettings::default());
    // The server holding fewer bytes than were sent is a failure, not a success.
    assert_eq!(cap.call(&a, "ssh.upload", &w.args(json!({"file": "x.bin", "path": "/tmp/lie.bin"}))).unwrap_err().code, "failed");
    // A missing remote file: the server's words, nothing written here.
    let e = cap.call(&a, "ssh.download", &w.args(json!({"path": "/nope", "file": "nope.bin"}))).unwrap_err();
    assert_eq!(e.code, "remote", "{e}");
    assert!(!w.data("example-a").join("nope.bin").exists() && !w.data("example-a").join("nope.bin.bos-part").exists());
    // Paths stay in the app's own folder; bad args fail before any connection.
    let n = w.commands.lock().unwrap().len();
    for (cmd, more) in [
        ("ssh.upload", json!({"file": "../example-b/x.bin", "path": "p"})),
        ("ssh.upload", json!({"file": "C:/Windows/win.ini", "path": "p"})),
        ("ssh.upload", json!({"file": "x.bin", "path": ""})),
        ("ssh.upload", json!({"file": "x.bin", "path": "a\nb"})),
        ("ssh.upload", json!({"file": "x.bin", "path": "p", "mode": "rwx"})),
        ("ssh.upload", json!({"file": "x.bin", "path": "p", "id": "no spaces"})),
        ("ssh.download", json!({"path": "p", "file": "/etc/passwd"})),
        ("ssh.download", json!({"path": "p", "file": "x.bin.bos-part"})),
    ] {
        assert_eq!(cap.call(&a, cmd, &w.args(more.clone())).unwrap_err().code, "bad-args", "{cmd} {more}");
    }
    assert_eq!(cap.call(&a, "ssh.upload", &w.args(json!({"file": "none.bin", "path": "p"}))).unwrap_err().code, "not-found");
    assert_eq!(w.commands.lock().unwrap().len(), n, "nothing reached the server");
    let (_, events) = w.events.since(0, Duration::ZERO);
    let fails: Vec<&Value> = events.iter().filter(|e| e.kind == "ssh.progress" && e.data["done"] == true).map(|e| &e.data).collect();
    assert!(fails.iter().any(|d| d["ok"] == false), "a failed transfer says so: {fails:?}");
}
