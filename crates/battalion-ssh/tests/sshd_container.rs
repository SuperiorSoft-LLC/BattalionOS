// SPDX-License-Identifier: MPL-2.0
//! CM-B1 integration tests against a throwaway sshd container (image `bos-test-sshd:b1`, built from `tests/sshd/`).
//!
//! Opt-in: they run only with `BOS_SSH_DOCKER_TESTS=1` and Docker running. Each test starts its own container named
//! `bos-test-sshd-<random>` on a random 127.0.0.1 port and removes it (by that name, never by image) when it ends.
//! Nothing here touches `~/.ssh`, an agent or `ssh.exe`; the only `ssh-keygen` runs inside the container, as the CA.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use battalion_ssh::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const IMAGE: &str = "bos-test-sshd:b1";

fn enabled() -> bool {
    std::env::var("BOS_SSH_DOCKER_TESTS").map(|v| v == "1").unwrap_or(false)
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn rand_hex() -> String {
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).expect("os randomness");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A running test container; removed on drop.
struct Sshd {
    name: String,
    port: u16,
}

impl Sshd {
    fn start() -> Sshd {
        Self::start_named("bos-test-sshd")
    }

    /// A container named `<prefix>-<random>` (CM-K1 uses `bos-test-k1`).
    fn start_named(prefix: &str) -> Sshd {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("sshd");
        // Once per run: parallel tests building the same tag at the same time fail with "already exists".
        static BUILT: std::sync::Once = std::sync::Once::new();
        BUILT.call_once(|| {
            if docker(&["images", "-q", IMAGE]).is_empty() {
                docker(&["build", "-q", "-t", IMAGE, dir.to_str().unwrap()]);
            }
        });
        let name = format!("{prefix}-{}", rand_hex());
        docker(&["run", "-d", "--name", &name, "-p", "127.0.0.1::22", IMAGE]);
        let mapped = docker(&["port", &name, "22/tcp"]);
        let port: u16 = mapped.lines().next().unwrap().rsplit(':').next().unwrap().parse().unwrap();
        let s = Sshd { name, port };
        // Wait for sshd to answer with a banner.
        for _ in 0..100 {
            if let Ok(mut t) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                use std::io::Read;
                t.set_read_timeout(Some(Duration::from_millis(500))).ok();
                let mut b = [0u8; 4];
                if t.read_exact(&mut b).is_ok() && &b == b"SSH-" {
                    return s;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("sshd in {} did not come up", s.name);
    }

    fn exec(&self, script: &str) -> String {
        docker(&["exec", &self.name, "sh", "-c", script])
    }

    fn authorize(&self, pubkey: &str) {
        self.exec(&format!("echo '{pubkey}' >> /etc/ssh/authorized_keys/bos"));
    }

    /// The container's CA signs `pubkey` with real OpenSSH `ssh-keygen -s`.
    fn issue_cert(&self, pubkey: &str, principal: &str, validity: &str) -> String {
        self.exec(&format!(
            "cd /tmp && echo '{pubkey}' > dev.pub && ssh-keygen -q -s /etc/ssh/ca/user_ca -I bos-test -n {principal} -V {validity} dev.pub && cat dev-cert.pub"
        ))
    }

    fn host_key_line(&self) -> String {
        self.exec("cat /etc/ssh/ssh_host_ed25519_key.pub")
    }

    fn target(&self) -> SshTarget {
        SshTarget { host: "127.0.0.1".into(), port: self.port, user: "bos".into() }
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.name]).output();
    }
}

/// A TOFU callback that answers a fixed value and counts its prompts.
struct Answer {
    yes: bool,
    asked: AtomicUsize,
}

impl HostKeyConfirm for Answer {
    fn confirm(&self, _p: TofuPrompt) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let yes = self.yes;
        Box::pin(async move { yes })
    }
}

fn answer(yes: bool) -> Arc<Answer> {
    Arc::new(Answer { yes, asked: AtomicUsize::new(0) })
}

/// TEST-HYGIENE-1: the guard removes the folder when dropped (also on a panic), under TMP/TEMP; keep it alive for the test.
fn temp_home() -> (tempfile::TempDir, PathBuf) {
    let t = tempfile::Builder::new().prefix("bos-test-ssh-").tempdir().unwrap();
    let d = t.path().join("ssh");
    std::fs::create_dir_all(&d).unwrap();
    (t, d)
}

fn tofu(home: &PathBuf, a: &Arc<Answer>) -> HostKeyPolicy {
    HostKeyPolicy::Tofu { known_hosts: KnownHosts::in_dir(home), confirm: a.clone() }
}

macro_rules! opt_in {
    () => {
        if !enabled() {
            eprintln!("skipped: set BOS_SSH_DOCKER_TESTS=1 with Docker running");
            return;
        }
    };
}

