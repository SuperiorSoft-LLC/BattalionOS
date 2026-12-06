// SPDX-License-Identifier: MPL-2.0
//! REF-NET-2: the one streamed minisign check of a downloaded file.
//!
//! PQ-SIG-1: the dual-signature check (minisign Ed25519 + ML-DSA-65) of an app package or an OS update. One pass over the
//! file feeds both: minisign's streamed check and the BLAKE2b-512 the ML-DSA signature is made over. The policy
//! ([`verify_dual`]): Ed25519 always holds; a post-quantum key the device pins (or that the feed introduces with a record
//! the pinned Ed25519 key signed) makes `signaturePq` required and checked; a package without it is then refused as a
//! downgrade. ML-DSA comes from RustCrypto's `ml-dsa` (pure Rust, FIPS 204 final, no default features).

use super::*;
use battalion_app_api::catalog::{KeyIntro, DEFAULT_SIG_ALG, PQ_ALG, PQ_CONTEXT, SIG_ALG_HYBRID};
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
///   key wins over any record (rotation is a later, separately signed record; not accepted here).
/// - With a PQ key, `sigAlg` must be [`SIG_ALG_HYBRID`] and `signaturePq` must be there and hold: anything less is refused
///   as a downgrade. Without one, a `signaturePq` the device cannot check is ignored (the pinned key set decides).
/// - An unknown `sigAlg` is refused (never guessed).
///
/// On success a newly introduced PQ key is pinned (`paths`), so the next package of that key needs both signatures.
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
    let digest = stream_check(file, sigs.signature, key)?;
    let Some(pq) = pinned.as_ref().or(introduced.as_ref()) else {
        return Ok(());
    };
    let downgrade = |what: &str| ArmoryError::BadSignature(format!("downgrade refused: this key has a post-quantum key ({PQ_ALG}) and the package {what}"));
    if alg != SIG_ALG_HYBRID {
        return Err(downgrade(&format!("says '{alg}'")));
    }
    let Some(sig_pq) = sigs.signature_pq.filter(|s| !s.trim().is_empty()) else {
        return Err(downgrade("has no signaturePq"));
    };
    let raw = b64(sig_pq, "signaturePq")?;
    let enc = EncodedSignature::<MlDsa65>::try_from(raw.as_slice()).map_err(|_| ArmoryError::BadSignature(format!("signaturePq is {} bytes, not an {PQ_ALG} signature", raw.len())))?;
    let sig = ml_dsa::Signature::<MlDsa65>::decode(&enc).ok_or_else(|| ArmoryError::BadSignature("signaturePq is malformed".into()))?;
    if !ml_dsa_key(&pq.key)?.verify_with_context(&digest, PQ_CONTEXT, &sig) {
        return Err(ArmoryError::BadSignature(format!("the {PQ_ALG} signature does not match the pinned post-quantum key")));
    }
    if let Some(new) = introduced {
        pin_pq(paths, key, &new)?;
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
            let root = std::env::temp_dir().join(format!("bos-pqsig-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let paths = Paths::new(root.join("home"));
            paths.ensure().unwrap();
            let data = format!("pretend package {name}").into_bytes();
            let file = root.join("pkg.bosapp");
            std::fs::write(&file, &data).unwrap();
            Fx { root, paths, file, data, ed: DeviceKey::generate().unwrap() }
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
        fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&other), intro: None }).unwrap();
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
        let hybrid = PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: Some(&rec) };
        fx.check(&hybrid).unwrap();
        let pin = pq_pin(&fx.paths, &ed_line).unwrap().expect("pinned");
        assert_eq!((pin.alg.as_str(), pin.key.as_str(), pin.version), (PQ_ALG, pq_pub(&pq).as_str(), 1));
        // The same pin under the `.pub` text form of the key.
        assert_eq!(pq_pin(&fx.paths, &format!("untrusted comment: x\n{ed_line}\n")).unwrap(), Some(pin));

        // From now on, with or without the record in the feed: both, or refused as a downgrade.
        fx.check(&PackageSigs { intro: None, ..hybrid }).unwrap();
        refused(fx.check(&PackageSigs { signature: &sig, ..Default::default() }), "downgrade refused");
        refused(fx.check(&PackageSigs { sig_alg: Some(DEFAULT_SIG_ALG), signature: &sig, signature_pq: Some(&sig_pq), intro: None }), "downgrade refused");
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
            refused(fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: Some(rec) }), why);
        }
        assert_eq!(pq_pin(&fx.paths, &ed_line).unwrap(), None);
        // An introduction whose package is Ed25519 only is a downgrade already, and pins nothing.
        let rec = intro(&pq, &fx.ed, &ed_line);
        refused(fx.check(&PackageSigs { signature: &sig, intro: Some(&rec), ..Default::default() }), "downgrade refused");
        assert_eq!(pq_pin(&fx.paths, &ed_line).unwrap(), None);
        // Pinned; a later record for another PQ key does not replace it (rotation is not this record's job).
        fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq), intro: Some(&rec) }).unwrap();
        let pq2 = pq_key();
        let rec2 = intro(&pq2, &fx.ed, &ed_line);
        let sig_pq2 = pq_sign(&pq2, &fx.data);
        refused(fx.check(&PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig, signature_pq: Some(&sig_pq2), intro: Some(&rec2) }), "does not match");
        assert_eq!(pq_pin(&fx.paths, &ed_line).unwrap().unwrap().key, pq_pub(&pq));
    }

    #[test]
    fn an_unknown_signature_scheme_is_refused() {
        let fx = Fx::new("alg");
        let sig = fx.ed_sig();
        refused(fx.check(&PackageSigs { sig_alg: Some("rsa-pss"), signature: &sig, ..Default::default() }), "unknown signature scheme");
    }
}
