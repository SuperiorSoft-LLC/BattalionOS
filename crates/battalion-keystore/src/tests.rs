// SPDX-License-Identifier: MPL-2.0
use super::*;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use std::sync::atomic::{AtomicU64, Ordering};

const PASS: &str = "correct horse battery staple";
const CMD: &str = "app/example/cmd";
const SSH: &str = "app/example/ssh";

/// A vault with one key of each use (what an app makes on first use).
trait CreateKeys {
    fn create_keys(&self, pass: &str) -> Result<()>;
}
impl CreateKeys for Keystore {
    fn create_keys(&self, pass: &str) -> Result<()> {
        self.create(pass)?;
        self.ensure_key(CMD, KeyUse::Sign)?;
        self.ensure_key(SSH, KeyUse::Ssh).map(drop)
    }
}

struct FakeClock(AtomicU64);
impl FakeClock {
    fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}
impl Clock for FakeClock {
    fn now(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::SeqCst))
    }
}

/// A test latch: "this device" is a secret only this latch holds (stands in for a TPM key).
struct TestLatch(u8);
impl Latch for TestLatch {
    fn kind(&self) -> &str {
        "test"
    }
    fn available(&self) -> bool {
        true
    }
    fn wrap(&self, vmk: &[u8; VMK_LEN], aad: &[u8]) -> Result<LatchBlob> {
        let key = [self.0; 32];
        let (n, ct) = vault::seal(&key, aad, vmk)?;
        Ok(LatchBlob { kind: "test".into(), key_name: "k".into(), blob: B64.encode([n, ct].concat()) })
    }
    fn unwrap(&self, blob: &LatchBlob, aad: &[u8]) -> Result<Zeroizing<[u8; VMK_LEN]>> {
        let b = B64.decode(&blob.blob).unwrap();
        let p = vault::open(&[self.0; 32], aad, &b[..24], &b[24..]).ok_or(Error::LatchUnavailable)?;
        vault::to_vmk(&p)
    }
}

