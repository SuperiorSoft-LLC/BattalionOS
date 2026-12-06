// SPDX-License-Identifier: MPL-2.0
//! PCREPO-1: the server's TLS identity. One self-signed EC P-256 certificate per PC, kept in
//! `<home>/pc-repo/tls-{cert,key}.der`. There is no CA and no host name check: the phone pins the certificate by the
//! lower-case hex SHA-256 of its DER (the `cert=` of the pairing QR), checked inside the handshake. Same pin format as
//! the first app's runner link. TLS 1.3 only, rustls on the provider of `crate::tls` (PQ-TLS-1: hybrid X25519MLKEM768 preferred).
//!
//! CRYPTO-TAG-1 / CRYPTO-HASH-1: a pin names its hash ([`CertPin`]): `sha256:<64 hex>` or `sha384:<96 hex>`; a bare
//! 64-hex pin (every pin written so far) is SHA-256. Pins are still written bare SHA-256, so an older phone reads a newer
//! PC's QR; a SHA-384 pin is read and checked everywhere, ready for the write switch once the fleet reads it.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};
use sha2::{Digest, Sha256, Sha384};
use std::io;
use std::path::Path;
use std::sync::Arc;

pub const CERT_FILE: &str = "tls-cert.der";
pub const KEY_FILE: &str = "tls-key.der";

/// The certificate and its private key (PKCS#8 DER). The key never leaves this module except into the rustls config.
pub struct Identity {
    cert: Vec<u8>,
    key: Vec<u8>,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Identity(pin={}, key=redacted)", self.pin())
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    crate::tls::provider()
}

/// Lower-case hex SHA-256 of a certificate's DER: the pin.
pub fn pin_of(cert_der: &[u8]) -> String {
    CertPin::of(PinAlg::Sha256, cert_der).text()
}

/// The hash a certificate pin uses (CRYPTO-TAG-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinAlg {
    Sha256,
    Sha384,
}

impl PinAlg {
    /// The tag before the `:` of a tagged pin.
    pub fn tag(self) -> &'static str {
        match self {
            PinAlg::Sha256 => "sha256",
            PinAlg::Sha384 => "sha384",
        }
    }
    /// The digest length in bytes.
    pub fn len(self) -> usize {
        match self {
            PinAlg::Sha256 => 32,
            PinAlg::Sha384 => 48,
        }
    }
    fn of_tag(t: &str) -> Option<PinAlg> {
        match t {
            "sha256" => Some(PinAlg::Sha256),
            "sha384" => Some(PinAlg::Sha384),
            _ => None,
        }
    }
    /// The algorithm a raw digest of `n` bytes is (the QR's base64url pin carries no tag: its length names it).
    pub fn of_len(n: usize) -> Option<PinAlg> {
        [PinAlg::Sha256, PinAlg::Sha384].into_iter().find(|a| a.len() == n)
    }
}

/// A certificate pin: the hash of the leaf certificate's DER and the algorithm that made it (CRYPTO-TAG-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertPin {
    pub alg: PinAlg,
    digest: Vec<u8>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl CertPin {
    /// The pin of `cert_der` under `alg`.
    pub fn of(alg: PinAlg, cert_der: &[u8]) -> CertPin {
        let digest = match alg {
            PinAlg::Sha256 => Sha256::digest(cert_der).to_vec(),
            PinAlg::Sha384 => Sha384::digest(cert_der).to_vec(),
        };
        CertPin { alg, digest }
    }

    /// A raw digest; `None` when its length is no known algorithm's.
    pub fn from_digest(digest: &[u8]) -> Option<CertPin> {
        Some(CertPin { alg: PinAlg::of_len(digest.len())?, digest: digest.to_vec() })
    }

    /// Reads `sha256:<hex>`, `sha384:<hex>` or a bare 64-hex pin (SHA-256, the format before the tag). Case and
    /// surrounding blanks are ignored; anything else (an unknown tag, a wrong length, a bare 96-hex) is `None`.
    pub fn parse(text: &str) -> Option<CertPin> {
        let t = text.trim().to_ascii_lowercase();
        let (alg, h) = match t.split_once(':') {
            Some((tag, h)) => (PinAlg::of_tag(tag)?, h.to_string()),
            None => (PinAlg::Sha256, t),
        };
        if h.len() != alg.len() * 2 || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let digest = (0..alg.len()).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16)).collect::<Result<Vec<u8>, _>>().ok()?;
        Some(CertPin { alg, digest })
    }

    pub fn digest(&self) -> &[u8] {
        &self.digest
    }

    /// The pin as written: bare lower-case hex for SHA-256 (what every reader so far understands), `sha384:<hex>` for
    /// SHA-384.
    pub fn text(&self) -> String {
        match self.alg {
            PinAlg::Sha256 => hex(&self.digest),
            other => format!("{}:{}", other.tag(), hex(&self.digest)),
        }
    }

    /// Always tagged: `sha256:<hex>` / `sha384:<hex>`.
    pub fn tagged(&self) -> String {
        format!("{}:{}", self.alg.tag(), hex(&self.digest))
    }

    /// Whether `cert_der` hashes to this pin under the pin's own algorithm (constant time over the digest).
    pub fn matches(&self, cert_der: &[u8]) -> bool {
        crate::armory::pcrepo::pairing::same(CertPin::of(self.alg, cert_der).digest(), &self.digest)
    }
}

