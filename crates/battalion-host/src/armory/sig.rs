// SPDX-License-Identifier: MPL-2.0
//! REF-NET-2: the one streamed minisign check of a downloaded file.
//!
//! PQ-SIG-1: the dual-signature check (minisign Ed25519 + ML-DSA-65) of an app package or an OS update. One pass over the
//! file feeds both: minisign's streamed check and the BLAKE2b-512 the ML-DSA signature is made over. The policy
//! ([`verify_dual`]): Ed25519 always holds; a post-quantum key the device pins (or that the feed introduces with a record
//! the pinned Ed25519 key signed) makes `signaturePq` required and checked; a package without it is then refused as a
//! downgrade. PQ-SIG-1b: a pinned post-quantum key is replaced only by a rotation record signed by both the pinned
//! post-quantum key and the Ed25519 key, with a higher version; the device follows the chain of them ([`follow_rotations`])
//! and moves the pin only after the package verified under the new key. SIG-ROT-ED-1: the Ed25519 key rotates the same way: a
//! record signed by the key it replaces and by the pinned post-quantum key (when one is pinned), a higher version, the same
//! chain walk ([`follow_rotations`]); [`scheme`] is the one place a signature scheme is dispatched. ML-DSA comes from RustCrypto's `ml-dsa` (pure Rust, FIPS 204 final, no default features).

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
pub(crate) fn key_index(key: &str) -> String {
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

fn ml_dsa_verify(key: &str, msg: &[u8], ctx: &[u8], sig: &str, what: &str) -> Result<bool> {
    let raw = b64(sig, what)?;
    let enc = EncodedSignature::<MlDsa65>::try_from(raw.as_slice()).map_err(|_| ArmoryError::BadSignature(format!("{what} is {} bytes, not an {PQ_ALG} signature", raw.len())))?;
    let sig = ml_dsa::Signature::<MlDsa65>::decode(&enc).ok_or_else(|| ArmoryError::BadSignature(format!("{what} is malformed")))?;
    Ok(ml_dsa_key(key)?.verify_with_context(msg, ctx, &sig))
}

/// minisign has no context string: an Ed25519 signature over a record is told apart from a package signature by the record's
/// format tag (`battalionos-key-...:1`), never a valid package.
fn ed_verify(key: &str, msg: &[u8], _ctx: &[u8], sig: &str, what: &str) -> Result<bool> {
    let pk = minisign_key(key).map_err(|e| ArmoryError::BadSignature(format!("the Ed25519 key: {e}")))?;
    let sig = Signature::decode(sig.trim()).map_err(|e| ArmoryError::BadSignature(format!("{what}: {e}")))?;
    Ok(pk.verify(msg, &sig, false).is_ok())
}

fn ed_key_ok(key: &str) -> Result<()> {
    minisign_key(key).map(|_| ()).map_err(|e| ArmoryError::BadSignature(format!("the Ed25519 key: {e}")))
}
fn ml_dsa_key_ok(key: &str) -> Result<()> {
    ml_dsa_key(key).map(|_| ())
}
fn ed_rotation_sig(r: &KeyRotation) -> &str {
    &r.signature
}
fn pq_rotation_sig(r: &KeyRotation) -> &str {
    &r.signature_pq
}

/// `(key, msg, ctx, sig, what)`: does `sig` sign `msg` under `key`?
type VerifyFn = fn(&str, &[u8], &[u8], &str, &str) -> Result<bool>;

/// SIG-ROT-ED-1: what the verifier knows about one signature scheme.
struct Scheme {
    /// How a message names a key of this scheme ("Ed25519", "post-quantum").
    name: &'static str,
    /// Two keys of one family can replace each other; a rotation never crosses families.
    post_quantum: bool,
    key_ok: fn(&str) -> Result<()>,
    verify: VerifyFn,
    /// The field of a [`KeyRotation`] that carries this scheme's signature.
    rotation_sig: fn(&KeyRotation) -> &str,
}

/// PQ-SIG-1b / SIG-ROT-ED-1: the one place a signature scheme is dispatched (package signatures, introductions' and
/// rotations' keys and signatures, for the Ed25519 and the post-quantum key alike). A later scheme is one more arm here; a
/// scheme it does not know is refused, never guessed.
fn scheme(alg: &str) -> Result<Scheme> {
    match alg {
        DEFAULT_SIG_ALG => Ok(Scheme { name: "Ed25519", post_quantum: false, key_ok: ed_key_ok, verify: ed_verify, rotation_sig: ed_rotation_sig }),
        PQ_ALG => Ok(Scheme { name: "post-quantum", post_quantum: true, key_ok: ml_dsa_key_ok, verify: ml_dsa_verify, rotation_sig: pq_rotation_sig }),
        other => Err(ArmoryError::BadSignature(format!("unknown scheme '{other}'"))),
    }
}

/// Verify a signature `sig` of `msg` under `key` of scheme `alg` ([`scheme`]).
fn sig_verify(alg: &str, key: &str, msg: &[u8], ctx: &[u8], sig: &str, what: &str) -> Result<bool> {
    (scheme(alg)?.verify)(key, msg, ctx, sig, what)
}

/// SIG-ROT-ED-1: the pin of an Ed25519 key itself: the key and the version it was reached at.
fn ed_key_pin(key: &str, version: u32) -> PqPin {
    PqPin { alg: DEFAULT_SIG_ALG.into(), key: key_index(key), version }
}

/// PQ-SIG-1b / SIG-ROT-ED-1: the one rotation check, for either key. `current` is the pinned key being replaced; `cosigner`
/// the other pinned key that must sign too (the Ed25519 key for a post-quantum rotation; the ML-DSA key pinned for the
/// Ed25519 key, if any, for an Ed25519 rotation). The record must replace exactly `current` (scheme and key), carry a higher
/// version, name a known scheme of the same family and a well-formed new key, and hold the signatures of `current` and of
/// `cosigner` over [`KeyRotation::message`], whose `by` is the Ed25519 key of the pair. Returns the pin it gives.
fn rotation_step(rot: &KeyRotation, current: &PqPin, cosigner: Option<&PqPin>) -> Result<PqPin> {
    let bad = |m: String| ArmoryError::BadSignature(format!("key-rotation record: {m}"));
    let cur = scheme(&current.alg)?;
    if rot.prev_alg != current.alg || key_index(&rot.prev_key) != key_index(&current.key) {
        return Err(bad(format!("does not replace the pinned {} key", cur.name)));
    }
    if rot.version <= current.version {
        return Err(bad(format!("version {} is not above the pinned version {} (replayed or older)", rot.version, current.version)));
    }
    let new = scheme(&rot.alg).map_err(|e| bad(e.to_string()))?;
    if new.post_quantum != cur.post_quantum {
        return Err(bad(format!("a {} key cannot be replaced by a {} key", cur.name, new.name)));
    }
    if rot.key.trim().contains('\n') || rot.prev_key.trim().contains('\n') {
        return Err(bad("a key must be one base64 line".into()));
    }
    (new.key_ok)(&rot.key)?;
    if key_index(&rot.key) == key_index(&current.key) {
        return Err(bad("the new key is the pinned key".into()));
    }
    let by = match (current.alg.as_str(), cosigner) {
        (DEFAULT_SIG_ALG, _) => key_index(&current.key),
        (_, Some(co)) if co.alg == DEFAULT_SIG_ALG => key_index(&co.key),
        _ => return Err(bad("no Ed25519 key signs it".into())),
    };
    let msg = KeyRotation::message(&rot.prev_alg, &rot.prev_key, &rot.alg, &rot.key, rot.version, &by);
    for (signer, s) in std::iter::once((current, cur)).chain(cosigner.map(|c| scheme(&c.alg).map(|s| (c, s))).transpose()?) {
        let sig = (s.rotation_sig)(rot);
        if sig.trim().is_empty() || !(s.verify)(&signer.key, &msg, PQ_ROTATE_CONTEXT, sig, &format!("the rotation's {} signature", s.name))? {
            return Err(bad(format!("not signed by the pinned {} key", s.name)));
        }
    }
    Ok(PqPin { alg: rot.alg.clone(), key: rot.key.trim().to_string(), version: rot.version })
}

/// PQ-SIG-1b: check one post-quantum rotation record against the `current` PQ key and the Ed25519 `key`: BOTH signatures, the
/// current PQ key's (context [`PQ_ROTATE_CONTEXT`]) and the Ed25519 key's ([`rotation_step`]). Returns the pin it gives.
pub fn check_rotation(rot: &KeyRotation, current: &PqPin, key: &str) -> Result<PqPin> {
    rotation_step(rot, current, Some(&ed_key_pin(key, 0)))
}

/// SIG-ROT-ED-1: check one Ed25519 rotation record against the `current` Ed25519 key (its pin: key and version) and the
/// post-quantum key the device pins for it, if any: signed by the current Ed25519 key, and by the pinned ML-DSA key when
/// there is one ([`rotation_step`]). Returns the pin it gives the new Ed25519 key.
pub fn check_ed_rotation(rot: &KeyRotation, current: &PqPin, pq: Option<&PqPin>) -> Result<PqPin> {
    rotation_step(rot, current, pq)
}

/// PQ-SIG-1b / SIG-ROT-ED-1: follow the rotation chain from `start` (a pinned or just-introduced key, post-quantum or
/// Ed25519), each step co-signed by `cosigner` ([`rotation_step`]). Each step takes the one record that replaces the current
/// key with a higher version; a record that does not name the current key, or whose version is not above it, is history (or
/// a replay) and moves nothing. Two records competing for the same step are refused (a fork is never guessed). Ends when no
/// record continues the chain; versions only go up, so it always ends. Pins nothing: the caller pins the result after the
/// package verified under it.
pub fn follow_rotations(start: &PqPin, rotations: &[KeyRotation], cosigner: Option<&PqPin>) -> Result<PqPin> {
    let mut current = start.clone();
    loop {
        let mut next = rotations.iter().filter(|r| r.version > current.version && r.prev_alg == current.alg && key_index(&r.prev_key) == key_index(&current.key));
        let Some(rot) = next.next() else {
            return Ok(current);
        };
        if next.next().is_some() {
            return Err(ArmoryError::BadSignature(format!("key-rotation record: more than one record replaces the version {} key", current.version)));
        }
        current = rotation_step(rot, &current, cosigner)?;
    }
}

/// SIG-ROT-ED-1: `<home>/ed-pins.json`: Ed25519 key line -> the highest rotation version it was reached at. A key with no
/// entry is at version 1 (the key pinned at install). Written only after a package verified under the key a rotation reached;
/// never lowered, never removed, so an old record replayed after the chain moved on moves nothing.
pub const ED_PINS_FILE: &str = "ed-pins.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct EdPins {
    #[serde(default)]
    keys: std::collections::BTreeMap<String, u32>,
}

