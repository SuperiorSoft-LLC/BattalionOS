// SPDX-License-Identifier: MPL-2.0
//! REF-NET-2: the one streamed minisign check of a downloaded file.

use super::*;
use minisign_verify::{PublicKey, Signature};

/// Check `file` against the minisign `signature` (text) and `key`: a `.pub` file's text (two lines) or the bare
/// base64 key line. The file is read in blocks, never whole.
pub(crate) fn verify_stream(file: &Path, signature: &str, key: &str) -> Result<()> {
    let bad = |e: minisign_verify::Error| ArmoryError::BadSignature(e.to_string());
    let key = key.trim();
    let pk = if key.contains('\n') { PublicKey::decode(key) } else { PublicKey::from_base64(key) }.map_err(bad)?;
    let sig = Signature::decode(signature.trim()).map_err(bad)?;
    let mut v = pk.verify_stream(&sig).map_err(bad)?;
    let mut f = std::fs::File::open(file)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        v.update(&buf[..n]);
    }
    v.finalize().map_err(bad)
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
}
