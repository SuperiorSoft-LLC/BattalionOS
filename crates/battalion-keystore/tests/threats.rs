// SPDX-License-Identifier: MPL-2.0
//! CM-SEC1: CLOUD-MANAGER 4.9 rows T1 (stolen disk / copied BattalionOS folder) and T2 (malware as the user) as far as
//! the vault itself can stop them, through the public API only. Cheap KDF settings; temp dirs only (never the owner's
//! keystore).

use battalion_keystore::{Clock, Error, KdfParams, KeyUse, Keystore, NoLatch, Options};

const CMD: &str = "app/example/cmd";
const SSH: &str = "app/example/ssh";

/// A vault with one key of each use (what an app makes on first use).
trait CreateKeys {
    fn create_keys(&self, pass: &str) -> Result<(), Error>;
}
impl CreateKeys for Keystore {
    fn create_keys(&self, pass: &str) -> Result<(), Error> {
        self.create(pass)?;
        self.ensure_key(CMD, KeyUse::Sign)?;
        self.ensure_key(SSH, KeyUse::Ssh).map(drop)
    }
}
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const PASS: &str = "correct horse battery staple";

struct Fake(AtomicU64);
impl Clock for Fake {
    fn now(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::SeqCst))
    }
}

fn opts() -> Options {
    Options { kdf: KdfParams { memory_kib: 8 * 1024, iterations: 1, parallelism: 1 }, reap_every: None, lock_after: Duration::from_secs(60), ..Options::default() }
}

fn open(home: &std::path::Path) -> (Keystore, Arc<Fake>) {
    let clock = Arc::new(Fake(AtomicU64::new(0)));
    (Keystore::open_with(home, opts(), Box::new(NoLatch), clock.clone()), clock)
}

fn verifies(ks: &Keystore, msg: &[u8], sig: &str) -> bool {
    let pk = minisign_verify::PublicKey::from_base64(&ks.public(CMD).unwrap()).unwrap();
    pk.verify(msg, &minisign_verify::Signature::decode(sig).unwrap(), false).is_ok()
}

fn vault_json(home: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(home.join("keystore").join("vault.json")).unwrap()).unwrap()
}

fn write_vault_json(home: &std::path::Path, v: &serde_json::Value) {
    std::fs::write(home.join("keystore").join("vault.json"), serde_json::to_vec_pretty(v).unwrap()).unwrap();
}

// ---------------------------------------------------------------- T1

#[test]
fn t1_a_copied_folder_opens_only_with_the_passphrase() {
    let a = tempfile::tempdir().unwrap();
    let (ks, _) = open(a.path());
    ks.create_keys(PASS).unwrap();
    let public = ks.public(CMD).unwrap();
    // The thief copies the folder.
    let b = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(b.path().join("keystore")).unwrap();
    for f in ["vault.json", "vault.bin"] {
        std::fs::copy(a.path().join("keystore").join(f), b.path().join("keystore").join(f)).unwrap();
    }
    let (stolen, _) = open(b.path());
    assert!(!stolen.is_unlocked());
    assert_eq!(stolen.sign(CMD, b"x", "t"), Err(Error::Locked));
    for guess in ["", "password", "correct horse battery stapl", "Correct horse battery staple"] {
        assert_eq!(stolen.unlock(guess), Err(Error::WrongPassphrase), "{guess:?}");
    }
    stolen.unlock(PASS).unwrap();
    assert_eq!(stolen.public(CMD).unwrap(), public);
}

#[test]
fn t1_no_key_material_in_vault_json() {
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    ks.create_keys(PASS).unwrap();
    let text = std::fs::read_to_string(home.path().join("keystore").join("vault.json")).unwrap();
    assert!(!text.contains(PASS));
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    // Only the KDF, public keys and the sealed VMK; nothing named like a private key.
    let lower = text.to_ascii_lowercase();
    for word in ["secret", "private", "seed", "\"sk\"", "vmk\""] {
        assert!(!lower.contains(word), "{word} in vault.json");
    }
    assert_eq!(v["kdf"]["alg"], "argon2id");
}

#[test]
fn t1_lowering_the_kdf_cost_in_vault_json_does_not_open_the_vault() {
    // An attacker with write access to the folder edits the KDF cost down to brute-force faster: the passphrase wrap is
    // bound to its parameters (AEAD associated data), so even the right passphrase fails with the edited ones.
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    ks.create_keys(PASS).unwrap();
    let mut v = vault_json(home.path());
    v["kdf"]["t"] = 1.into();
    v["kdf"]["m"] = 8.into();
    write_vault_json(home.path(), &v);
    let (ks, _) = open(home.path());
    assert!(ks.unlock(PASS).is_err());
}

#[test]
fn t1_a_planted_kdf_memory_cost_is_bounded() {
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    ks.create_keys(PASS).unwrap();
    let mut v = vault_json(home.path());
    v["kdf"]["m"] = (4u64 * 1024 * 1024 * 1024).min(u32::MAX as u64).into();
    write_vault_json(home.path(), &v);
    let (ks, _) = open(home.path());
    assert!(matches!(ks.unlock(PASS), Err(Error::Corrupt(_))));
}