/// SIG-ROT-ED-1: the pin of the Ed25519 `key` (its rotation version; 1 when no rotation reached it).
pub fn ed_pin(paths: &Paths, key: &str) -> Result<PqPin> {
    let pins: EdPins = store::read_json(&paths.root().join(ED_PINS_FILE))?.unwrap_or_default();
    Ok(ed_key_pin(key, pins.keys.get(&key_index(key)).copied().unwrap_or(1)))
}

fn pin_ed(paths: &Paths, pin: &PqPin) -> Result<()> {
    let path = paths.root().join(ED_PINS_FILE);
    let mut pins: EdPins = store::read_json(&path)?.unwrap_or_default();
    let v = pins.keys.entry(key_index(&pin.key)).or_insert(1);
    *v = (*v).max(pin.version);
    store::write_json(&path, &pins)?;
    Ok(())
}

/// SIG-ROT-ED-1: the Ed25519 key the chain in `rotations` leads to from the pinned key `from`, each step signed by the key it
/// replaces and by the ML-DSA key pinned for `from` (when one is). `from` itself when no record continues it. Pins nothing.
pub fn ed_chain_end(paths: &Paths, from: &str, rotations: &[KeyRotation]) -> Result<PqPin> {
    let pq = pq_pin(paths, from)?;
    follow_rotations(&ed_pin(paths, from)?, rotations, pq.as_ref())
}

