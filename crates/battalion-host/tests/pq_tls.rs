// SPDX-License-Identifier: MPL-2.0
//! PQ-TLS-1: the pairing TLS between two in-process endpoints (the PC's real server config and the phone's real pinned
//! client config) negotiates the hybrid X25519MLKEM768 in the `pq-tls` build; a classic-only peer still connects; TLS 1.2
//! is refused; and no host source builds a rustls config or ureq agent that bypasses `battalion_host::tls`.

use battalion_host::armory::pcrepo::tls::{pinned_client_config, Identity};
use rustls::{ClientConfig, ClientConnection, NamedGroup, ServerConnection};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Runs the handshake in memory (no socket); Ok(the client's negotiated group) or the first error.
fn handshake(client: Arc<ClientConfig>, server: Arc<rustls::ServerConfig>) -> Result<NamedGroup, rustls::Error> {
    let mut c = ClientConnection::new(client, "battalionos-pc".try_into().unwrap())?;
    let mut s = ServerConnection::new(server)?;
    for _ in 0..20 {
        if !c.is_handshaking() && !s.is_handshaking() {
            break;
        }
        let mut buf = Vec::new();
        while c.wants_write() {
            c.write_tls(&mut buf).unwrap();
        }
        if !buf.is_empty() {
            s.read_tls(&mut buf.as_slice()).unwrap();
            s.process_new_packets()?;
        }
        let mut buf = Vec::new();
        while s.wants_write() {
            s.write_tls(&mut buf).unwrap();
        }
        if !buf.is_empty() {
            c.read_tls(&mut buf.as_slice()).unwrap();
            c.process_new_packets()?;
        }
    }
    assert!(!c.is_handshaking() && !s.is_handshaking(), "the handshake did not finish");
    let cg = c.negotiated_key_exchange_group().expect("a group").name();
    assert_eq!(Some(cg), s.negotiated_key_exchange_group().map(|g| g.name()), "both ends agree");
    assert_eq!(c.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
    Ok(cg)
}

fn identity() -> (tempfile::TempDir, Identity) {
    let dir = tempfile::tempdir().unwrap();
    let id = Identity::load_or_create(dir.path()).unwrap();
    (dir, id)
}

#[test]
fn pairing_negotiates_the_hybrid_group() {
    let (_d, id) = identity();
    let group = handshake(pinned_client_config(&id.pin()).unwrap(), id.server_config().unwrap()).unwrap();
    if cfg!(feature = "pq-tls") {
        assert_eq!(group, NamedGroup::X25519MLKEM768);
    } else {
        assert_eq!(group, NamedGroup::X25519, "the ring build is classic");
    }
}

/// Trusts any leaf (the pin is not what these tests are about) but checks the handshake signature, like a real client.
#[derive(Debug)]
struct AnyLeaf(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyLeaf {
    fn verify_server_cert(&self, _: &rustls::pki_types::CertificateDer<'_>, _: &[rustls::pki_types::CertificateDer<'_>], _: &rustls::pki_types::ServerName<'_>, _: &[u8], _: rustls::pki_types::UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &rustls::pki_types::CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &rustls::pki_types::CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// A client on ring with classic groups only: an old phone from before PQ-TLS-1.
fn classic_client(versions: &[&'static rustls::SupportedProtocolVersion]) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    assert!(provider.kx_groups.iter().all(|g| g.name() != NamedGroup::X25519MLKEM768));
    let cfg = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(versions)
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyLeaf(provider)))
        .with_no_client_auth();
    Arc::new(cfg)
}

#[test]
fn a_classic_only_peer_still_connects() {
    let (_d, id) = identity();
    let group = handshake(classic_client(&[&rustls::version::TLS13]), id.server_config().unwrap()).unwrap();
    assert_eq!(group, NamedGroup::X25519, "hybrid is preferred, not required");
}

#[test]
fn pairing_refuses_tls12() {
    let (_d, id) = identity();
    let err = handshake(classic_client(&[&rustls::version::TLS12]), id.server_config().unwrap());
    assert!(err.is_err(), "the pairing server speaks TLS 1.3 only");
}

#[test]
fn a_wrong_pin_is_still_refused() {
    let (_d, id) = identity();
    let (_d2, other) = identity();
    assert!(handshake(pinned_client_config(&other.pin()).unwrap(), id.server_config().unwrap()).is_err());
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().and_then(|x| x.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_source_bypasses_the_tls_module() {
    // Built from pieces so this file does not trip itself.
    let banned = [["crypto::", "ring::default_provider"].concat(), ["crypto::", "aws_lc_rs::default_provider"].concat(), ["ureq::Agent", "Builder::new()"].concat()];
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    let mut bad = Vec::new();
    for f in files {
        if f.ends_with("tls.rs") && f.parent() == Some(src.as_path()) {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        for (n, line) in text.lines().enumerate() {
            if banned.iter().any(|b| line.contains(b.as_str())) && !line.contains("tls-guard: ok") {
                bad.push(format!("{}:{}: {}", f.display(), n + 1, line.trim()));
            }
        }
    }
    assert!(bad.is_empty(), "build rustls configs and ureq agents through battalion_host::tls (PQ-TLS-1):\n{}", bad.join("\n"));
}