struct Dir(PathBuf);
impl Dir {
    fn new(tag: &str) -> Dir {
        // TEST-HYGIENE-1: a fresh random folder under TMP/TEMP; Drop below removes it (also on a panic).
        Dir(tempfile::Builder::new().prefix(&format!("bos-keystore-{tag}-")).tempdir().unwrap().keep())
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn opts() -> Options {
    Options { kdf: KdfParams { memory_kib: 64, iterations: 1, parallelism: 1 }, reap_every: None, ..Options::default() }
}

fn ks(home: &Path) -> Keystore {
    Keystore::open(home, opts())
}

fn ks_clock(home: &Path, clock: Arc<FakeClock>, lock_after_ms: u64) -> Keystore {
    Keystore::open_with(home, Options { lock_after: Duration::from_millis(lock_after_ms), ..opts() }, Box::new(NoLatch), clock)
}

fn ssh_pub(line: &str) -> VerifyingKey {
    let b = B64.decode(line.split(' ').nth(1).unwrap()).unwrap();
    assert_eq!(&b[..15], b"\0\0\0\x0bssh-ed25519");
    VerifyingKey::from_bytes(b[19..51].try_into().unwrap()).unwrap()
}

fn ssh_sig(blob: &[u8]) -> Signature {
    assert_eq!(&blob[..15], b"\0\0\0\x0bssh-ed25519");
    assert_eq!(&blob[15..19], &64u32.to_be_bytes());
    Signature::from_bytes(blob[19..83].try_into().unwrap())
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

#[test]
fn create_then_sign_ssh_sign_and_public_verify_and_survive_relock_and_reopen() {
    let d = Dir::new("roundtrip");
    let k = ks(&d.0);
    assert!(!k.exists());
    assert_eq!(k.unlock(PASS), Err(Error::NoVault));
    k.create_keys(PASS).unwrap();
    assert!(k.exists() && k.is_unlocked());
    assert!(d.0.join("keystore/vault.json").is_file() && d.0.join("keystore/vault.bin").is_file());

    let sig = k.sign(CMD, b"command bytes", "cmd:1").unwrap();
    let mpub = k.public(CMD).unwrap();
    let pk = minisign_verify::PublicKey::from_base64(&mpub).unwrap();
    pk.verify(b"command bytes", &minisign_verify::Signature::decode(&sig).unwrap(), false).unwrap();
    assert!(pk.verify(b"other bytes", &minisign_verify::Signature::decode(&sig).unwrap(), false).is_err());

    let spub = k.public(SSH).unwrap();
    assert!(spub.starts_with("ssh-ed25519 "));
    let blob = k.ssh_sign(SSH, b"session data").unwrap();
    ssh_pub(&spub).verify(b"session data", &ssh_sig(&blob)).unwrap();

    // Roles are separate: a command key never signs SSH data, and the other way round.
    assert_eq!(k.sign(SSH, b"x", "t"), Err(Error::WrongKeyType));
    assert_eq!(k.ssh_sign(CMD, b"x"), Err(Error::WrongKeyType));

    k.lock();
    assert!(!k.is_unlocked());
    assert_eq!(k.public(CMD).unwrap(), mpub, "public works while locked");
    let again = ks(&d.0);
    again.unlock(PASS).unwrap();
    assert_eq!(again.public(CMD).unwrap(), mpub);
    assert_eq!(again.public(SSH).unwrap(), spub);
    ssh_pub(&spub).verify(b"s2", &ssh_sig(&again.ssh_sign(SSH, b"s2").unwrap())).unwrap();
}

#[test]
fn a_wrong_passphrase_is_refused_and_leaves_it_locked() {
    let d = Dir::new("wrongpass");
    let k = ks(&d.0);
    k.create_keys(PASS).unwrap();
    k.lock();
    assert_eq!(k.unlock("correct horse battery stapler"), Err(Error::WrongPassphrase));
    assert_eq!(k.unlock(""), Err(Error::WrongPassphrase));
    assert_eq!(k.verify_passphrase("nope nope nope"), Err(Error::WrongPassphrase));
    assert!(!k.is_unlocked() && !k.holds_secrets());
    assert_eq!(k.sign(CMD, b"x", "t"), Err(Error::Locked));
    assert_eq!(k.ssh_sign(SSH, b"x"), Err(Error::Locked));
    k.verify_passphrase(PASS).unwrap();
    assert!(!k.is_unlocked(), "verify does not unlock");
    k.unlock(PASS).unwrap();
}

#[test]
fn no_api_returns_key_bytes() {
    let d = Dir::new("nobytes");
    let k = ks(&d.0);
    k.create_keys(PASS).unwrap();
    let mut secrets = k.secret_seeds();
    assert_eq!(secrets.len(), 2, "two keys");
    secrets.push(*k.unlock_vmk_for_test(PASS));

    // Everything the API can hand out, plus what sits on disk.
    let mut outputs: Vec<Vec<u8>> = vec![
        k.sign(CMD, b"data", "tc").unwrap().into_bytes(),
        k.ssh_sign(SSH, b"data").unwrap(),
        k.public(CMD).unwrap().into_bytes(),
        k.public(SSH).unwrap().into_bytes(),
        format!("{k:?}").into_bytes(),
        std::fs::read(d.0.join("keystore/vault.json")).unwrap(),
        std::fs::read(d.0.join("keystore/vault.bin")).unwrap(),
    ];
    for e in [k.sign(SSH, b"", ""), Err(Error::Locked)] {
        outputs.push(format!("{e:?} {}", e.as_ref().err().map(|e| e.to_string()).unwrap_or_default()).into_bytes());
    }
    for s in &secrets {
        let forms: Vec<Vec<u8>> = vec![
            s.to_vec(),
            s[..16].to_vec(),
            B64.encode(s).into_bytes(),
            s.iter().map(|b| format!("{b:02x}")).collect::<String>().into_bytes(),
            format!("{s:?}").into_bytes(),
        ];
        for out in &outputs {
            for f in &forms {
                assert!(!out.windows(f.len()).any(|w| w == &f[..]), "a secret leaked into an output");
            }
        }
    }
    // Lock wipes them.
    k.lock();
    assert!(k.secret_seeds().is_empty());
}

#[test]
fn a_copied_vault_without_the_passphrase_opens_nothing() {
    let d = Dir::new("copied");
    let k = Keystore::open_with(&d.0, opts(), Box::new(TestLatch(7)), Arc::new(SystemClock::default()));
    k.create_keys(PASS).unwrap();
    k.remember_on_device(PASS).unwrap();
    let mpub = k.public(CMD).unwrap();
    let thief = Dir::new("copied-thief");
    copy_dir(&d.0, &thief.0);

    // On another machine: no latch at all, and a latch that is not this device's.
    for c in [ks(&thief.0), Keystore::open_with(&thief.0, opts(), Box::new(TestLatch(9)), Arc::new(SystemClock::default()))] {
        assert!(c.exists() && !c.is_unlocked());
        assert_eq!(c.sign(CMD, b"x", "t"), Err(Error::Locked));
        assert_eq!(c.ssh_sign(SSH, b"x"), Err(Error::Locked));
        for guess in ["", "password", "correct horse battery", "Correct horse battery staple"] {
            assert_eq!(c.unlock(guess), Err(Error::WrongPassphrase));
        }
        assert_eq!(c.unlock_with_latch(), Err(Error::LatchUnavailable));
        assert!(!c.holds_secrets());
        assert_eq!(c.public(CMD).unwrap(), mpub, "only the public half is readable");
    }
    // The same device's latch still opens the original.
    k.lock();
    k.unlock_with_latch().unwrap();
    assert!(k.is_unlocked());
}

#[test]
fn it_auto_locks_after_lock_after_of_no_use() {
    let d = Dir::new("autolock");
    let clock = Arc::new(FakeClock(AtomicU64::new(0)));
    let k = ks_clock(&d.0, clock.clone(), 1000);
    k.create_keys(PASS).unwrap();
    clock.advance(999);
    k.sign(CMD, b"x", "t").unwrap(); // use resets the idle timer
    clock.advance(999);
    k.ssh_sign(SSH, b"x").unwrap();
    clock.advance(1000);
    assert_eq!(k.sign(CMD, b"x", "t"), Err(Error::Locked));
    assert!(!k.holds_secrets(), "the keys are wiped, not just refused");

    // tick() applies it with no request, and public() does not count as use.
    k.unlock(PASS).unwrap();
    clock.advance(600);
    k.public(SSH).unwrap();
    clock.advance(600);
    k.tick();
    assert!(!k.holds_secrets());

    // The setting can change at run time.
    k.unlock(PASS).unwrap();
    k.set_lock_after(Duration::from_millis(100));
    clock.advance(100);
    assert!(!k.is_unlocked());
}

#[test]
fn a_stay_open_unlock_has_no_idle_lock_until_lock_and_the_next_unlock_chooses_again() {
    let d = Dir::new("stayopen");
    let clock = Arc::new(FakeClock(AtomicU64::new(0)));
    let k = ks_clock(&d.0, clock.clone(), 1000);
    k.create_keys(PASS).unwrap();
    k.lock();
    k.unlock_stay(PASS, true).unwrap();
    assert!(k.is_stay_open());
    clock.advance(10_000_000);
    k.tick();
    assert!(k.is_unlocked() && k.is_stay_open(), "no idle lock while it stays open");
    assert!(k.sign(CMD, b"x", "t").is_ok());
    k.lock();
    assert!(!k.is_unlocked() && !k.is_stay_open(), "Lock still locks");
    // Unchecked is today's behaviour.
    k.unlock_stay(PASS, false).unwrap();
    assert!(!k.is_stay_open());
    clock.advance(1000);
    assert!(!k.is_unlocked());
    // A plain unlock never stays open.
    k.unlock(PASS).unwrap();
    assert!(!k.is_stay_open());
}

#[test]
fn the_background_reaper_locks_an_idle_vault_with_no_call() {
    let d = Dir::new("reaper");
    let k = Keystore::open(&d.0, Options { lock_after: Duration::from_millis(50), reap_every: Some(Duration::from_millis(10)), ..opts() });
    k.create_keys(PASS).unwrap();
    let t0 = Instant::now();
    while k.holds_secrets() && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!k.holds_secrets());
}

#[test]
fn create_refuses_an_existing_vault_and_a_short_passphrase() {
    let d = Dir::new("create");
    let k = ks(&d.0);
    assert_eq!(k.create("short"), Err(Error::WeakPassphrase));
    assert!(!k.exists());
    k.create_keys(PASS).unwrap();
    let before = std::fs::read(d.0.join("keystore/vault.bin")).unwrap();
    assert_eq!(ks(&d.0).create_keys(PASS), Err(Error::AlreadyExists));
    assert_eq!(std::fs::read(d.0.join("keystore/vault.bin")).unwrap(), before, "never overwritten");
}

#[test]
fn change_passphrase_keeps_the_keys() {
    let d = Dir::new("change");
    let k = ks(&d.0);
    k.create_keys(PASS).unwrap();
    let spub = k.public(SSH).unwrap();
    assert_eq!(k.change_passphrase("wrong wrong", "another good one"), Err(Error::WrongPassphrase));
    assert_eq!(k.change_passphrase(PASS, "short"), Err(Error::WeakPassphrase));
    k.change_passphrase(PASS, "another good one").unwrap();
    k.lock();
    assert_eq!(k.unlock(PASS), Err(Error::WrongPassphrase));
    k.unlock("another good one").unwrap();
    assert_eq!(k.public(SSH).unwrap(), spub);
}

#[test]
fn tampered_vault_files_are_refused() {
    let d = Dir::new("tamper");
    let k = ks(&d.0);
    k.create_keys(PASS).unwrap();
    k.lock();
    let jp = d.0.join("keystore/vault.json");
    let orig = std::fs::read_to_string(&jp).unwrap();

    // A swapped public key (an attacker's key shown to the person while locked) fails at unlock.
    let mut v: serde_json::Value = serde_json::from_str(&orig).unwrap();
    v["publics"][SSH] = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA x".into();
    std::fs::write(&jp, v.to_string()).unwrap();
    assert!(k.unlock(PASS).is_err() && !k.holds_secrets());

    // Weaker KDF parameters do not open it either, and a huge one is refused before any work.
    let mut v: serde_json::Value = serde_json::from_str(&orig).unwrap();
    v["kdf"]["t"] = 2.into();
    std::fs::write(&jp, v.to_string()).unwrap();
    assert_eq!(k.unlock(PASS), Err(Error::WrongPassphrase));
    v["kdf"]["m"] = (u32::MAX).into();
    std::fs::write(&jp, v.to_string()).unwrap();
    assert!(matches!(k.unlock(PASS), Err(Error::Corrupt(_))));

    // A flipped byte in vault.bin.
    std::fs::write(&jp, &orig).unwrap();
    let bp = d.0.join("keystore/vault.bin");
    let mut bin = std::fs::read(&bp).unwrap();
    let last = bin.len() - 1;
    bin[last] ^= 1;
    std::fs::write(&bp, &bin).unwrap();
    assert!(matches!(k.unlock(PASS), Err(Error::Corrupt(_))));
    bin[last] ^= 1;
    std::fs::write(&bp, &bin).unwrap();
    k.unlock(PASS).unwrap();
}

#[test]
fn the_latch_is_off_by_default_and_works_through_the_trait() {
    let d = Dir::new("latch");
    let k = ks(&d.0);
    k.create_keys(PASS).unwrap();
    assert_eq!(k.remember_on_device(PASS), Err(Error::LatchUnavailable));
    assert!(!k.remembered_on_device().unwrap());
    k.lock();
    assert_eq!(k.unlock_with_latch(), Err(Error::LatchUnavailable));

    let l = Keystore::open_with(&d.0, opts(), Box::new(TestLatch(3)), Arc::new(SystemClock::default()));
    assert_eq!(l.unlock_with_latch(), Err(Error::LatchNotSet));
    assert_eq!(l.remember_on_device("wrong passphrase"), Err(Error::WrongPassphrase));
    l.remember_on_device(PASS).unwrap();
    assert!(l.remembered_on_device().unwrap());
    l.unlock_with_latch().unwrap();
    l.sign(CMD, b"x", "t").unwrap();
    l.lock();
    l.forget_on_device().unwrap();
    assert_eq!(l.unlock_with_latch(), Err(Error::LatchNotSet));
}

// ---------------------------------------------------------------- SVC-APP-2: named records, values, schema 1

#[test]
fn names_are_checked() {
    for good in ["a", "app/org.example.notes/device", "os/x-1_2"] {
        assert!(valid_name(good), "{good}");
    }
    for bad in ["", "/a", "a/", "a//b", "a/../b", "./a", "a b", "a\\b", "ä", &"x".repeat(MAX_NAME_LEN + 1)] {
        assert!(!valid_name(bad), "{bad:?}");
    }
    let d = Dir::new("names");
    let k = ks(&d.0);
    k.create(PASS).unwrap();
    assert_eq!(k.ensure_key("../x", KeyUse::Sign), Err(Error::BadName));
    assert_eq!(k.value_put("a b", b"v"), Err(Error::BadName));
}

#[test]
fn keys_are_made_on_first_use_and_keep_their_use() {
    let d = Dir::new("ensure");
    let k = ks(&d.0);
    k.create(PASS).unwrap();
    assert_eq!(k.public(CMD), Err(Error::NotFound(CMD.into())));
    let p = k.ensure_key(CMD, KeyUse::Sign).unwrap();
    assert_eq!(k.ensure_key(CMD, KeyUse::Sign).unwrap(), p, "the same key again");
    assert_eq!(k.ensure_key(CMD, KeyUse::Ssh), Err(Error::WrongKeyType));
    k.lock();
    assert_eq!(k.ensure_key(CMD, KeyUse::Sign).unwrap(), p, "an existing key answers while locked");
    assert_eq!(k.ensure_key("app/example/new", KeyUse::Sign), Err(Error::Locked), "a new key needs the vault open");
    k.unlock(PASS).unwrap();
    let s = k.ensure_key(SSH, KeyUse::Ssh).unwrap();
    assert!(s.starts_with("ssh-ed25519 "));
    // Survives a reopen, and the public copy is readable locked.
    let again = ks(&d.0);
    assert_eq!(again.public(SSH).unwrap(), s);
    again.unlock(PASS).unwrap();
    ssh_pub(&s).verify(b"d", &ssh_sig(&again.ssh_sign(SSH, b"d").unwrap())).unwrap();
}

#[test]
fn values_round_trip_sealed_and_are_never_keys() {
    let d = Dir::new("values");
    let k = ks(&d.0);
    k.create_keys(PASS).unwrap();
    k.value_put("app/example/token", b"t0ps3cret-value").unwrap();
    assert_eq!(&**k.value_get("app/example/token").unwrap(), b"t0ps3cret-value");
    k.value_put("app/example/token", b"second").unwrap();
    assert_eq!(&**k.value_get("app/example/token").unwrap(), b"second");
    assert_eq!(k.value_get(CMD), Err(Error::WrongKeyType), "a key is never read out as a value");
    assert_eq!(k.value_put(CMD, b"x"), Err(Error::WrongKeyType));
    assert_eq!(k.sign("app/example/token", b"x", "t"), Err(Error::WrongKeyType));
    assert_eq!(k.value_put("app/example/big", &vec![0u8; opts().max_value_bytes + 1]), Err(Error::TooLarge));
    let disk = [std::fs::read(d.0.join("keystore/vault.json")).unwrap(), std::fs::read(d.0.join("keystore/vault.bin")).unwrap()].concat();
    assert!(!disk.windows(6).any(|w| w == b"second"), "values are sealed on disk");
    assert!(!String::from_utf8_lossy(&disk).contains("token"), "value names are sealed too");
    k.lock();
    assert_eq!(k.value_get("app/example/token"), Err(Error::Locked));
    let again = ks(&d.0);
    again.unlock(PASS).unwrap();
    assert_eq!(&**again.value_get("app/example/token").unwrap(), b"second");
    assert_eq!(again.list("app/example/").unwrap().len(), 3);
    assert!(again.remove("app/example/token").unwrap());
    assert!(!again.remove("app/example/token").unwrap());
    again.value_put("app/other/x", b"1").unwrap();
    assert_eq!(again.remove_prefix("app/example/").unwrap(), 2);
    assert_eq!(again.public(CMD), Err(Error::NotFound(CMD.into())));
    assert_eq!(again.list("").unwrap(), vec![("app/other/x".to_string(), RecordKind::Value)]);
    // The public copy follows the removal.
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.0.join("keystore/vault.json")).unwrap()).unwrap();
    assert!(v["publics"].as_object().unwrap().is_empty(), "{v}");
}