/// Check a key-introduction record against the pinned Ed25519 `key`: the scheme, the version, the key's shape and the
/// minisign signature over [`KeyIntro::message`]. Returns the pin it gives.
pub fn check_intro(intro: &KeyIntro, key: &str) -> Result<PqPin> {
    let bad = |m: String| ArmoryError::BadSignature(format!("key-introduction record: {m}"));
    let s = scheme(&intro.alg)?;
    if !s.post_quantum {
        return Err(bad(format!("unknown scheme '{}'", intro.alg)));
    }
    if intro.version == 0 {
        return Err(bad("version 0".into()));
    }
    (s.key_ok)(&intro.key)?;
    let msg = KeyIntro::message(&intro.alg, &intro.key, intro.version, &key_index(key));
    if !sig_verify(DEFAULT_SIG_ALG, key, &msg, &[], &intro.signature, "the introduction's signature")? {
        return Err(bad("not signed by the pinned key".into()));
    }
    Ok(PqPin { alg: intro.alg.clone(), key: intro.key.trim().to_string(), version: intro.version })
}

/// SIG-ROT-ED-1: the Ed25519 key the device pins when a package is signed under another one, and the rotation chain the
/// feed offers from it (the catalog entry's `publicKeyRotations`).
#[derive(Debug, Clone, Copy)]
pub struct EdRotation<'a> {
    pub from: &'a str,
    pub rotations: &'a [KeyRotation],
}

