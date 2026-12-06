// SPDX-License-Identifier: MPL-2.0
//! REF-NET-2: the one streamed minisign check of a downloaded file.
//!
//! PQ-SIG-1: the dual-signature check (minisign Ed25519 + ML-DSA-65) of an app package or an OS update. One pass over the
//! file feeds both: minisign's streamed check and the BLAKE2b-512 the ML-DSA signature is made over. The policy
//! ([`verify_dual`]): Ed25519 always holds; a post-quantum key the device pins (or that the feed introduces with a record
//! the pinned Ed25519 key signed) makes `signaturePq` required and checked; a package without it is then refused as a
//! downgrade. PQ-SIG-1b: a pinned post-quantum key is replaced only by a rotation record signed by both the pinned
//! post-quantum key and the Ed25519 key, with a higher version; the device follows the chain of them ([`follow_rotations`])
//! and moves the pin only after the package verified under the new key. ML-DSA comes from RustCrypto's `ml-dsa` (pure Rust, FIPS 204 final, no default features).

use super::*;
use battalion_app_api::catalog::{KeyIntro, KeyRotation, DEFAULT_SIG_ALG, PQ_ALG, PQ_CONTEXT, PQ_ROTATE_CONTEXT, SIG_ALG_HYBRID};
use blake2::{Blake2b512, Digest as _};
use minisign_verify::{PublicKey, Signature};
use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa65, VerifyingKey};

fn minisign_key(key: &str) -> std::result::Result<PublicKey, minisign_verify::Error> {
    let key = key.trim();
    if key.contains('\n') { PublicKey::decode(key) } else { PublicKey::from_base64(key) }
}

/// Check `file` against the minisign `signature` (text) and `key`: a `.pub` file's text (two lines) or the bare
/// base64 key line. The file is read in blocks, never whole. Returns the file's BLAKE2b-512, what an ML-DSA package
/// signature is made over.
fn stream_check(file: &Path, signature: &str, key: &str) -> Result<[u8; 64]> {
    let bad = |e: minisign_verify::Error| ArmoryError::BadSignature(e.to_string());
    let pk = minisign_key(key).map_err(bad)?;
    let sig = Signature::decode(signature.trim()).map_err(bad)?;
    let mut v = pk.verify_stream(&sig).map_err(bad)?;
    let mut h = Blake2b512::new();
    let mut f = std::fs::File::open(file)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        v.update(&buf[..n]);
        h.update(&buf[..n]);
    }
    v.finalize().map_err(bad)?;
    Ok(h.finalize().into())
}

/// PQ-SIG-1: what a feed says about one package's signatures.
#[derive(Debug, Clone, Copy, Default)]
pub struct PackageSigs<'a> {
    /// `sigAlg`; `None` = [`DEFAULT_SIG_ALG`].
    pub sig_alg: Option<&'a str>,
    /// The minisign signature text.
    pub signature: &'a str,
    /// `signaturePq`, base64.
    pub signature_pq: Option<&'a str>,
    /// The key-introduction record the feed (catalog entry, OS feed) offers for the Ed25519 key, if any.
    pub intro: Option<&'a KeyIntro>,
    /// PQ-SIG-1b: the rotation records the feed offers for the Ed25519 key's post-quantum key (any order).
    pub rotations: &'a [KeyRotation],
}

/// PQ-SIG-1: the post-quantum key a device pinned for one Ed25519 key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PqPin {
    pub alg: String,
    pub key: String,
    pub version: u32,
}

/// PQ-SIG-1: `<home>/pq-pins.json`: Ed25519 key line -> the PQ key it introduced. Keyed by the Ed25519 key (the OS key or a
/// publisher key), so the OS updater and every app of a publisher share the one pin. Never removed by an app removal: a
/// pin that went away would let a downgraded package through.
pub const PQ_PINS_FILE: &str = "pq-pins.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct PqPins {
    #[serde(default)]
    keys: std::collections::BTreeMap<String, PqPin>,
}

fn pins_path(paths: &Paths) -> PathBuf {
    paths.root().join(PQ_PINS_FILE)
}

/// The Ed25519 key's base64 line, the pin's index (a whole `.pub` text and its bare line pin the same key).
fn key_index(key: &str) -> String {
    localrepo::device_key_line(key).unwrap_or_else(|| key.trim().to_string())
}

/// The PQ key pinned for the Ed25519 `key`, if any.
pub fn pq_pin(paths: &Paths, key: &str) -> Result<Option<PqPin>> {
    let pins: PqPins = store::read_json(&pins_path(paths))?.unwrap_or_default();
    Ok(pins.keys.get(&key_index(key)).cloned())
}

