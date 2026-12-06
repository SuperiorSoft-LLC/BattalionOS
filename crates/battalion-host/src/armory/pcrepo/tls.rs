// SPDX-License-Identifier: MPL-2.0
//! PCREPO-1: the server's TLS identity. One self-signed EC P-256 certificate per PC, kept in
//! `<home>/pc-repo/tls-{cert,key}.der`. There is no CA and no host name check: the phone pins the certificate by the
//! lower-case hex SHA-256 of its DER (the `cert=` of the pairing QR), checked inside the handshake. Same pin format as
//! the first app's runner link. TLS 1.3 only, rustls on the provider of `crate::tls` (PQ-TLS-1: hybrid X25519MLKEM768 preferred).

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};
use sha2::{Digest, Sha256};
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
    Sha256::digest(cert_der).iter().map(|b| format!("{b:02x}")).collect()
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
/// SHA-256 is `pin`, whatever its name or issuer, and still checks the handshake signature with that leaf's key.
#[derive(Debug)]
pub struct PinnedVerifier {
    pin: String,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(&self, end_entity: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let got = pin_of(end_entity.as_ref());
        if crate::armory::pcrepo::pairing::same(got.as_bytes(), self.pin.as_bytes()) {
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

/// A TLS 1.3 client config that trusts only the certificate pinned by `pin` (64 lower-case hex).
pub fn pinned_client_config(pin: &str) -> io::Result<Arc<ClientConfig>> {
    let pin = pin.trim().to_ascii_lowercase();
    if pin.len() != 64 || !pin.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a certificate pin is 64 hex characters"));
    }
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
    }
}