/// PQ-SIG-1: the one dual-signature check of a downloaded `file` signed under the Ed25519 `key` the device pins
/// ([`verify_rotated`] without an Ed25519 rotation).
pub fn verify_dual(paths: &Paths, file: &Path, sigs: &PackageSigs, key: &str) -> Result<()> {
    verify_rotated(paths, file, sigs, key, None)
}

/// PQ-SIG-1: the one dual-signature check of a downloaded `file` signed under the Ed25519 `key`.
/// - SIG-ROT-ED-1: when the device pins another Ed25519 key (`ed.from`), `key` is accepted only as the end of the Ed25519
///   rotation chain in `ed.rotations` from it ([`ed_chain_end`]); else refused as `KeyChanged`. The ML-DSA key pinned for
///   the old key carries over to the new one (unless the new one already has its own pin).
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
/// signatures under it, and a rotated Ed25519 key's version is pinned. The pins move only after the package verified.
pub fn verify_rotated(paths: &Paths, file: &Path, sigs: &PackageSigs, key: &str, ed: Option<EdRotation>) -> Result<()> {
    let alg = sigs.sig_alg.unwrap_or(DEFAULT_SIG_ALG);
    if alg != DEFAULT_SIG_ALG && alg != SIG_ALG_HYBRID {
        return Err(ArmoryError::BadSignature(format!("unknown signature scheme '{alg}'")));
    }
    let pinned_here = pq_pin(paths, key)?;
    let (ed_end, carried) = match ed.filter(|e| !e.from.trim().is_empty() && key_index(e.from) != key_index(key)) {
        Some(EdRotation { from, rotations }) => {
            let end = ed_chain_end(paths, from, rotations)?;
            if key_index(&end.key) != key_index(key) {
                return Err(ArmoryError::KeyChanged);
            }
            (Some(end), pq_pin(paths, from)?)
        }
        None => (None, None),
    };
    let pinned = pinned_here.clone().or(carried);
    let introduced = match (&pinned, sigs.intro) {
        (None, Some(intro)) => Some(check_intro(intro, key)?),
        _ => None,
    };
    let start = pinned.clone().or(introduced);
    let pq = match &start {
        Some(s) => Some(follow_rotations(s, sigs.rotations, Some(&ed_key_pin(key, 0)))?),
        None => None,
    };
    let digest = stream_check(file, sigs.signature, key)?;
    if let Some(pq) = &pq {
        let downgrade = |what: &str| ArmoryError::BadSignature(format!("downgrade refused: this key has a post-quantum key ({PQ_ALG}) and the package {what}"));
        if alg != SIG_ALG_HYBRID {
            return Err(downgrade(&format!("says '{alg}'")));
        }
        let Some(sig_pq) = sigs.signature_pq.filter(|s| !s.trim().is_empty()) else {
            return Err(downgrade("has no signaturePq"));
        };
        if !sig_verify(&pq.alg, &pq.key, &digest, PQ_CONTEXT, sig_pq, "signaturePq")? {
            return Err(ArmoryError::BadSignature(format!("the {} signature does not match the pinned post-quantum key", pq.alg)));
        }
        if pinned_here.as_ref() != Some(pq) {
            pin_pq(paths, key, pq)?;
        }
    }
    if let Some(end) = &ed_end {
        pin_ed(paths, end)?;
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

    // ---- SIG-ROT-ED-1: Ed25519 key rotation records. Throwaway keys only. ---------------------------------------------------

    /// An Ed25519 rotation `old` -> `new` at `v`, signed (minisign) by `ed_by` (None = a stranger's signature in its place)
    /// and, when `pq_by` is given, by that ML-DSA key (None = no `signaturePq`).
    fn ed_rotation(old: &DeviceKey, new: &DeviceKey, v: u32, pq_by: Option<&PqSigningKey<MlDsa65>>, ed_by: Option<&DeviceKey>) -> KeyRotation {
        let (prev_key, key) = (old.public_line(), new.public_line());
        let msg = KeyRotation::message(DEFAULT_SIG_ALG, &prev_key, DEFAULT_SIG_ALG, &key, v, &prev_key);
        let stranger = DeviceKey::generate().unwrap();
        let signature = ed_by.unwrap_or(&stranger).sign(&msg, "ed key rotation");
        let signature_pq = pq_by.map(|k| b64e(k.expanded_key().sign_deterministic(&msg, PQ_ROTATE_CONTEXT).unwrap().encode().as_slice())).unwrap_or_default();
        KeyRotation { alg: DEFAULT_SIG_ALG.into(), key, version: v, prev_alg: DEFAULT_SIG_ALG.into(), prev_key, signature, signature_pq }
    }

    /// The fixture's package signed by `signer` (Ed25519) and, when given, `pq` (hybrid), checked as an update from the
    /// fixture's pinned Ed25519 key `from` to `signer`'s key with the feed's Ed25519 rotation records `ed_rots`.
    fn ed_check(fx: &Fx, from: &DeviceKey, signer: &DeviceKey, pq: Option<&PqSigningKey<MlDsa65>>, ed_rots: &[KeyRotation]) -> Result<()> {
        let sig = signer.sign(&fx.data, "t");
        let sig_pq = pq.map(|k| pq_sign(k, &fx.data));
        let sigs = PackageSigs { sig_alg: Some(if pq.is_some() { SIG_ALG_HYBRID } else { DEFAULT_SIG_ALG }), signature: &sig, signature_pq: sig_pq.as_deref(), intro: None, rotations: &[] };
        let from = from.public_line();
        verify_rotated(&fx.paths, &fx.file, &sigs, &signer.public_line(), Some(EdRotation { from: &from, rotations: ed_rots }))
    }

    fn key_changed(r: Result<()>) {
        assert!(matches!(r, Err(ArmoryError::KeyChanged)), "expected KeyChanged, got {r:?}");
    }

    #[test]
    fn an_ed25519_rotation_signed_by_the_old_key_and_the_pinned_pq_key_moves_the_key_and_carries_the_pq_pin() {
        let fx = Fx::new("edrotok");
        let (e1, e2, p) = (&fx.ed, DeviceKey::generate().unwrap(), pq_key());
        pin_first(&fx, &p);
        // No record: a package under another Ed25519 key is a key change, refused (KEY-MISMATCH-UPDATE-1 unchanged).
        key_changed(ed_check(&fx, e1, &e2, Some(&p), &[]));
        let rot = ed_rotation(e1, &e2, 2, Some(&p), Some(e1));
        let pin = check_ed_rotation(&rot, &ed_pin(&fx.paths, &e1.public_line()).unwrap(), Some(&pinned(&fx))).unwrap();
        assert_eq!((pin.alg.as_str(), pin.key.as_str(), pin.version), (DEFAULT_SIG_ALG, e2.public_line().as_str(), 2));
        // The record is there but the package is still signed by the old key: it does not verify under the new one.
        let old_signed = { let s = e1.sign(&fx.data, "t"); let q = pq_sign(&p, &fx.data); verify_rotated(&fx.paths, &fx.file, &PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &s, signature_pq: Some(&q), intro: None, rotations: &[] }, &e2.public_line(), Some(EdRotation { from: &e1.public_line(), rotations: std::slice::from_ref(&rot) })) };
        assert!(old_signed.is_err(), "{old_signed:?}");
        assert_eq!(ed_pin(&fx.paths, &e2.public_line()).unwrap().version, 1, "nothing pinned before a package verified");
        assert_eq!(pq_pin(&fx.paths, &e2.public_line()).unwrap(), None);
        // Signed by the new Ed25519 key and the pinned PQ key: accepted; the new key is at version 2 and inherits the PQ pin.
        ed_check(&fx, e1, &e2, Some(&p), std::slice::from_ref(&rot)).unwrap();
        assert_eq!(ed_pin(&fx.paths, &e2.public_line()).unwrap().version, 2);
        assert_eq!(pq_pin(&fx.paths, &e2.public_line()).unwrap(), Some(PqPin { alg: PQ_ALG.into(), key: pq_pub(&p), version: 1 }));
        // From now on the new key still needs both signatures: an Ed25519-only package under it is a downgrade.
        let sig2 = e2.sign(&fx.data, "t");
        refused(verify_dual(&fx.paths, &fx.file, &PackageSigs { signature: &sig2, ..Default::default() }, &e2.public_line()), "downgrade refused");
        let sig_pq = pq_sign(&p, &fx.data);
        verify_dual(&fx.paths, &fx.file, &PackageSigs { sig_alg: Some(SIG_ALG_HYBRID), signature: &sig2, signature_pq: Some(&sig_pq), intro: None, rotations: &[] }, &e2.public_line()).unwrap();
    }

    #[test]
    fn without_a_pq_pin_the_old_ed25519_keys_signature_alone_rotates_it() {
        let fx = Fx::new("edrotnopq");
        let (e1, e2) = (&fx.ed, DeviceKey::generate().unwrap());
        // Not signed by the old key (a stranger's, or the new key vouching for itself): refused, nothing moves.
        for rot in [ed_rotation(e1, &e2, 2, None, None), ed_rotation(e1, &e2, 2, None, Some(&e2))] {
            refused(ed_check(&fx, e1, &e2, None, std::slice::from_ref(&rot)), "not signed by the pinned Ed25519 key");
        }
        assert_eq!(ed_pin(&fx.paths, &e2.public_line()).unwrap().version, 1);
        let rot = ed_rotation(e1, &e2, 2, None, Some(e1));
        ed_check(&fx, e1, &e2, None, std::slice::from_ref(&rot)).unwrap();
        assert_eq!(ed_pin(&fx.paths, &e2.public_line()).unwrap().version, 2);
        assert_eq!(pq_pin(&fx.paths, &e2.public_line()).unwrap(), None, "no PQ key to carry");
        // A record that ends at another key than the package's: a key change.
        let e3 = DeviceKey::generate().unwrap();
        key_changed(ed_check(&fx, e1, &e3, None, std::slice::from_ref(&rot)));
    }

    #[test]
    fn an_ed25519_rotation_signed_by_one_key_only_is_refused_when_a_pq_key_is_pinned() {
        let fx = Fx::new("edrotone");
        let (e1, e2, p) = (&fx.ed, DeviceKey::generate().unwrap(), pq_key());
        pin_first(&fx, &p);
        let only_ed = ed_rotation(e1, &e2, 2, None, Some(e1));
        let stranger_pq = ed_rotation(e1, &e2, 2, Some(&pq_key()), Some(e1));
        let only_pq = ed_rotation(e1, &e2, 2, Some(&p), None);
        let by_new = ed_rotation(e1, &e2, 2, Some(&p), Some(&e2));
        for (rot, why) in [(&only_ed, "not signed by the pinned post-quantum key"), (&stranger_pq, "not signed by the pinned post-quantum key"), (&only_pq, "not signed by the pinned Ed25519 key"), (&by_new, "not signed by the pinned Ed25519 key")] {
            refused(ed_check(&fx, e1, &e2, Some(&p), std::slice::from_ref(rot)), why);
            assert_eq!(ed_pin(&fx.paths, &e2.public_line()).unwrap().version, 1);
            assert_eq!(pq_pin(&fx.paths, &e2.public_line()).unwrap(), None);
        }
        // Edited after signing, or bound to another key: both signatures fail.
        let mut bumped = ed_rotation(e1, &e2, 2, Some(&p), Some(e1));
        bumped.version = 3;
        refused(ed_check(&fx, e1, &e2, Some(&p), std::slice::from_ref(&bumped)), "not signed by");
        // An Ed25519 key never rotates into another family, nor through an unknown scheme.
        let mut to_pq = ed_rotation(e1, &e2, 2, Some(&p), Some(e1));
        to_pq.alg = PQ_ALG.into();
        refused(check_ed_rotation(&to_pq, &ed_pin(&fx.paths, &e1.public_line()).unwrap(), Some(&pinned(&fx))).map(|_| ()), "cannot be replaced");
        let mut alien = ed_rotation(e1, &e2, 2, Some(&p), Some(e1));
        alien.alg = "rsa-pss".into();
        refused(check_ed_rotation(&alien, &ed_pin(&fx.paths, &e1.public_line()).unwrap(), Some(&pinned(&fx))).map(|_| ()), "unknown scheme");
        // A post-quantum rotation record is no Ed25519 rotation (prevAlg differs): it moves nothing here.
        let pq_rot = rotation(&p, &pq_key(), 2, &e1.public_line(), Some(&p), Some(e1));
        key_changed(ed_check(&fx, e1, &e2, Some(&p), std::slice::from_ref(&pq_rot)));
    }

    #[test]
    fn a_replayed_or_older_ed25519_rotation_is_refused() {
        let fx = Fx::new("edrotold");
        let (e1, e2) = (DeviceKey::parse_secret(&fx.ed.secret_box("t"), "t").unwrap(), DeviceKey::generate().unwrap());
        let r12 = ed_rotation(&e1, &e2, 2, None, Some(&e1));
        let r21 = ed_rotation(&e2, &e1, 3, None, Some(&e2));
        ed_check(&fx, &e1, &e2, None, std::slice::from_ref(&r12)).unwrap();
        // The publisher rotates back to the first key at version 3; the device follows.
        ed_check(&fx, &e2, &e1, None, &[r12.clone(), r21.clone()]).unwrap();
        assert_eq!(ed_pin(&fx.paths, &e1.public_line()).unwrap().version, 3);
        // The old e1 -> e2 record replayed: its version is below the pinned one, it moves nothing (a key change).
        refused(check_ed_rotation(&r12, &ed_pin(&fx.paths, &e1.public_line()).unwrap(), None).map(|_| ()), "replayed or older");
        key_changed(ed_check(&fx, &e1, &e2, None, std::slice::from_ref(&r12)));
        key_changed(ed_check(&fx, &e1, &e2, None, &[r12.clone(), r21.clone()]));
        // A record at the pinned version is a replay too.
        let e3 = DeviceKey::generate().unwrap();
        let r13_same = ed_rotation(&e1, &e3, 3, None, Some(&e1));
        key_changed(ed_check(&fx, &e1, &e3, None, std::slice::from_ref(&r13_same)));
        // Two records competing for the same step: refused, never guessed.
        let e4 = DeviceKey::generate().unwrap();
        let (r13, r14) = (ed_rotation(&e1, &e3, 4, None, Some(&e1)), ed_rotation(&e1, &e4, 5, None, Some(&e1)));
        refused(ed_check(&fx, &e1, &e3, None, &[r13, r14]), "more than one record");
        assert_eq!(ed_pin(&fx.paths, &e1.public_line()).unwrap().version, 3);
    }

    #[test]
    fn a_device_that_missed_several_ed25519_rotations_follows_the_chain() {
        let fx = Fx::new("edrotchain");
        let p = pq_key();
        pin_first(&fx, &p);
        let e0 = DeviceKey::parse_secret(&fx.ed.secret_box("t"), "t").unwrap();
        let keys: Vec<DeviceKey> = std::iter::once(e0).chain((0..3).map(|_| DeviceKey::generate().unwrap())).collect();
        let versions = [1u32, 2, 5, 6];
        let mut chain: Vec<KeyRotation> = (1..keys.len()).map(|i| ed_rotation(&keys[i - 1], &keys[i], versions[i], Some(&p), Some(&keys[i - 1]))).collect();
        chain.reverse();
        let last = keys.last().unwrap();
        // A broken link (the middle record lacks the PQ signature) stops the chain: refused, nothing pinned.
        let mut broken = chain.clone();
        let mid = broken.iter_mut().find(|r| r.version == 5).unwrap();
        *mid = ed_rotation(&keys[1], &keys[2], 5, None, Some(&keys[1]));
        refused(ed_check(&fx, &keys[0], last, Some(&p), &broken), "not signed by the pinned post-quantum key");
        assert_eq!(ed_pin(&fx.paths, &last.public_line()).unwrap().version, 1);
        // The whole chain, records in any order, versions not by one: followed in one package; the end key is pinned.
        ed_check(&fx, &keys[0], last, Some(&p), &chain).unwrap();
        assert_eq!(ed_pin(&fx.paths, &last.public_line()).unwrap().version, 6);
        assert_eq!(pq_pin(&fx.paths, &last.public_line()).unwrap().unwrap().key, pq_pub(&p));
        // A middle key is not the chain's end: a key change.
        key_changed(ed_check(&fx, &keys[0], &keys[2], Some(&p), &chain));
    }
}