/// CM-SEC1 finding, fixed in CM-SEC2: the KDF passes (`t`) and lanes (`p`) of an existing `vault.json` are bounded like
/// its memory (`max_kdf_iterations`, `max_kdf_parallelism`), so a planted `t` of u32::MAX is refused at once.
#[test]
fn t1_a_planted_kdf_time_cost_is_bounded() {
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    ks.create_keys(PASS).unwrap();
    let mut v = vault_json(home.path());
    v["kdf"]["t"] = u32::MAX.into();
    write_vault_json(home.path(), &v);
    let path = home.path().to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (ks, _) = open(&path);
        let _ = tx.send(ks.unlock(PASS));
    });
    let r = rx.recv_timeout(Duration::from_secs(10)).expect("unlock still running after 10 s: the planted cost is not bounded");
    assert!(matches!(r, Err(Error::Corrupt(_))));
}

#[test]
fn t1_a_planted_kdf_lane_count_is_bounded() {
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    ks.create_keys(PASS).unwrap();
    let mut v = vault_json(home.path());
    v["kdf"]["p"] = 0xFF_FFFFu32.into();
    write_vault_json(home.path(), &v);
    let (ks, _) = open(home.path());
    assert!(matches!(ks.unlock(PASS), Err(Error::Corrupt(_))));
}

#[test]
fn t1_a_vault_bin_from_another_vault_is_refused() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    open(a.path()).0.create_keys(PASS).unwrap();
    open(b.path()).0.create_keys(PASS).unwrap();
    std::fs::copy(b.path().join("keystore").join("vault.bin"), a.path().join("keystore").join("vault.bin")).unwrap();
    let (ks, _) = open(a.path());
    assert!(matches!(ks.unlock(PASS), Err(Error::Corrupt(_))));
    // And a public key edited in vault.json (to make a victim pin the attacker's key) breaks the header binding.
    let c = tempfile::tempdir().unwrap();
    open(c.path()).0.create_keys(PASS).unwrap();
    let mut v = vault_json(c.path());
    let other = vault_json(b.path());
    v["publics"][CMD] = other["publics"][CMD].clone();
    write_vault_json(c.path(), &v);
    assert!(open(c.path()).0.unlock(PASS).is_err());
}

#[test]
fn t1_a_short_passphrase_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    assert_eq!(ks.create_keys("1234567"), Err(Error::WeakPassphrase));
    ks.create_keys(PASS).unwrap();
    assert_eq!(ks.change_passphrase(PASS, "short"), Err(Error::WeakPassphrase));
    assert_eq!(ks.change_passphrase("wrong passphrase!", "a much longer passphrase"), Err(Error::WrongPassphrase));
}

// ---------------------------------------------------------------- T2

#[test]
fn t2_nothing_signs_while_locked_and_the_idle_lock_holds() {
    let home = tempfile::tempdir().unwrap();
    let (ks, clock) = open(home.path());
    ks.create_keys(PASS).unwrap();
    let sig = ks.sign(CMD, b"m", "battalionos-services-v1").unwrap();
    assert!(verifies(&ks, b"m", &sig));
    ks.lock();
    assert_eq!(ks.sign(CMD, b"m", "t"), Err(Error::Locked));
    assert_eq!(ks.ssh_sign(SSH, b"m"), Err(Error::Locked));
    ks.unlock(PASS).unwrap();
    clock.0.fetch_add(59_999, Ordering::SeqCst);
    assert!(ks.sign(CMD, b"m", "t").is_ok(), "use resets the idle timer");
    clock.0.fetch_add(60_000, Ordering::SeqCst);
    assert_eq!(ks.sign(CMD, b"m", "t"), Err(Error::Locked));
    assert!(!ks.is_unlocked());
}

#[test]
fn t2_checking_the_passphrase_does_not_unlock() {
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    ks.create_keys(PASS).unwrap();
    ks.lock();
    ks.verify_passphrase(PASS).unwrap();
    assert!(!ks.is_unlocked());
}

#[test]
fn t2_each_key_does_only_its_job() {
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    ks.create_keys(PASS).unwrap();
    assert_eq!(ks.sign(SSH, b"m", "t"), Err(Error::WrongKeyType), "the SSH key never signs commands");
    assert_eq!(ks.ssh_sign(CMD, b"m"), Err(Error::WrongKeyType), "the signing key never signs SSH");
    assert_ne!(ks.public(CMD).unwrap(), ks.public(SSH).unwrap());
}

#[test]
fn t2_signatures_are_prehashed_and_the_trusted_comment_cannot_add_lines() {
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    ks.create_keys(PASS).unwrap();
    let sig = ks.sign(CMD, b"m", "a\ntrusted comment: forged\r\nx").unwrap();
    assert_eq!(sig.lines().count(), 4, "{sig}");
    assert!(verifies(&ks, b"m", &sig));
    assert!(!verifies(&ks, b"m2", &sig));
    // Not the legacy (non-prehashed) form: a verifier that allows only `ED` accepts it (checked in `verifies`).
    use base64::Engine;
    let bin = base64::engine::general_purpose::STANDARD.decode(sig.lines().nth(1).unwrap()).unwrap();
    assert_eq!(&bin[..2], b"ED", "prehashed minisign signature");
}

#[test]
fn t2_debug_and_errors_hold_no_secret() {
    let home = tempfile::tempdir().unwrap();
    let (ks, _) = open(home.path());
    ks.create_keys(PASS).unwrap();
    let d = format!("{ks:?}");
    assert!(d.len() < 300 && !d.contains(PASS), "{d}");
    for e in [ks.unlock("nope nope nope").unwrap_err(), ks.ssh_sign(CMD, b"m").unwrap_err()] {
        let t = format!("{e} {e:?}");
        assert!(!t.contains(PASS) && !t.contains("nope"), "{t}");
    }
}