/// Write a CM-A6 (schema 1) vault by hand: two fixed keys, both bound to the v1 header.
/// CRYPTO-TAG-1: a new wrap names its AEAD; a wrap with no `alg` (vaults before the tag) opens as XChaCha20-Poly1305;
/// an unknown `alg` is refused as damage, never guessed.
#[test]
fn wrap_alg_is_written_absent_means_xchacha_and_unknown_is_refused() {
    let d = Dir::new("wrapalg");
    let k = ks(&d.0);
    k.create_keys(PASS).unwrap();
    k.lock();
    let jp = d.0.join("keystore/vault.json");
    let orig = std::fs::read_to_string(&jp).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&orig).unwrap();
    assert_eq!(v["wraps"]["passphrase"]["alg"], "xchacha20poly1305");
    v["wraps"]["passphrase"].as_object_mut().unwrap().remove("alg");
    std::fs::write(&jp, v.to_string()).unwrap();
    k.unlock(PASS).unwrap();
    k.lock();
    v["wraps"]["passphrase"]["alg"] = "aes-256-gcm".into();
    std::fs::write(&jp, v.to_string()).unwrap();
    assert!(matches!(k.unlock(PASS), Err(Error::Corrupt(_))));
    assert!(!k.holds_secrets());
}

fn write_schema1(dir: &Path, pass: &str) -> (String, String) {
    std::fs::create_dir_all(dir).unwrap();
    let vmk = Zeroizing::new(vault::random::<VMK_LEN>().unwrap());
    let keys = [("services-device", vault::new_key().unwrap()), ("ssh-device", vault::new_key().unwrap())];
    let publics: BTreeMap<String, String> =
        keys.iter().map(|(n, e)| (n.to_string(), public_line(if *n == "ssh-device" { KeyUse::Ssh } else { KeyUse::Sign }, e))).collect();
    let empty = vault::Sealed { alg: None, nonce: String::new(), ct: String::new() };
    let mut json = VaultJson { schema: 1, kdf: vault::KdfJson::new(&opts().kdf).unwrap(), created: 1_700_000_000, id: String::new(), publics: publics.clone(), wraps: vault::Wraps { passphrase: empty, latch: None } };
    let bounds = vault::KdfBounds { memory_kib: 1 << 20, iterations: 64, parallelism: 16 };
    json.wrap_passphrase(pass, &vmk, bounds).unwrap();
    let mut plain = b"BKV1".to_vec();
    plain.push(2);
    for (n, e) in &keys {
        plain.push(n.len() as u8);
        plain.extend_from_slice(n.as_bytes());
        plain.push(1);
        plain.extend_from_slice(&e.key_id);
        plain.extend_from_slice(e.sk.as_bytes());
    }
    let (nonce, ct) = vault::seal(&vmk, &json.bin_aad(), &plain).unwrap();
    std::fs::write(dir.join("vault.bin"), [nonce, ct].concat()).unwrap();
    std::fs::write(dir.join("vault.json"), serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    (publics["services-device"].clone(), publics["ssh-device"].clone())
}

#[test]
fn a_schema_1_vault_opens_keeps_its_keys_and_is_upgraded() {
    let d = Dir::new("v1");
    let (sign_pub, ssh_line) = write_schema1(&d.0.join("keystore"), PASS);
    let k = ks(&d.0);
    assert_eq!(k.public("services-device").unwrap(), sign_pub, "readable locked before the upgrade");
    assert_eq!(k.unlock("not the passphrase"), Err(Error::WrongPassphrase));
    k.unlock(PASS).unwrap();
    assert_eq!(k.ensure_key("services-device", KeyUse::Sign).unwrap(), sign_pub);
    assert_eq!(k.ensure_key("ssh-device", KeyUse::Ssh).unwrap(), ssh_line);
    assert_eq!(k.ssh_sign("services-device", b"x"), Err(Error::WrongKeyType), "the uses carry over");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.0.join("keystore/vault.json")).unwrap()).unwrap();
    assert_eq!(v["schema"], 2, "upgraded on the first unlock");
    // After the upgrade it takes new records and still opens.
    k.value_put("x", b"1").unwrap();
    let again = ks(&d.0);
    again.unlock(PASS).unwrap();
    ssh_pub(&ssh_line).verify(b"s", &ssh_sig(&again.ssh_sign("ssh-device", b"s").unwrap())).unwrap();
    assert_eq!(&**again.value_get("x").unwrap(), b"1");
}

