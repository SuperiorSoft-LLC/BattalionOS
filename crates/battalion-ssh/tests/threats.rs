// SPDX-License-Identifier: MPL-2.0
//! CM-SEC1: the CLOUD-MANAGER 4.9 threat-table rows this crate stops, as tests. No Docker: an in-process russh server on
//! 127.0.0.1:0 plays the server (or the man in the middle), so these run everywhere.
//!
//! - T8 (network attacker between PC and server): a pinned host key that changes is a hard stop, never a new TOFU prompt,
//!   including when the attacker offers a key of ANOTHER algorithm (the bypass CM-SEC1 fixed in `KnownHosts::lookup`);
//!   a pin from WebServices must match exactly; a TOFU "no" refuses.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use battalion_ssh::{ConnectOptions, HostKeyConfirm, HostKeyPolicy, KnownHosts, MemorySigner, SshAuth, SshConnection, SshError, SshTarget, TofuPrompt};

/// A throwaway ECDSA P-256 public key (made with `ssh-keygen -t ecdsa` for this test; its private half was deleted).
const OTHER_ALGO_KEY: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBI28Dzxx1HY77seX4wZrpON9iVPWYEbWMZaLm9LheeMGo5QXQolbu7VRU29MUYQa9ruKp5L5fDjIh47uENaMdJ8=";

struct Srv;
impl russh::server::Handler for Srv {
    type Error = russh::Error;
}

fn ed25519(seed: u8) -> russh::keys::PrivateKey {
    russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[seed; 32]))
}

/// An SSH server on 127.0.0.1:0 with host key `key`. It refuses every login (the tests only need the key exchange).
async fn server(key: russh::keys::PrivateKey) -> u16 {
    let config = Arc::new(russh::server::Config { keys: vec![key], auth_rejection_time: Duration::from_millis(1), ..Default::default() });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            let config = config.clone();
            tokio::spawn(async move {
                if let Ok(session) = russh::server::run_stream(config, sock, Srv).await {
                    let _ = session.await;
                }
            });
        }
    });
    port
}

struct Count {
    yes: bool,
    asked: AtomicUsize,
}
impl HostKeyConfirm for Count {
    fn confirm(&self, _p: TofuPrompt) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let yes = self.yes;
        Box::pin(async move { yes })
    }
}

/// A fresh, empty known_hosts folder for ONE test. SSH-FLAKE-1: the name used to come from the pid and the clock's low
/// 15 bits; tests in one binary share the pid and start together, so two tests got the same folder (one test's pin
/// showed up in, or was deleted from under, another). Now: OS randomness, and `create_dir` so a reused or stale
/// folder is a loud error, never a shared one. TEST-HYGIENE-1: the guard (keep it alive for the test) removes the folder
/// when dropped, also on a panic; it lives under TMP/TEMP.
fn home() -> (tempfile::TempDir, PathBuf) {
    let t = tempfile::Builder::new().prefix("cm-sec1-ssh-").tempdir().expect("a fresh test folder");
    let p = t.path().to_path_buf();
    (t, p)
}

fn target(port: u16) -> SshTarget {
    SshTarget { host: "127.0.0.1".into(), port, user: "nobody".into() }
}

fn opts() -> ConnectOptions {
    ConnectOptions { connect_timeout: Duration::from_secs(10), ..Default::default() }
}

fn auth() -> SshAuth {
    SshAuth::Key(Arc::new(MemorySigner::from_seed([7; 32], "test")))
}

async fn connect(port: u16, policy: HostKeyPolicy) -> Result<SshConnection, SshError> {
    SshConnection::connect(&target(port), &auth(), policy, &opts()).await
}

fn tofu(dir: &PathBuf, c: &Arc<Count>) -> HostKeyPolicy {
    HostKeyPolicy::Tofu { known_hosts: KnownHosts::in_dir(dir), confirm: c.clone() }
}

fn pin_line(dir: &PathBuf, port: u16, key_line: &str) {
    std::fs::write(dir.join("known_hosts"), format!("[127.0.0.1]:{port} {key_line}\n")).unwrap();
}