fn pin_pq(paths: &Paths, key: &str, pin: &PqPin) -> Result<()> {
    let path = pins_path(paths);
    let mut pins: PqPins = store::read_json(&path)?.unwrap_or_default();
    pins.keys.insert(key_index(key), pin.clone());
    store::write_json(&path, &pins)?;
    Ok(())
}

fn b64(text: &str, what: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(text.trim().as_bytes()).map_err(|e| ArmoryError::BadSignature(format!("{what} is not base64: {e}")))
}

fn ml_dsa_key(key: &str) -> Result<VerifyingKey<MlDsa65>> {
    let raw = b64(key, "the ML-DSA key")?;
    let enc = EncodedVerifyingKey::<MlDsa65>::try_from(raw.as_slice()).map_err(|_| ArmoryError::BadSignature(format!("the ML-DSA key is {} bytes, not an {PQ_ALG} key", raw.len())))?;
    Ok(VerifyingKey::decode(&enc))
}

/// PQ-SIG-1b: verify a post-quantum signature `sig` (base64) of `msg` under `key` of scheme `alg`. The one place a scheme is
/// dispatched: a later scheme is one more arm here, and a scheme it does not know is refused.
fn pq_verify(alg: &str, key: &str, msg: &[u8], ctx: &[u8], sig: &str, what: &str) -> Result<bool> {
    match alg {
        PQ_ALG => {
            let raw = b64(sig, what)?;
            let enc = EncodedSignature::<MlDsa65>::try_from(raw.as_slice()).map_err(|_| ArmoryError::BadSignature(format!("{what} is {} bytes, not an {PQ_ALG} signature", raw.len())))?;
            let sig = ml_dsa::Signature::<MlDsa65>::decode(&enc).ok_or_else(|| ArmoryError::BadSignature(format!("{what} is malformed")))?;
            Ok(ml_dsa_key(key)?.verify_with_context(msg, ctx, &sig))
        }
        other => Err(ArmoryError::BadSignature(format!("unknown post-quantum scheme '{other}'"))),
    }
}

/// PQ-SIG-1b: check one rotation record against the `current` PQ key and the Ed25519 `key`. It must replace exactly
/// `current` (scheme and key), carry a higher version, name a known scheme and a well-formed new key, and hold BOTH
/// signatures over [`KeyRotation::message`]: the current PQ key's (context [`PQ_ROTATE_CONTEXT`]) and the Ed25519 key's.
/// Returns the pin it gives.
pub fn check_rotation(rot: &KeyRotation, current: &PqPin, key: &str) -> Result<PqPin> {
    let bad = |m: String| ArmoryError::BadSignature(format!("key-rotation record: {m}"));
    if rot.prev_alg != current.alg || rot.prev_key.trim() != current.key.trim() {
        return Err(bad("does not replace the pinned post-quantum key".into()));
    }
    if rot.version <= current.version {
        return Err(bad(format!("version {} is not above the pinned version {} (replayed or older)", rot.version, current.version)));
    }
    if rot.alg != PQ_ALG {
        return Err(bad(format!("unknown scheme '{}'", rot.alg)));
    }
    ml_dsa_key(&rot.key)?;
    if rot.key.trim() == current.key.trim() {
        return Err(bad("the new key is the pinned key".into()));
    }
    let ed = key_index(key);
    let msg = KeyRotation::message(&rot.prev_alg, &rot.prev_key, &rot.alg, &rot.key, rot.version, &ed);
    if !pq_verify(&current.alg, &current.key, &msg, PQ_ROTATE_CONTEXT, &rot.signature_pq, "the rotation's signaturePq")? {
        return Err(bad("not signed by the pinned post-quantum key".into()));
    }
    let pk = minisign_key(key).map_err(|e| bad(e.to_string()))?;
    let sig = Signature::decode(rot.signature.trim()).map_err(|e| bad(e.to_string()))?;
    pk.verify(&msg, &sig, false).map_err(|e| bad(format!("not signed by the pinned Ed25519 key ({e})")))?;
    Ok(PqPin { alg: rot.alg.clone(), key: rot.key.trim().to_string(), version: rot.version })
}

