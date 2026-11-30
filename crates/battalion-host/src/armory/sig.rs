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
