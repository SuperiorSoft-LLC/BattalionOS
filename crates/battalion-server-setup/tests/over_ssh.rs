// SPDX-License-Identifier: MPL-2.0
//! SERVER-KIT-1: the whole run against an in-process SSH server on 127.0.0.1:0 (no Docker, no real server): what is sent when, what a
//! wrong host key, password or rights stop, a connection that is lost while the installer works, and a login through an SSH agent
//! (played here on its real kind of socket). The server plays the scripts' answers; the scripts themselves run in
//! `packaging/server/kit-proof.sh` on a real Debian.

use battalion_server_setup::{host_key, run, Job, Kit, Limits, Step, Stop, Watch};
use battalion_ssh::{MemorySigner, SshAuth, SshPassword, SshSigner, SshTarget};
use russh::server::{Auth, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const LINK: &str = "battalion://peer?url=https%3A%2F%2Fos.example.com&code=ONCE-1";
const DIR: &str = "/var/tmp/bos-kit.Ab12Cd34";

/// What the server is like, and what happened on it.
struct Server {
    key: Option<String>,
    rights: &'static str,
    running: bool,
    /// What root's part says when it refuses.
    refuses: Option<&'static str>,
    log: String,
    ends: u32,
    /// How much of the log each look adds, and at which look the connection is cut.
    piece: usize,
    cut_at: usize,
    looks: usize,
    logins: usize,
    files: HashMap<String, Vec<u8>>,
    did: Vec<&'static str>,
}

type Shared = Arc<Mutex<Server>>;

#[derive(Clone)]
struct Host {
    s: Shared,
    running: HashMap<ChannelId, (String, Vec<u8>)>,
}

impl Host {
    /// `(status, stdout, stderr)`, or `None`: the connection is cut.
    fn answer(&self, command: &str, stdin: Vec<u8>) -> Option<(u32, String, String)> {
        let mut s = self.s.lock().unwrap();
        if let Some(path) = command.strip_prefix("umask 077; cat > ") {
            s.files.insert(path.into(), stdin);
            return Some((0, String::new(), String::new()));
        }
        assert!(command.ends_with("sh -s"), "a script never shows on a command line: {command}");
        let script = String::from_utf8(stdin).unwrap();
        let ok = |out: String| Some((0, out, String::new()));
        if script.contains("rights=root") {
            s.did.push("look");
            return ok(format!("os=debian\narch=x86_64\nsystemd=1\nrights={}\nfree=9000\n{}", s.rights, if s.running { "running=1\n" } else { "" }));
        }
        if script.contains("mktemp -d") {
            s.did.push("folder");
            return ok(format!("{DIR}\n"));
        }
        if script.contains("systemd-run") {
            s.did.push("start");
            assert_eq!(command.starts_with("sudo -n"), s.rights == "sudo");
            return match s.refuses {
                Some(why) => Some((1, String::new(), why.into())),
                None => ok(String::new()),
            };
        }
        if let Some(at) = script.split("tail -c +").nth(1) {
            let at: usize = at.split(' ').next().unwrap().parse::<usize>().unwrap() - 1;
            s.looks += 1;
            if s.looks == s.cut_at {
                return None;
            }
            let end = (at + s.piece).min(s.log.len());
            let whole = end == s.log.len();
            return Some((if whole { s.ends } else { 10 }, s.log[at..end].into(), String::new()));
        }
        if script.starts_with("rm -rf ") {
            let what = if script.contains(DIR) { "drop the sent copy" } else { "drop the job's folder" };
            s.did.push(what);
            return ok(String::new());
        }
        panic!("an unknown script: {script}");
    }
}

impl russh::server::Handler for Host {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<Auth, Self::Error> {
        if password == "right" {
            self.s.lock().unwrap().logins += 1;
            return Ok(Auth::Accept);
        }
        Ok(Auth::reject())
    }

    async fn auth_publickey(&mut self, _: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        let given = key.public_key.to_openssh().unwrap();
        let body = |l: &str| l.split(' ').nth(1).unwrap_or("").to_string();
        let mut s = self.s.lock().unwrap();
        if s.key.as_deref().map(body) == Some(body(&given)) {
            s.logins += 1;
            return Ok(Auth::Accept);
        }
        Ok(Auth::reject())
    }

    async fn channel_open_session(&mut self, _: Channel<Msg>, reply: russh::server::ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        self.running.insert(channel, (String::from_utf8_lossy(data).into_owned(), Vec::new()));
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
        let Some((status, out, err)) = self.answer(&command, stdin) else { return Err(russh::Error::Disconnect) };
        let handle = session.handle();
        tokio::spawn(async move {
            let _ = handle.data(channel, out.into_bytes()).await;
            let _ = handle.extended_data(channel, 1, err.into_bytes()).await;
            let _ = handle.exit_status_request(channel, status).await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });
        Ok(())
    }
}

#[derive(Default)]
struct Seen {
    steps: Mutex<Vec<Step>>,
    lines: Mutex<Vec<String>>,
    sent: Mutex<(u64, u64)>,
    stop_at: Option<u64>,
}

impl Watch for Seen {
    fn step(&self, s: Step) {
        self.steps.lock().unwrap().push(s);
    }
    fn sent(&self, n: u64, total: u64) {
        *self.sent.lock().unwrap() = (n, total);
    }
    fn line(&self, l: &str) {
        self.lines.lock().unwrap().push(l.into());
    }
    fn cancelled(&self) -> bool {
        self.stop_at.is_some_and(|n| self.sent.lock().unwrap().0 >= n)
    }
}

struct World {
    dir: tempfile::TempDir,
    s: Shared,
    target: SshTarget,
    fingerprint: String,
    kit: Vec<u8>,
    limits: Limits,
}

impl World {
    async fn new() -> World {
        let s = Arc::new(Mutex::new(Server {
            key: None, rights: "root", running: false, refuses: None, ends: 11, piece: 40, cut_at: 0, looks: 0, logins: 0, files: HashMap::new(), did: vec![],
            log: format!("bos-install: installed BattalionOS 0.3.0\nbos-install: https://os.example.com answers\n\nBattalionOS is running on this server.\n\n         {LINK}\n"),
        }));
        let key = russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[3; 32]));
        let fingerprint = key.public_key().fingerprint(russh::keys::HashAlg::Sha256).to_string();
        let config = Arc::new(russh::server::Config { keys: vec![key], auth_rejection_time: Duration::ZERO, auth_rejection_time_initial: Some(Duration::ZERO), ..Default::default() });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let host = Host { s: s.clone(), running: HashMap::new() };
        tokio::spawn(async move {
            while let Ok((c, _)) = l.accept().await {
                let (config, host) = (config.clone(), host.clone());
                tokio::spawn(async move {
                    if let Ok(r) = russh::server::run_stream(config, c, host).await {
                        let _ = r.await;
                    }
                });
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let kit: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(dir.path().join("kit"), &kit).unwrap();
        let ms = Duration::from_millis;
        let limits = Limits { poll: ms(5), reconnect: ms(3000), ..Limits::default() };
        World { dir, s, target: SshTarget { host: "127.0.0.1".into(), port, user: "root".into() }, fingerprint, kit, limits }
    }

    fn job(&self, auth: SshAuth) -> Job {
        Job {
            target: self.target.clone(),
            auth,
            fingerprint: self.fingerprint.clone(),
            kit: Kit { file: self.dir.path().join("kit"), about: "{\"version\":\"0.3.0\"}".into(), sha256: "ab".repeat(32), size: self.kit.len() as u64 },
            domain: "os.example.com".into(),
            acme: None,
        }
    }

    fn known(&self) -> PathBuf {
        self.dir.path().join("ssh")
    }

    async fn run(&self, job: &Job, seen: &Arc<Seen>) -> Result<String, Stop> {
        run(job, &self.known(), &self.limits, seen.clone()).await
    }

    fn did(&self) -> Vec<&'static str> {
        self.s.lock().unwrap().did.clone()
    }
}

fn password(p: &str) -> SshAuth {
    SshAuth::Password(SshPassword::new(p.into()))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_kit_arrives_whole_runs_and_the_link_comes_back() {
    let w = World::new().await;
    let seen = Arc::new(Seen::default());
    assert_eq!(w.run(&w.job(password("right")), &seen).await.unwrap(), LINK);
    assert_eq!(*seen.steps.lock().unwrap(), [Step::SigningIn, Step::Looking, Step::Sending, Step::Checking, Step::Installing]);
    assert_eq!(*seen.lines.lock().unwrap(), ["installed BattalionOS 0.3.0", "https://os.example.com answers"]);
    assert_eq!(*seen.sent.lock().unwrap(), (w.kit.len() as u64, w.kit.len() as u64));
    let s = w.s.lock().unwrap();
    assert!(s.files[&format!("{DIR}/kit")] == w.kit, "every byte arrived");
    assert_eq!(s.files[&format!("{DIR}/kit.json")], b"{\"version\":\"0.3.0\"}");
    assert_eq!(s.did, ["look", "folder", "start", "drop the sent copy", "drop the job's folder"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_key_is_shown_first_and_only_the_confirmed_one_is_signed_in_to() {
    let w = World::new().await;
    let empty = w.dir.path().join("empty");
    let k = host_key(&w.target, &empty, &w.limits).await.unwrap();
    assert_eq!((k.fingerprint.as_str(), k.algorithm.as_str()), (w.fingerprint.as_str(), "ssh-ed25519"));
    assert!(!empty.join("known_hosts").exists(), "nothing is remembered by looking");
    // Another key than the confirmed one: no login is tried.
    let seen = Arc::new(Seen::default());
    let job = Job { fingerprint: "SHA256:AAAA".into(), ..w.job(password("right")) };
    assert_eq!(w.run(&job, &seen).await.unwrap_err().code, "host-key-changed");
    assert!(w.did().is_empty());
    assert_eq!(w.s.lock().unwrap().logins, 0);
    // A known server that shows another key is refused though the person confirmed the new one.
    let other = MemorySigner::from_seed([5; 32], "").public_key_openssh();
    std::fs::create_dir_all(w.known()).unwrap();
    std::fs::write(w.known().join("known_hosts"), format!("[127.0.0.1]:{} {other}\n", w.target.port)).unwrap();
    assert_eq!(w.run(&w.job(password("right")), &seen).await.unwrap_err().code, "host-key-changed");
    assert_eq!(w.s.lock().unwrap().logins, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_password_or_missing_rights_send_nothing() {
    let w = World::new().await;
    let seen = Arc::new(Seen::default());
    assert_eq!(w.run(&w.job(password("wrong")), &seen).await.unwrap_err().code, "sign-in");
    w.s.lock().unwrap().rights = "none";
    let e = w.run(&w.job(password("right")), &seen).await.unwrap_err();
    assert!(e.code == "server" && e.text.contains("needs root"), "{e:?}");
    assert_eq!(w.did(), ["look"]);
    assert!(w.s.lock().unwrap().files.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_connection_is_made_again_and_no_line_is_lost_or_said_twice() {
    let w = World::new().await;
    {
        let mut s = w.s.lock().unwrap();
        (s.cut_at, s.piece) = (3, 11);
    }
    let seen = Arc::new(Seen::default());
    assert_eq!(w.run(&w.job(password("right")), &seen).await.unwrap(), LINK);
    assert_eq!(*seen.lines.lock().unwrap(), ["installed BattalionOS 0.3.0", "https://os.example.com answers"]);
    assert_eq!(w.s.lock().unwrap().logins, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_runs_already_is_followed_and_nothing_is_sent_again() {
    let w = World::new().await;
    w.s.lock().unwrap().running = true;
    assert_eq!(w.run(&w.job(password("right")), &Arc::new(Seen::default())).await.unwrap(), LINK);
    assert_eq!(w.did(), ["look", "drop the job's folder"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_reasons_of_the_server_reach_the_person() {
    let w = World::new().await;
    w.s.lock().unwrap().refuses = Some("the server kit is not signed by a key this BattalionOS trusts");
    let e = w.run(&w.job(password("right")), &Arc::new(Seen::default())).await.unwrap_err();
    assert!(e.code == "kit" && e.text.contains("nothing was installed") && e.text.contains("not signed by a key"), "{e:?}");
    assert_eq!(w.did(), ["look", "folder", "start", "drop the sent copy"]);
    {
        let mut s = w.s.lock().unwrap();
        (s.refuses, s.ends, s.log) = (None, 12, "bos-install: port 443 is in use by nginx\n".into());
    }
    let e = w.run(&w.job(password("right")), &Arc::new(Seen::default())).await.unwrap_err();
    assert_eq!((e.code, e.text.as_str()), ("install", "port 443 is in use by nginx"));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_while_it_is_sent_installs_nothing_and_takes_the_copy_away() {
    let w = World::new().await;
    let seen = Arc::new(Seen { stop_at: Some(100_000), ..Default::default() });
    assert_eq!(w.run(&w.job(password("right")), &seen).await.unwrap_err().code, "cancelled");
    assert_eq!(w.did(), ["look", "folder", "drop the sent copy"]);
}

// ---- the agent -------------------------------------------------------------------------------------------------------------

fn field(out: &mut Vec<u8>, b: &[u8]) {
    out.extend((b.len() as u32).to_be_bytes());
    out.extend(b);
}

/// A small SSH agent with `keys`: it lists them and signs.
async fn agent(mut c: impl AsyncRead + AsyncWrite + Unpin, keys: Arc<Vec<MemorySigner>>) {
    let blob = |k: &MemorySigner| russh::keys::PublicKey::from_openssh(&k.public_key_openssh()).unwrap().to_bytes().unwrap();
    while let Ok(n) = c.read_u32().await {
        let mut m = vec![0; n as usize];
        c.read_exact(&mut m).await.unwrap();
        let mut out = Vec::new();
        match m[0] {
            11 => {
                out.push(12);
                out.extend((keys.len() as u32).to_be_bytes());
                for k in keys.iter() {
                    field(&mut out, &blob(k));
                    field(&mut out, b"a key");
                }
            }
            13 => {
                let take = |at: &mut usize| {
                    let n = u32::from_be_bytes(m[*at..*at + 4].try_into().unwrap()) as usize;
                    *at += 4 + n;
                    m[*at - n..*at].to_vec()
                };
                let mut at = 1;
                let (key, data) = (take(&mut at), take(&mut at));
                let k = keys.iter().find(|k| blob(k) == key).unwrap();
                out.push(14);
                field(&mut out, &k.ssh_sign(&data).unwrap());
            }
            _ => out.push(5),
        }
        let mut frame = Vec::new();
        field(&mut frame, &out);
        c.write_all(&frame).await.unwrap();
    }
}

/// On a socket of the kind this system's agents use; answers its address.
async fn start_agent(keys: Vec<MemorySigner>, dir: &std::path::Path) -> String {
    let keys = Arc::new(keys);
    #[cfg(windows)]
    {
        let _ = dir;
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let name = format!(r"\\.\pipe\bos-test-agent-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let s = tokio::net::windows::named_pipe::ServerOptions::new().create(&name).unwrap();
        tokio::spawn(async move {
            s.connect().await.unwrap();
            agent(s, keys).await;
        });
        name
    }
    #[cfg(unix)]
    {
        let at = dir.join("agent");
        let l = tokio::net::UnixListener::bind(&at).unwrap();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            agent(s, keys).await;
        });
        at.display().to_string()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_person_s_agent_signs_in_with_the_key_the_server_knows() {
    let w = World::new().await;
    let key = |n: u8| MemorySigner::from_seed([n; 32], "");
    w.s.lock().unwrap().key = Some(key(9).public_key_openssh());
    let at = start_agent(vec![key(8), key(9)], w.dir.path()).await;
    assert_eq!(w.run(&w.job(SshAuth::Agent(Some(at))), &Arc::new(Seen::default())).await.unwrap(), LINK);
    assert_eq!(w.s.lock().unwrap().logins, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_without_the_key_without_keys_or_not_there_is_said() {
    let w = World::new().await;
    let try_ = |at: String| async { w.run(&w.job(SshAuth::Agent(Some(at))), &Arc::new(Seen::default())).await.unwrap_err() };
    let at = start_agent(vec![MemorySigner::from_seed([8; 32], "")], w.dir.path()).await;
    let e = try_(at).await;
    assert!(e.code == "sign-in" && e.text.contains("SSH agent"), "{e:?}");
    let second = w.dir.path().join("second");
    std::fs::create_dir(&second).unwrap();
    let e = try_(start_agent(vec![], &second).await).await;
    assert!(e.code == "agent" && e.text.contains("holds no key"), "{e:?}");
    let nowhere = if cfg!(windows) { r"\\.\pipe\bos-test-no-agent".to_string() } else { w.dir.path().join("none").display().to_string() };
    assert_eq!(try_(nowhere).await.code, "agent");
    assert!(w.did().is_empty());
}