/// PQ-SIG-1b: follow the rotation chain from `start` (the pinned or just-introduced key). Each step takes the one record
/// that replaces the current key with a higher version and checks it ([`check_rotation`]); a record that does not name the
/// current key, or whose version is not above it, is history (or a replay) and moves nothing. Two records competing for the
/// same step are refused (a fork is never guessed). Ends when no record continues the chain; versions only go up, so it
/// always ends. Pins nothing: the caller pins the result after the package verified under it.
pub fn follow_rotations(start: &PqPin, rotations: &[KeyRotation], key: &str) -> Result<PqPin> {
    let mut current = start.clone();
    loop {
        let mut next = rotations.iter().filter(|r| r.version > current.version && r.prev_alg == current.alg && r.prev_key.trim() == current.key.trim());
        let Some(rot) = next.next() else {
            return Ok(current);
        };
        if next.next().is_some() {
            return Err(ArmoryError::BadSignature(format!("key-rotation record: more than one record replaces the version {} key", current.version)));
        }
        current = check_rotation(rot, &current, key)?;
    }
}

/// Check a key-introduction record against the pinned Ed25519 `key`: the scheme, the version, the key's shape and the
/// minisign signature over [`KeyIntro::message`]. Returns the pin it gives.
pub fn check_intro(intro: &KeyIntro, key: &str) -> Result<PqPin> {
    let bad = |m: String| ArmoryError::BadSignature(format!("key-introduction record: {m}"));
    if intro.alg != PQ_ALG {
        return Err(bad(format!("unknown scheme '{}'", intro.alg)));
    }
    if intro.version == 0 {
        return Err(bad("version 0".into()));
    }
    ml_dsa_key(&intro.key)?;
    let pk = minisign_key(key).map_err(|e| bad(e.to_string()))?;
    let sig = Signature::decode(intro.signature.trim()).map_err(|e| bad(e.to_string()))?;
    let msg = KeyIntro::message(&intro.alg, &intro.key, intro.version, &key_index(key));
    pk.verify(&msg, &sig, false).map_err(|e| bad(format!("not signed by the pinned key ({e})")))?;
    Ok(PqPin { alg: intro.alg.clone(), key: intro.key.trim().to_string(), version: intro.version })
}

/// PQ-SIG-1: the one dual-signature check of a downloaded `file` signed under the pinned Ed25519 `key`.
/// - Ed25519 is always checked (every feed so far is Ed25519 only, and stays accepted).
/// - The PQ key: the one pinned for `key`, else the one `sigs.intro` introduces (its record checked against `key`). A pinned
///   key wins over any introduction record.
/// - PQ-SIG-1b: from that key, the rotation chain in `sigs.rotations` is followed ([`follow_rotations`]); the package must
///   verify under the key at the chain's end. The old key no longer verifies anything once a rotation moved past it.
/// - With a PQ key, `sigAlg` must be [`SIG_ALG_HYBRID`] and `signaturePq` must be there and hold: anything less is refused
///   as a downgrade. Without one, a `signaturePq` the device cannot check is ignored (the pinned key set decides).
/// - An unknown `sigAlg` is refused (never guessed).
///
/// On success a newly introduced or rotated PQ key is pinned (`paths`), so the next package of that key needs both
/// signatures under it. The pin moves only after the package verified under the new key.
pub fn verify_dual(paths: &Paths, file: &Path, sigs: &PackageSigs, key: &str) -> Result<()> {
    let alg = sigs.sig_alg.unwrap_or(DEFAULT_SIG_ALG);
    if alg != DEFAULT_SIG_ALG && alg != SIG_ALG_HYBRID {
        return Err(ArmoryError::BadSignature(format!("unknown signature scheme '{alg}'")));
    }
    let pinned = pq_pin(paths, key)?;
    let introduced = match (&pinned, sigs.intro) {
        (None, Some(intro)) => Some(check_intro(intro, key)?),
        _ => None,
    };
    let start = pinned.clone().or(introduced);
    let pq = match &start {
        Some(s) => Some(follow_rotations(s, sigs.rotations, key)?),
        None => None,
    };
    let digest = stream_check(file, sigs.signature, key)?;
    let Some(pq) = pq else {
        return Ok(());
    };
    let downgrade = |what: &str| ArmoryError::BadSignature(format!("downgrade refused: this key has a post-quantum key ({PQ_ALG}) and the package {what}"));
    if alg != SIG_ALG_HYBRID {
        return Err(downgrade(&format!("says '{alg}'")));
    }
    let Some(sig_pq) = sigs.signature_pq.filter(|s| !s.trim().is_empty()) else {
        return Err(downgrade("has no signaturePq"));
    };
    if !pq_verify(&pq.alg, &pq.key, &digest, PQ_CONTEXT, sig_pq, "signaturePq")? {
        return Err(ArmoryError::BadSignature(format!("the {} signature does not match the pinned post-quantum key", pq.alg)));
    }
    if pinned.as_ref() != Some(&pq) {
        pin_pq(paths, key, &pq)?;
    }
    Ok(())
}