#[test]
fn an_upgrade_stopped_between_its_two_writes_resumes() {
    let d = Dir::new("v1-crash");
    let dir = d.0.join("keystore");
    let (sign_pub, _) = write_schema1(&dir, PASS);
    let old_json = std::fs::read(dir.join("vault.json")).unwrap();
    ks(&d.0).unlock(PASS).unwrap();
    // As if the process died after vault.bin was rewritten and before vault.json was.
    std::fs::write(dir.join("vault.json"), &old_json).unwrap();
    let k = ks(&d.0);
    k.unlock(PASS).unwrap();
    assert_eq!(k.public("services-device").unwrap(), sign_pub);
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("vault.json")).unwrap()).unwrap();
    assert_eq!(v["schema"], 2);
}

#[test]
fn a_stale_public_copy_is_rewritten_but_a_changed_one_is_refused() {
    let d = Dir::new("stale");
    let k = ks(&d.0);
    k.create_keys(PASS).unwrap();
    let jp = d.0.join("keystore/vault.json");
    let full = std::fs::read_to_string(&jp).unwrap();
    // A crash after vault.bin and before vault.json: the copy lacks a key.
    let mut v: serde_json::Value = serde_json::from_str(&full).unwrap();
    v["publics"].as_object_mut().unwrap().remove(SSH);
    std::fs::write(&jp, v.to_string()).unwrap();
    k.lock();
    assert_eq!(k.public(SSH), Err(Error::NotFound(SSH.into())));
    k.unlock(PASS).unwrap();
    k.lock();
    assert!(k.public(SSH).is_ok(), "repaired at unlock");
    // A key in the copy that is not in the vault (removed, copy not yet written) is dropped, not trusted.
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&jp).unwrap()).unwrap();
    v["publics"]["app/example/ghost"] = v["publics"][CMD].clone();
    std::fs::write(&jp, v.to_string()).unwrap();
    k.unlock(PASS).unwrap();
    assert_eq!(k.public("app/example/ghost"), Err(Error::NotFound("app/example/ghost".into())));
}
