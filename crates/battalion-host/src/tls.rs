// SPDX-License-Identifier: MPL-2.0
//! PQ-TLS-1: the ONE place that picks the rustls crypto provider for every TLS config of the host: the PC<->phone
//! pairing server and client (`armory::pcrepo`, `armory::pcsource`) and every outbound ureq agent (catalogs, feeds,
//! OS updates, roots, the `net` capability).
//!
//! With the `pq-tls` feature (on by default) rustls runs on aws-lc-rs with `prefer-post-quantum`: the key exchange
//! offers and prefers the hybrid **X25519MLKEM768** (a recorded session cannot be decrypted later by a quantum
//! computer), and still offers classic X25519 / P-256 / P-384, so a peer that only speaks classic groups connects as
//! before. Without it (`--no-default-features`) the provider is `ring`, classic groups only: the off switch.
//!
//! ureq 2 hard-codes `ring` in its default TLS config, so an agent built with `ureq::AgentBuilder::new()` would bypass
//! this module: build agents with [`agent_builder`] (a guard test refuses the other spelling in `src/`).

use rustls::crypto::CryptoProvider;
use rustls::ClientConfig;
use std::sync::{Arc, OnceLock};

/// The crypto provider of every rustls config in the host.
pub fn provider() -> Arc<CryptoProvider> {
    static P: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    P.get_or_init(|| {
        #[cfg(feature = "pq-tls")]
        let p = rustls::crypto::aws_lc_rs::default_provider();
        #[cfg(not(feature = "pq-tls"))]
        let p = rustls::crypto::ring::default_provider();
        Arc::new(p)
    })
    .clone()
}

/// True when the hybrid post-quantum key exchange is offered (the `pq-tls` build).
pub fn post_quantum() -> bool {
    provider().kx_groups.iter().any(|g| g.name() == rustls::NamedGroup::X25519MLKEM768)
}

/// The client config for the public web: the bundled webpki roots (as ureq's own default), TLS 1.2 and 1.3 (a public
/// server is not ours), the provider above.
pub fn web_client_config() -> Arc<ClientConfig> {
    static C: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    C.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let cfg = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
            .expect("both providers support TLS 1.2 and 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

/// A ureq agent builder on [`web_client_config`]. Every outbound agent of the host starts here.
pub fn agent_builder() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new().tls_config(web_client_config())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_web_config_prefers_the_hybrid_group_in_the_pq_build() {
        let cfg = web_client_config();
        let first = cfg.crypto_provider().kx_groups[0].name();
        if cfg!(feature = "pq-tls") {
            assert_eq!(first, rustls::NamedGroup::X25519MLKEM768);
            assert!(post_quantum());
        } else {
            assert_eq!(first, rustls::NamedGroup::X25519);
            assert!(!post_quantum());
        }
        // Classic X25519 is always offered: a peer without ML-KEM still connects.
        assert!(cfg.crypto_provider().kx_groups.iter().any(|g| g.name() == rustls::NamedGroup::X25519));
    }
}