/// DEV-INSTALL-1: the fingerprint a person compares before trusting a publisher key: the first 8 bytes of the SHA-256 of the
/// decoded minisign key, as four upper-case hex groups (`AB12 CD34 EF56 7890`). `None` when `key` is not a minisign key.
pub fn key_fingerprint(key: &str) -> Option<String> {
    use base64::Engine;
    let line = localrepo::device_key_line(key)?;
    PublicKey::from_base64(&line).ok()?;
    let raw = base64::engine::general_purpose::STANDARD.decode(line.as_bytes()).ok()?;
    let hex: Vec<String> = Sha256::digest(&raw).iter().take(8).map(|b| format!("{b:02X}")).collect();
    Some(hex.chunks(2).map(|c| c.concat()).collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_fingerprint_is_four_hex_groups_and_refuses_a_non_key() {
        let k = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        let f = key_fingerprint(k).unwrap();
        assert_eq!(f.len(), 19, "{f}");
        assert!(f.split(' ').all(|g| g.len() == 4 && g.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())), "{f}");
        assert_eq!(key_fingerprint(&format!("untrusted comment: minisign public key\n{k}\n")), Some(f));
        assert_eq!(key_fingerprint("nope"), None);
    }

    // ---- PQ-SIG-1: every key below is a throwaway made inside the test (never a real key). ----------------------------

    use crate::armory::devicekey::DeviceKey;
    use ml_dsa::SigningKey as PqSigningKey;

    fn b64e(b: &[u8]) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(b)
    }

    /// A fresh ML-DSA-65 key from a random seed.
    fn pq_key() -> PqSigningKey<MlDsa65> {
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed).unwrap();
        PqSigningKey::<MlDsa65>::from_seed(&seed.into())
    }
    fn pq_pub(sk: &PqSigningKey<MlDsa65>) -> String {
        b64e(sk.expanded_key().verifying_key().encode().as_slice())
    }
    /// The package's `signaturePq`: ML-DSA-65 over the file's BLAKE2b-512, context [`PQ_CONTEXT`].
    fn pq_sign(sk: &PqSigningKey<MlDsa65>, data: &[u8]) -> String {
        let digest = Blake2b512::digest(data);
        b64e(sk.expanded_key().sign_deterministic(&digest, PQ_CONTEXT).unwrap().encode().as_slice())
    }
    /// A key-introduction record for `pq` signed by `by` (claiming to be `ed`, the key it is checked against).
    fn intro(pq: &PqSigningKey<MlDsa65>, by: &DeviceKey, ed: &str) -> KeyIntro {
        let key = pq_pub(pq);
        let signature = by.sign(&KeyIntro::message(PQ_ALG, &key, 1, ed), "pq key introduction");
        KeyIntro { alg: PQ_ALG.into(), key, version: 1, signature }
    }

    struct Fx {
        root: PathBuf,
        paths: Paths,
        file: PathBuf,
        data: Vec<u8>,
        ed: DeviceKey,
    }
    impl Fx {
        fn new(name: &str) -> Fx {
            Fx::with_key(name, DeviceKey::generate().unwrap())
        }
        /// PQ-SIG-1b: a fixture (own home) for an Ed25519 key shared with other fixtures (several devices, one publisher).
        fn with_key(name: &str, ed: DeviceKey) -> Fx {
            let root = std::env::temp_dir().join(format!("bos-pqsig-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let paths = Paths::new(root.join("home"));
            paths.ensure().unwrap();
            let data = format!("pretend package {name}").into_bytes();
            let file = root.join("pkg.bosapp");
            std::fs::write(&file, &data).unwrap();
            Fx { root, paths, file, data, ed }
        }
        fn ed_sig(&self) -> String {
            self.ed.sign(&self.data, "t")
        }
        fn check(&self, sigs: &PackageSigs) -> Result<()> {
            verify_dual(&self.paths, &self.file, sigs, &self.ed.public_line())
        }
    }
    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    fn refused(r: Result<()>, needle: &str) {
        match r {
            Err(ArmoryError::BadSignature(m)) => assert!(m.contains(needle), "{m}"),
            other => panic!("expected a refusal naming '{needle}', got {other:?}"),
        }
    }

    #[test]
    fn ed25519_only_is_accepted_while_no_pq_key_is_known() {
        let fx = Fx::new("edonly");
        let sig = fx.ed_sig();
        fx.check(&PackageSigs { signature: &sig, ..Default::default() }).unwrap();
        fx.check(&PackageSigs { sig_alg: Some(DEFAULT_SIG_ALG), signature: &sig, ..Default::default() }).unwrap();
        // A PQ signature the device has no key for is ignored: the pinned key set decides (doc P4 rule 2).
        let other = pq_sign(&pq_key(), &fx.data);
        fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&other), intro: None, rotations: &[] }).unwrap();
        assert_eq!(pq_pin(&fx.paths, &fx.ed.public_line()).unwrap(), None, "nothing pinned");
        // Ed25519 still has to hold.
        let wrong = DeviceKey::generate().unwrap().sign(&fx.data, "t");
        assert!(fx.check(&PackageSigs { signature: &wrong, ..Default::default() }).is_err());
    }

    #[test]
    fn an_introduced_pq_key_is_pinned_and_then_both_signatures_are_required() {
        let fx = Fx::new("both");
        let (pq, ed_line) = (pq_key(), fx.ed.public_line());
        let rec = intro(&pq, &fx.ed, &ed_line);
        let (sig, sig_pq) = (fx.ed_sig(), pq_sign(&pq, &fx.data));
        let hybrid = PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: Some(&rec), rotations: &[] };
        fx.check(&hybrid).unwrap();
        let pin = pq_pin(&fx.paths, &ed_line).unwrap().expect("pinned");
        assert_eq!((pin.alg.as_str(), pin.key.as_str(), pin.version), (PQ_ALG, pq_pub(&pq).as_str(), 1));
        // The same pin under the `.pub` text form of the key.
        assert_eq!(pq_pin(&fx.paths, &format!("untrusted comment: x\n{ed_line}\n")).unwrap(), Some(pin));

        // From now on, with or without the record in the feed: both, or refused as a downgrade.
        fx.check(&PackageSigs { intro: None, ..hybrid }).unwrap();
        refused(fx.check(&PackageSigs { signature: &sig, ..Default::default() }), "downgrade refused");
        refused(fx.check(&PackageSigs { sig_alg: Some(DEFAULT_SIG_ALG), signature: &sig, signature_pq: Some(&sig_pq), intro: None, rotations: &[] }), "downgrade refused");
        refused(fx.check(&PackageSigs { signature_pq: None, ..hybrid }), "no signaturePq");
        refused(fx.check(&PackageSigs { signature_pq: Some(" "), ..hybrid }), "no signaturePq");
        // A PQ signature by any other ML-DSA key, or over other bytes, fails.
        let stranger = pq_sign(&pq_key(), &fx.data);
        refused(fx.check(&PackageSigs { signature_pq: Some(&stranger), ..hybrid }), "does not match");
        let other_bytes = pq_sign(&pq, b"another file");
        refused(fx.check(&PackageSigs { signature_pq: Some(&other_bytes), ..hybrid }), "does not match");
        refused(fx.check(&PackageSigs { signature_pq: Some("AAAA"), ..hybrid }), "not an ml-dsa-65 signature");
        // A good PQ signature never stands in for a bad Ed25519 one.
        let wrong = DeviceKey::generate().unwrap().sign(&fx.data, "t");
        assert!(fx.check(&PackageSigs { signature: &wrong, ..hybrid }).is_err());
    }

    #[test]
    fn an_introduction_must_be_signed_by_the_pinned_key_and_a_pinned_key_wins() {
        let fx = Fx::new("intro");
        let (pq, ed_line) = (pq_key(), fx.ed.public_line());
        let (sig, sig_pq) = (fx.ed_sig(), pq_sign(&pq, &fx.data));
        // Signed by another Ed25519 key, or made for another publisher's key: refused, nothing pinned.
        let forged = intro(&pq, &DeviceKey::generate().unwrap(), &ed_line);
        let other_line = DeviceKey::generate().unwrap().public_line();
        let replayed = intro(&pq, &fx.ed, &other_line);
        let mut bad_alg = intro(&pq, &fx.ed, &ed_line);
        bad_alg.alg = "ml-dsa-44".into();
        let mut bumped = intro(&pq, &fx.ed, &ed_line);
        bumped.version = 2;
        for (rec, why) in [(&forged, "not signed by the pinned key"), (&replayed, "not signed by the pinned key"), (&bad_alg, "unknown scheme"), (&bumped, "not signed by the pinned key")] {
            refused(fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: Some(rec), rotations: &[] }), why);
        }
        assert_eq!(pq_pin(&fx.paths, &ed_line).unwrap(), None);
        // An introduction whose package is Ed25519 only is a downgrade already, and pins nothing.
        let rec = intro(&pq, &fx.ed, &ed_line);
        refused(fx.check(&PackageSigs { signature: &sig, intro: Some(&rec), ..Default::default() }), "downgrade refused");
        assert_eq!(pq_pin(&fx.paths, &ed_line).unwrap(), None);
        // Pinned; a later record for another PQ key does not replace it (rotation is not this record's job).
        fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: Some(&rec), rotations: &[] }).unwrap();
        let pq2 = pq_key();
        let rec2 = intro(&pq2, &fx.ed, &ed_line);
        let sig_pq2 = pq_sign(&pq2, &fx.data);
        refused(fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq2), intro: Some(&rec2), rotations: &[] }), "does not match");
        assert_eq!(pq_pin(&fx.paths, &ed_line).unwrap().unwrap().key, pq_pub(&pq));
    }

    #[test]
    fn an_unknown_signature_scheme_is_refused() {
        let fx = Fx::new("alg");
        let sig = fx.ed_sig();
        refused(fx.check(&PackageSigs { sig_alg: Some("rsa-pss"), signature: &sig, ..Default::default() }), "unknown signature scheme");
    }

    // ---- PQ-SIG-1b: rotation records. Throwaway keys only. ----------------------------------------------------------------

    /// A rotation record `old` (at `old_v`) -> `new` at `v`, signed by the PQ key `pq_by` and the Ed25519 key `ed_by`
    /// (either `None` = that signature is missing: a garbage-but-well-formed one from a stranger key is put in its place).
    fn rotation(old: &PqSigningKey<MlDsa65>, new: &PqSigningKey<MlDsa65>, v: u32, ed_line: &str, pq_by: Option<&PqSigningKey<MlDsa65>>, ed_by: Option<&DeviceKey>) -> KeyRotation {
        let (prev_key, key) = (pq_pub(old), pq_pub(new));
        let msg = KeyRotation::message(PQ_ALG, &prev_key, PQ_ALG, &key, v, ed_line);
        let stranger_pq = pq_key();
        let stranger_ed = DeviceKey::generate().unwrap();
        let pq_signer = pq_by.unwrap_or(&stranger_pq);
        let ed_signer = ed_by.unwrap_or(&stranger_ed);
        let signature_pq = b64e(pq_signer.expanded_key().sign_deterministic(&msg, PQ_ROTATE_CONTEXT).unwrap().encode().as_slice());
        let signature = ed_signer.sign(&msg, "pq key rotation");
        KeyRotation { alg: PQ_ALG.into(), key, version: v, prev_alg: PQ_ALG.into(), prev_key, signature, signature_pq }
    }

    /// Pin `pq` (version 1) on the fixture through the normal introduction path.
    fn pin_first(fx: &Fx, pq: &PqSigningKey<MlDsa65>) {
        let ed_line = fx.ed.public_line();
        let rec = intro(pq, &fx.ed, &ed_line);
        let (sig, sig_pq) = (fx.ed_sig(), pq_sign(pq, &fx.data));
        fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: Some(&rec), rotations: &[] }).unwrap();
        assert_eq!(pq_pin(&fx.paths, &ed_line).unwrap().unwrap().version, 1);
    }

    fn hybrid_check(fx: &Fx, signer: &PqSigningKey<MlDsa65>, rotations: &[KeyRotation]) -> Result<()> {
        let (sig, sig_pq) = (fx.ed_sig(), pq_sign(signer, &fx.data));
        fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: None, rotations })
    }

    fn pinned(fx: &Fx) -> PqPin {
        pq_pin(&fx.paths, &fx.ed.public_line()).unwrap().expect("a pin")
    }

    #[test]
    fn a_rotation_signed_by_both_keys_moves_the_pin_after_the_package_verifies() {
        let fx = Fx::new("rotok");
        let ed_line = fx.ed.public_line();
        let (a, b) = (pq_key(), pq_key());
        pin_first(&fx, &a);
        let rot = rotation(&a, &b, 2, &ed_line, Some(&a), Some(&fx.ed));
        assert_eq!(check_rotation(&rot, &pinned(&fx), &ed_line).unwrap().key, pq_pub(&b));
        // The record is there but the package is still signed by the old key: refused, and the pin does not move.
        refused(hybrid_check(&fx, &a, std::slice::from_ref(&rot)), "does not match");
        assert_eq!(pinned(&fx).key, pq_pub(&a), "the pin moves only after a package verified under the new key");
        // Signed by the new key: accepted, and B is pinned at version 2.
        hybrid_check(&fx, &b, std::slice::from_ref(&rot)).unwrap();
        assert_eq!(pinned(&fx), PqPin { alg: PQ_ALG.into(), key: pq_pub(&b), version: 2 });
        // From now on B, with or without the record in the feed.
        hybrid_check(&fx, &b, &[]).unwrap();
    }

    #[test]
    fn a_rotation_signed_by_only_one_of_the_two_keys_is_refused() {
        let fx = Fx::new("rotone");
        let ed_line = fx.ed.public_line();
        let (a, b) = (pq_key(), pq_key());
        pin_first(&fx, &a);
        let only_pq = rotation(&a, &b, 2, &ed_line, Some(&a), None);
        let only_ed = rotation(&a, &b, 2, &ed_line, None, Some(&fx.ed));
        let by_new = rotation(&a, &b, 2, &ed_line, Some(&b), Some(&fx.ed)); // the new key vouching for itself
        for (rot, why) in [(&only_pq, "not signed by the pinned Ed25519 key"), (&only_ed, "not signed by the pinned post-quantum key"), (&by_new, "not signed by the pinned post-quantum key")] {
            refused(hybrid_check(&fx, &b, std::slice::from_ref(rot)), why);
            assert_eq!(pinned(&fx).key, pq_pub(&a));
        }
        // Signed by both, but for another publisher's Ed25519 key: the message binds `by`, so it fails here.
        let other = DeviceKey::generate().unwrap();
        let elsewhere = rotation(&a, &b, 2, &other.public_line(), Some(&a), Some(&fx.ed));
        refused(hybrid_check(&fx, &b, std::slice::from_ref(&elsewhere)), "not signed by");
        // A record whose fields were edited after signing (version bumped, key swapped) fails both checks' message.
        let mut bumped = rotation(&a, &b, 2, &ed_line, Some(&a), Some(&fx.ed));
        bumped.version = 3;
        refused(hybrid_check(&fx, &b, std::slice::from_ref(&bumped)), "not signed by");
        let c = pq_key();
        let mut swapped = rotation(&a, &b, 2, &ed_line, Some(&a), Some(&fx.ed));
        swapped.key = pq_pub(&c);
        refused(hybrid_check(&fx, &c, std::slice::from_ref(&swapped)), "not signed by");
        // An unknown scheme for the new key is refused, never guessed.
        let mut alien = rotation(&a, &b, 2, &ed_line, Some(&a), Some(&fx.ed));
        alien.alg = "slh-dsa".into();
        refused(hybrid_check(&fx, &b, std::slice::from_ref(&alien)), "unknown scheme");
        assert_eq!(pinned(&fx).key, pq_pub(&a));
    }

    #[test]
    fn a_replayed_or_older_rotation_is_refused() {
        let fx = Fx::new("rotold");
        let ed_line = fx.ed.public_line();
        let (a, b, c) = (pq_key(), pq_key(), pq_key());
        pin_first(&fx, &a);
        let ab = rotation(&a, &b, 2, &ed_line, Some(&a), Some(&fx.ed));
        let bc = rotation(&b, &c, 3, &ed_line, Some(&b), Some(&fx.ed));
        hybrid_check(&fx, &c, &[ab.clone(), bc.clone()]).unwrap();
        assert_eq!(pinned(&fx).version, 3);
        // Directly: a record at or below the pinned version is refused even if both signatures hold.
        let at = PqPin { alg: PQ_ALG.into(), key: pq_pub(&a), version: 2 };
        refused(check_rotation(&ab, &at, &ed_line).map(|_| ()), "replayed or older");
        let cx_same = rotation(&c, &pq_key(), 3, &ed_line, Some(&c), Some(&fx.ed));
        refused(check_rotation(&cx_same, &pinned(&fx), &ed_line).map(|_| ()), "replayed or older");
        // Replayed in a feed: they move nothing, and a package signed by the replayed record's target key is refused.
        refused(hybrid_check(&fx, &b, &[ab.clone(), bc.clone()]), "does not match");
        refused(hybrid_check(&fx, &b, std::slice::from_ref(&ab)), "does not match");
        // A validly double-signed record from the pinned key but with an old version (a fork made long ago) moves nothing.
        let x = pq_key();
        let cx_old = rotation(&c, &x, 2, &ed_line, Some(&c), Some(&fx.ed));
        refused(hybrid_check(&fx, &x, std::slice::from_ref(&cx_old)), "does not match");
        assert_eq!(pinned(&fx), PqPin { alg: PQ_ALG.into(), key: pq_pub(&c), version: 3 });
        // Two records competing for the same step are refused, never guessed.
        let (d, e) = (pq_key(), pq_key());
        let cd = rotation(&c, &d, 4, &ed_line, Some(&c), Some(&fx.ed));
        let ce = rotation(&c, &e, 5, &ed_line, Some(&c), Some(&fx.ed));
        refused(hybrid_check(&fx, &d, &[cd, ce]), "more than one record");
        assert_eq!(pinned(&fx).version, 3);
    }

    #[test]
    fn a_downgrade_after_rotation_is_still_refused() {
        let fx = Fx::new("rotdown");
        let ed_line = fx.ed.public_line();
        let (a, b) = (pq_key(), pq_key());
        pin_first(&fx, &a);
        let ab = rotation(&a, &b, 2, &ed_line, Some(&a), Some(&fx.ed));
        hybrid_check(&fx, &b, std::slice::from_ref(&ab)).unwrap();
        let sig = fx.ed_sig();
        // Ed25519 only, or a non-hybrid sigAlg: refused as a downgrade.
        refused(fx.check(&PackageSigs { signature: &sig, rotations: std::slice::from_ref(&ab), ..Default::default() }), "downgrade refused");
        refused(fx.check(&PackageSigs { sig_alg: Some(DEFAULT_SIG_ALG), signature: &sig, ..Default::default() }), "downgrade refused");
        // The retired key A no longer verifies a package, with or without the record.
        refused(hybrid_check(&fx, &a, &[]), "does not match");
        refused(hybrid_check(&fx, &a, std::slice::from_ref(&ab)), "does not match");
        // A "rotation back" to A signed only by B (Ed25519 key not involved) is refused.
        let ba_pq_only = rotation(&b, &a, 3, &ed_line, Some(&b), None);
        refused(hybrid_check(&fx, &a, std::slice::from_ref(&ba_pq_only)), "not signed by the pinned Ed25519 key");
        // An introduction record never replaces a pinned key, even one signed by the Ed25519 key.
        let rec = intro(&a, &fx.ed, &ed_line);
        let sig_pq = pq_sign(&a, &fx.data);
        refused(fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: Some(&rec), rotations: &[] }), "does not match");
        assert_eq!(pinned(&fx), PqPin { alg: PQ_ALG.into(), key: pq_pub(&b), version: 2 });
        // A rotation signature never stands in for a package signature: the contexts differ.
        let as_pkg = b64e(b.expanded_key().sign_deterministic(&Blake2b512::digest(&fx.data), PQ_ROTATE_CONTEXT).unwrap().encode().as_slice());
        refused(fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&as_pkg), intro: None, rotations: &[] }), "does not match");
    }

    #[test]
    fn a_device_that_missed_several_rotations_follows_the_chain() {
        let ed = DeviceKey::generate().unwrap();
        let keys: Vec<_> = (0..5).map(|_| pq_key()).collect();
        // Behind: pinned at the first key. Fresh: never pinned, sees the version-1 introduction.
        let same = || DeviceKey::parse_secret(&ed.secret_box("t"), "t").unwrap();
        let behind = Fx::with_key("rotchain-behind", same());
        let fresh = Fx::with_key("rotchain-fresh", same());
        let ed_line = ed.public_line();
        pin_first(&behind, &keys[0]);
        // Versions only go up, not necessarily by one; the feed lists the records in any order.
        let versions = [1u32, 2, 5, 6, 9];
        let mut chain: Vec<KeyRotation> = (1..keys.len()).map(|i| rotation(&keys[i - 1], &keys[i], versions[i], &ed_line, Some(&keys[i - 1]), Some(&ed))).collect();
        chain.reverse();
        let last = keys.last().unwrap();
        // Both follow the whole chain in one package; the end key is pinned at its version.
        hybrid_check(&behind, last, &chain).unwrap();
        assert_eq!(pinned(&behind), PqPin { alg: PQ_ALG.into(), key: pq_pub(last), version: 9 });
        let rec = intro(&keys[0], &ed, &ed_line);
        let (sig, sig_pq) = (fresh.ed_sig(), pq_sign(last, &fresh.data));
        fresh.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: Some(&rec), rotations: &chain }).unwrap();
        assert_eq!(pinned(&fresh).key, pq_pub(last));
        // A middle key is no good once the device is past it.
        refused(hybrid_check(&behind, &keys[2], &chain), "does not match");
        // A broken link (one record signed by one key only) stops the chain: refused, the pin stays.
        let stuck = Fx::with_key("rotchain-stuck", same());
        pin_first(&stuck, &keys[0]);
        let mut broken = chain.clone();
        let mid = broken.iter_mut().find(|r| r.version == 5).unwrap();
        *mid = rotation(&keys[1], &keys[2], 5, &ed_line, Some(&keys[1]), None);
        refused(hybrid_check(&stuck, last, &broken), "not signed by the pinned Ed25519 key");
        assert_eq!(pinned(&stuck).version, 1);
    }
}