impl Identity {
    /// The identity in `dir`, made on first use.
    pub fn load_or_create(dir: &Path) -> io::Result<Identity> {
        let (c, k) = (dir.join(CERT_FILE), dir.join(KEY_FILE));
        if let (Ok(cert), Ok(key)) = (std::fs::read(&c), std::fs::read(&k)) {
            if !cert.is_empty() && !key.is_empty() {
                return Ok(Identity { cert, key });
            }
        }
        Self::remake(dir)
    }

    /// A new certificate and key, replacing the old ones ("Reset phone sharing"): every old pin points at nothing.
    pub fn remake(dir: &Path) -> io::Result<Identity> {
        let bad = |e: rcgen::Error| io::Error::other(format!("cannot make the TLS certificate: {e}"));
        let kp = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(bad)?;
        let mut params = rcgen::CertificateParams::new(vec!["battalionos-pc".to_string()]).map_err(bad)?;
        params.distinguished_name.push(rcgen::DnType::CommonName, "BattalionOS PC");
        let cert = params.self_signed(&kp).map_err(bad)?;
        std::fs::create_dir_all(dir)?;
        let id = Identity { cert: cert.der().to_vec(), key: kp.serialize_der() };
        crate::store::write_atomic(&dir.join(KEY_FILE), &id.key)?;
        crate::store::write_atomic(&dir.join(CERT_FILE), &id.cert)?;
        Ok(id)
    }

    pub fn pin(&self) -> String {
        pin_of(&self.cert)
    }

    pub fn cert_der(&self) -> &[u8] {
        &self.cert
    }

    /// The server side: TLS 1.3 only, no client certificate (the device is known by its bearer).
    pub fn server_config(&self) -> io::Result<Arc<ServerConfig>> {
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()));
        let cfg = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(self.cert.clone())], key)
            .map_err(io::Error::other)?;
        Ok(Arc::new(cfg))
    }
}

/// The client side of the pin (for the phone's `pc:` source, PCREPO-4, and the tests): accepts exactly the leaf whose
/// hash (the pin's algorithm) is `pin`, whatever its name or issuer, and still checks the handshake signature with that leaf's key.
#[derive(Debug)]
pub struct PinnedVerifier {
    pin: CertPin,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(&self, end_entity: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        if self.pin.matches(end_entity.as_ref()) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("the PC's certificate does not match the paired pin".into()))
        }
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not accepted".into()))
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// A TLS 1.3 client config that trusts only the certificate pinned by `pin` (any form [`CertPin::parse`] reads).
pub fn pinned_client_config(pin: &str) -> io::Result<Arc<ClientConfig>> {
    let pin = CertPin::parse(pin)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a certificate pin is 64 hex characters, or sha256:/sha384: and its hex"))?;
    let provider = provider();
    let cfg = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedVerifier { pin, provider }))
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_kept_and_remade_with_a_new_pin() {
        let dir = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(a.pin().len(), 64);
        assert_eq!(Identity::load_or_create(dir.path()).unwrap().pin(), a.pin());
        let b = Identity::remake(dir.path()).unwrap();
        assert_ne!(a.pin(), b.pin());
        assert!(b.server_config().is_ok());
        assert!(!format!("{b:?}").contains("BEGIN"));
        assert!(pinned_client_config("nothex").is_err());
        assert!(pinned_client_config(&b.pin()).is_ok());
        assert!(pinned_client_config(&CertPin::of(PinAlg::Sha384, b.cert_der()).tagged()).is_ok());
    }

    #[test]
    fn pin_parse_reads_bare_as_sha256_and_both_tags() {
        let der = b"a certificate";
        let p256 = CertPin::of(PinAlg::Sha256, der);
        let p384 = CertPin::of(PinAlg::Sha384, der);
        // Absent tag = today's algorithm (SHA-256), and the text is still written bare.
        assert_eq!(CertPin::parse(&pin_of(der)), Some(p256.clone()));
        assert_eq!(p256.text(), pin_of(der));
        assert_eq!(CertPin::parse(&format!("  SHA256:{}  ", pin_of(der).to_uppercase())), Some(p256.clone()));
        assert_eq!(CertPin::parse(&p384.tagged()), Some(p384.clone()));
        assert_eq!(CertPin::parse(&p384.text()), Some(p384.clone()));
        assert_eq!(p384.text().len(), "sha384:".len() + 96);
        assert!(p256.matches(der) && p384.matches(der));
        assert!(!p384.matches(b"another certificate"));
        // Refused: an unknown tag, a length that is not the tag's, a bare 96-hex (bare means SHA-256 only).
        assert_eq!(CertPin::parse(&format!("md5:{}", pin_of(der))), None);
        assert_eq!(CertPin::parse(&format!("sha384:{}", pin_of(der))), None);
        assert_eq!(CertPin::parse(&hex(p384.digest())), None);
        assert_eq!(CertPin::parse("zz"), None);
        assert_eq!(CertPin::from_digest(p384.digest()), Some(p384));
        assert_eq!(CertPin::from_digest(&[0u8; 20]), None);
    }
}