fn assert_hard_stop(r: Result<SshConnection, SshError>) {
    match r {
        Err(SshError::HostKeyChanged { .. }) => {}
        Err(e) => panic!("expected a host-key-changed hard stop, got {e}"),
        Ok(_) => panic!("expected a host-key-changed hard stop, got a connection"),
    }
}

/// The key check passed (TOFU or pin) and the run reached login, which this server always refuses.
fn assert_reached_login(r: Result<SshConnection, SshError>) {
    match r {
        Err(SshError::AuthRejected { .. }) => {}
        Err(e) => panic!("expected the key check to pass and login to be refused, got {e}"),
        Ok(_) => panic!("this server refuses every login"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t8_first_contact_asks_once_then_the_pin_holds() {
    let port = server(ed25519(1)).await;
    let (_guard, dir) = home();
    let c = Arc::new(Count { yes: true, asked: AtomicUsize::new(0) });
    assert_reached_login(connect(port, tofu(&dir, &c)).await);
    assert_eq!(c.asked.load(Ordering::SeqCst), 1, "first contact asks");
    assert_reached_login(connect(port, tofu(&dir, &c)).await);
    assert_eq!(c.asked.load(Ordering::SeqCst), 1, "a pinned key is not asked again");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t8_tofu_no_refuses_and_records_nothing() {
    let port = server(ed25519(2)).await;
    let (_guard, dir) = home();
    let c = Arc::new(Count { yes: false, asked: AtomicUsize::new(0) });
    match connect(port, tofu(&dir, &c)).await {
        Err(SshError::HostKeyRejected { .. }) => {}
        Err(e) => panic!("expected host-key-rejected, got {e}"),
        Ok(_) => panic!("a refused key must not connect"),
    }
    assert!(!dir.join("known_hosts").exists() || std::fs::read_to_string(dir.join("known_hosts")).unwrap().trim().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t8_same_algorithm_key_change_is_a_hard_stop() {
    let port = server(ed25519(3)).await;
    let (_guard, dir) = home();
    let pinned = ed25519(4).public_key().to_openssh().unwrap();
    pin_line(&dir, port, &pinned);
    let c = Arc::new(Count { yes: true, asked: AtomicUsize::new(0) });
    assert_hard_stop(connect(port, tofu(&dir, &c)).await);
    assert_eq!(c.asked.load(Ordering::SeqCst), 0, "a changed key is never offered as a new one");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The CM-SEC1 fix: the host is pinned under an ECDSA key; the "server" (a man in the middle) offers ed25519. russh's
/// own check calls that "unknown", which used to produce a fresh TOFU prompt the person could accept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t8_other_algorithm_key_is_a_hard_stop_not_a_new_tofu_prompt() {
    let port = server(ed25519(5)).await;
    let (_guard, dir) = home();
    pin_line(&dir, port, OTHER_ALGO_KEY);
    let c = Arc::new(Count { yes: true, asked: AtomicUsize::new(0) });
    assert_hard_stop(connect(port, tofu(&dir, &c)).await);
    assert_eq!(c.asked.load(Ordering::SeqCst), 0, "TOFU bypass: the person was asked to trust a man in the middle");
    let kh = std::fs::read_to_string(dir.join("known_hosts")).unwrap();
    assert!(!kh.contains("ssh-ed25519"), "the attacker's key must not be learned");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t8_a_webservices_pin_must_match_exactly() {
    let key = ed25519(6);
    let right = key.public_key().fingerprint(russh::keys::HashAlg::Sha256).to_string();
    let wrong = ed25519(7).public_key().fingerprint(russh::keys::HashAlg::Sha256).to_string();
    let port = server(key).await;
    let (_guard, dir) = home();
    assert_hard_stop(connect(port, HostKeyPolicy::Pinned { known_hosts: KnownHosts::in_dir(&dir), fingerprint: wrong }).await);
    assert!(!dir.join("known_hosts").exists(), "a refused pin records nothing");
    assert_reached_login(connect(port, HostKeyPolicy::Pinned { known_hosts: KnownHosts::in_dir(&dir), fingerprint: right }).await);
    // The pin is recorded, so a later TOFU connection sees the same key without asking.
    let c = Arc::new(Count { yes: false, asked: AtomicUsize::new(0) });
    assert_reached_login(connect(port, tofu(&dir, &c)).await);
    assert_eq!(c.asked.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(&dir);
}