#[tokio::test(flavor = "multi_thread")]
async fn key_login_tofu_direct_tcpip_and_http() {
    opt_in!();
    let sshd = Sshd::start();
    let signer = Arc::new(MemorySigner::generate("battalionos:test-device"));
    sshd.authorize(&signer.public_key_openssh());
    let (_tmp, home) = temp_home();
    let auth = SshAuth::Key(signer.clone());
    let opts = ConnectOptions::default();

    // First contact: TOFU asks once, the key lands in <home>/ssh/known_hosts.
    let yes = answer(true);
    let conn = SshConnection::connect(&sshd.target(), &auth, tofu(&home, &yes), &opts).await.expect("key login");
    assert_eq!(yes.asked.load(Ordering::SeqCst), 1);
    let kh = std::fs::read_to_string(home.join("known_hosts")).unwrap();
    assert!(kh.contains(&format!("[127.0.0.1]:{}", sshd.port)), "{kh}");

    // direct-tcpip to the HTTP server on the container's loopback: raw bytes.
    let mut s = conn.open_direct_tcpip("127.0.0.1", 18995).await.expect("direct-tcpip");
    s.write_all(b"GET /hello.txt HTTP/1.0\r\nHost: x\r\n\r\n").await.unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.unwrap();
    assert!(String::from_utf8_lossy(&raw).contains("hello from bos-test"));

    // HTTP/1.1 over a channel: GET and POST with a body.
    let r = conn.http("127.0.0.1", 18995, HttpRequest::get("/hello.txt")).await.expect("http get");
    assert_eq!(r.status, 200);
    assert_eq!(r.text().trim(), "hello from bos-test");
    let r = conn
        .http("127.0.0.1", 18995, HttpRequest::post("/cgi-bin/echo", "text/plain", b"ping-body".to_vec()))
        .await
        .expect("http post");
    assert_eq!(r.status, 200);
    assert!(r.text().contains("method=POST") && r.text().contains("ping-body"), "{}", r.text());

    // A channel to a closed port is refused cleanly and the connection survives.
    assert!(matches!(conn.open_direct_tcpip("127.0.0.1", 1).await, Err(SshError::Channel(_))));
    assert_eq!(conn.http("127.0.0.1", 18995, HttpRequest::get("/hello.txt")).await.unwrap().status, 200);
    conn.disconnect().await;

    // Second contact: the key is known, no prompt (a "no" callback would refuse).
    let no = answer(false);
    let conn = SshConnection::connect(&sshd.target(), &auth, tofu(&home, &no), &opts).await.expect("known host");
    assert_eq!(no.asked.load(Ordering::SeqCst), 0);
    conn.disconnect().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn host_key_refusals_are_hard_stops() {
    opt_in!();
    let sshd = Sshd::start();
    let signer = Arc::new(MemorySigner::generate("dev"));
    sshd.authorize(&signer.public_key_openssh());
    let auth = SshAuth::Key(signer.clone());
    let opts = ConnectOptions::default();

    // Declined at TOFU: refused, nothing written.
    let (_tmp, home) = temp_home();
    let r = SshConnection::connect(&sshd.target(), &auth, tofu(&home, &answer(false)), &opts).await;
    assert!(matches!(r, Err(SshError::HostKeyRejected { .. })), "{:?}", r.err());
    assert!(!home.join("known_hosts").exists());

    // A different key pinned in known_hosts for this host:port: changed, refused, no prompt.
    let other = MemorySigner::generate("other").public_key_openssh();
    let mut parts = other.split_whitespace();
    let line = format!("[127.0.0.1]:{} {} {}\n", sshd.port, parts.next().unwrap(), parts.next().unwrap());
    std::fs::write(home.join("known_hosts"), line).unwrap();
    let yes = answer(true);
    let r = SshConnection::connect(&sshd.target(), &auth, tofu(&home, &yes), &opts).await;
    assert!(matches!(r, Err(SshError::HostKeyChanged { known_hosts_line: Some(1), .. })), "{:?}", r.err());
    assert_eq!(yes.asked.load(Ordering::SeqCst), 0);

    // "Forget this server's key", then TOFU again works.
    assert_eq!(KnownHosts::in_dir(&home).forget("127.0.0.1", sshd.port).unwrap(), 1);
    SshConnection::connect(&sshd.target(), &auth, tofu(&home, &yes), &opts).await.expect("after forget");

    // Pinned (droplet): the right fingerprint connects, a wrong one is refused.
    let fp = fingerprint_of_openssh(&sshd.host_key_line()).unwrap();
    let (_tmp2, home2) = temp_home();
    let pinned = HostKeyPolicy::Pinned { known_hosts: KnownHosts::in_dir(&home2), fingerprint: fp };
    SshConnection::connect(&sshd.target(), &auth, pinned, &opts).await.expect("pinned");
    let wrong = HostKeyPolicy::Pinned {
        known_hosts: KnownHosts::in_dir(&home2),
        fingerprint: fingerprint_of_openssh(&other).unwrap(),
    };
    let r = SshConnection::connect(&sshd.target(), &auth, wrong, &opts).await;
    assert!(matches!(r, Err(SshError::HostKeyChanged { .. })), "{:?}", r.err());

    // A key the server does not list: login refused.
    let stranger = SshAuth::Key(Arc::new(MemorySigner::generate("stranger")));
    let r = SshConnection::connect(&sshd.target(), &stranger, tofu(&home, &yes), &opts).await;
    assert!(matches!(r, Err(SshError::AuthRejected { method: "publickey", .. })), "{:?}", r.err());
}

/// THE B1 RISK: OpenSSH user-certificate login. The device key is NOT in authorized_keys; sshd trusts only the CA.
#[tokio::test(flavor = "multi_thread")]
async fn openssh_certificate_login() {
    opt_in!();
    let sshd = Sshd::start();
    let signer = Arc::new(MemorySigner::generate("battalionos:test-device"));
    let pubkey = signer.public_key_openssh();
    let (_tmp, home) = temp_home();
    let opts = ConnectOptions::default();
    let yes = answer(true);

    // Without a certificate the bare key is refused (proves the cert is what lets us in).
    let r = SshConnection::connect(&sshd.target(), &SshAuth::Key(signer.clone()), tofu(&home, &yes), &opts).await;
    assert!(matches!(r, Err(SshError::AuthRejected { .. })), "{:?}", r.err());

    // A 1-hour certificate from the CA for principal `bos`: login, and the tunnel works.
    let cert = sshd.issue_cert(&pubkey, "bos", "-1m:+1h");
    assert!(cert.split_whitespace().next().unwrap().starts_with("ssh-ed25519-cert-v01"), "{cert}");
    let auth = SshAuth::Certificate { signer: signer.clone(), certificate_openssh: cert };
    let conn = SshConnection::connect(&sshd.target(), &auth, tofu(&home, &yes), &opts).await.expect("cert login");
    let r = conn.http("127.0.0.1", 18995, HttpRequest::get("/hello.txt")).await.unwrap();
    assert_eq!(r.text().trim(), "hello from bos-test");
    conn.disconnect().await;
    // sshd logs to stderr: read both streams of `docker logs`.
    let logs = Command::new("docker").args(["logs", &sshd.name]).output().unwrap();
    let all = format!("{}{}", String::from_utf8_lossy(&logs.stdout), String::from_utf8_lossy(&logs.stderr));
    assert!(all.contains("Accepted publickey for bos") && all.contains("ED25519-CERT"), "{all}");

    // Wrong principal: refused.
    let cert = sshd.issue_cert(&pubkey, "someone-else", "-1m:+1h");
    let auth = SshAuth::Certificate { signer: signer.clone(), certificate_openssh: cert };
    let r = SshConnection::connect(&sshd.target(), &auth, tofu(&home, &yes), &opts).await;
    assert!(matches!(r, Err(SshError::AuthRejected { method: "certificate", .. })), "{:?}", r.err());

    // Expired certificate: refused.
    let cert = sshd.issue_cert(&pubkey, "bos", "20200101:20200102");
    let auth = SshAuth::Certificate { signer: signer.clone(), certificate_openssh: cert };
    let r = SshConnection::connect(&sshd.target(), &auth, tofu(&home, &yes), &opts).await;
    assert!(matches!(r, Err(SshError::AuthRejected { .. })), "{:?}", r.err());

    // A certificate for another key than the signer's is caught before any network login.
    let other = MemorySigner::generate("other").public_key_openssh();
    let cert = sshd.issue_cert(&other, "bos", "-1m:+1h");
    let auth = SshAuth::Certificate { signer: signer.clone(), certificate_openssh: cert };
    let r = SshConnection::connect(&sshd.target(), &auth, tofu(&home, &yes), &opts).await;
    assert!(matches!(r, Err(SshError::BadKey(_))), "{:?}", r.err());
}

/// An auth source that counts how often the pool asked for a login (a droplet fetches a new cert each time).
struct CountingAuth {
    inner: SshAuth,
    calls: AtomicUsize,
}

impl AuthSource for CountingAuth {
    fn auth(&self) -> Pin<Box<dyn Future<Output = Result<SshAuth, SshError>> + Send + '_>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let a = self.inner.clone();
        Box::pin(async move { Ok(a) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tunnel_pool_reuses_closes_idle_and_reconnects() {
    opt_in!();
    let sshd = Sshd::start();
    let signer = Arc::new(MemorySigner::generate("dev"));
    sshd.authorize(&signer.public_key_openssh());
    let (_tmp, home) = temp_home();
    let auth = Arc::new(CountingAuth { inner: SshAuth::Key(signer.clone()), calls: AtomicUsize::new(0) });
    let settings = PoolSettings { idle: Duration::from_millis(300), ..Default::default() };
    let pool = TunnelPool::new(settings);
    pool.add_target("srv", PoolTarget { target: sshd.target(), policy: tofu(&home, &answer(true)), auth: auth.clone() })
        .await;

    // Connect on first use; reuse after.
    assert!(!pool.is_connected("srv").await);
    for _ in 0..3 {
        let r = pool.http("srv", "127.0.0.1", 18995, HttpRequest::get("/hello.txt")).await.unwrap();
        assert_eq!(r.status, 200);
    }
    assert_eq!(auth.calls.load(Ordering::SeqCst), 1, "one connection for three requests");

    // A held connection (a log follow) is not closed while idle.
    let held = pool.connection("srv").await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(pool.close_idle().await.is_empty());
    drop(held);

    // Idle and unheld: closed; the next request reconnects.
    assert_eq!(pool.close_idle().await, vec!["srv".to_string()]);
    assert!(!pool.is_connected("srv").await);
    pool.http("srv", "127.0.0.1", 18995, HttpRequest::get("/hello.txt")).await.unwrap();
    assert_eq!(auth.calls.load(Ordering::SeqCst), 2);

    // Network loss: the server side drops every session; the pool notices and reconnects.
    // The bracket keeps pkill from matching its own shell's command line.
    sshd.exec("pkill -f '[s]shd(-session)?: bos' || true");
    for _ in 0..50 {
        if !pool.is_connected("srv").await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    pool.http("srv", "127.0.0.1", 18995, HttpRequest::get("/hello.txt")).await.expect("reconnect after loss");
    assert_eq!(auth.calls.load(Ordering::SeqCst), 3);

    // Unknown target and removal.
    assert!(pool.connection("nope").await.is_err());
    pool.remove_target("srv").await;
    assert!(pool.connection("srv").await.is_err());
}

// ------------------------------------------------------------------ CM-K1: login through the BattalionOS vault

/// A sandboxed BattalionOS folder with a fresh vault (cheap KDF: these tests prove the wiring, not the cost).
fn temp_vault() -> (tempfile::TempDir, Arc<battalion_keystore::Keystore>) {
    let home = tempfile::Builder::new().prefix("bos-test-k1-").tempdir().unwrap();
    let opts = battalion_keystore::Options {
        kdf: battalion_keystore::KdfParams { memory_kib: 8 * 1024, iterations: 1, parallelism: 1 },
        reap_every: None,
        ..Default::default()
    };
    let ks = Arc::new(battalion_keystore::Keystore::open(home.path(), opts));
    ks.create("k1-test-passphrase").unwrap();
    (home, ks)
}

#[tokio::test(flavor = "multi_thread")]
async fn k1_vault_signer_logs_in_and_a_locked_vault_says_locked() {
    opt_in!();
    let sshd = Sshd::start_named("bos-test-k1");
    let (home, vault) = temp_vault();
    let signer = Arc::new(VaultSshSigner::new(vault.clone(), "app/test/ssh").expect("vault signer"));
    let public = signer.public_key_openssh();
    assert!(public.starts_with("ssh-ed25519 "), "{public}");
    sshd.authorize(&public);
    let ssh_dir = home.path().join("ssh");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    let auth = SshAuth::Key(signer.clone());
    let opts = ConnectOptions::default();

    // Unlocked: the vault signs the userauth blob and real OpenSSH accepts it.
    let yes = answer(true);
    let conn = SshConnection::connect(&sshd.target(), &auth, tofu(&ssh_dir, &yes), &opts).await.expect("vault key login");
    let r = conn.http("127.0.0.1", 18995, HttpRequest::get("/hello.txt")).await.expect("http over the vault login");
    assert_eq!(r.text().trim(), "hello from bos-test");
    conn.disconnect().await;

    // Locked: the login stops with Locked (the UI's unlock prompt), not a generic failure, and nothing is retried.
    vault.lock();
    match SshConnection::connect(&sshd.target(), &auth, tofu(&ssh_dir, &yes), &opts).await {
        Err(SshError::Locked) => {}
        Err(e) => panic!("expected Locked, got {e}"),
        Ok(_) => panic!("a locked vault logged in"),
    }
    assert!(SshError::Locked.to_string().starts_with("locked"));

    // Unlocked again with the passphrase: it works again.
    vault.unlock("k1-test-passphrase").unwrap();
    let conn = SshConnection::connect(&sshd.target(), &auth, tofu(&ssh_dir, &yes), &opts).await.expect("login after unlock");
    conn.disconnect().await;
    assert_eq!(yes.asked.load(Ordering::SeqCst), 1, "the host key was learned once");
}
