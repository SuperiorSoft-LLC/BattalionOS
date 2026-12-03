// SPDX-License-Identifier: MPL-2.0
//! The login of each new tunnel connection (CLOUD-MANAGER.md 5.1), as `battalion-ssh` [`AuthSource`]s over the vault:
//!
//! - [`VaultKeyAuth`]: an existing server; the device SSH key from the vault, listed in the server's `authorized_keys`.
//! - [`CertificateAuth`]: a WebServices droplet; the same key plus a 1-hour OpenSSH user certificate, fetched fresh for
//!   every new connection by a [`CertificateIssuer`]. This build ships no issuer (calling WebServices is phase D); the
//!   path is here so a droplet target is the same flow with another source.

use battalion_host::keyvault::KeyVault;
use battalion_ssh::{AuthSource, SshAuth, SshError, SshSigner, VaultSshSigner};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// The device's SSH signer in the vault. Fails (`BadKey`) when there is no vault yet.
pub fn vault_ssh_signer(vault: &KeyVault) -> Result<Arc<dyn SshSigner>, SshError> {
    VaultSshSigner::new(vault.keystore()).map(|s| Arc::new(s) as Arc<dyn SshSigner>).map_err(|e| SshError::BadKey(format!("no SSH key in the vault: {e}")))
}

/// An existing server: key login with the vault's SSH key.
pub struct VaultKeyAuth {
    pub vault: KeyVault,
}

impl AuthSource for VaultKeyAuth {
    fn auth(&self) -> Pin<Box<dyn Future<Output = Result<SshAuth, SshError>> + Send + '_>> {
        Box::pin(async move { Ok(SshAuth::Key(vault_ssh_signer(&self.vault)?)) })
    }
}

/// Gives a short-lived OpenSSH user certificate (`ssh-ed25519-cert-v01 ...`) for the device's SSH public
/// line. In phase D: WebServices `POST /hosting/v1/servers/{id}/ssh/certificate`.
pub trait CertificateIssuer: Send + Sync {
    fn certificate(&self, ssh_public_line: &str) -> Pin<Box<dyn Future<Output = Result<String, SshError>> + Send + '_>>;
}

/// A droplet: key + a fresh certificate for each new connection (sshd checks the certificate only at login).
pub struct CertificateAuth {
    pub vault: KeyVault,
    pub issuer: Arc<dyn CertificateIssuer>,
}

impl AuthSource for CertificateAuth {
    fn auth(&self) -> Pin<Box<dyn Future<Output = Result<SshAuth, SshError>> + Send + '_>> {
        Box::pin(async move {
            let signer = vault_ssh_signer(&self.vault)?;
            let certificate_openssh = self.issuer.certificate(&signer.public_key_openssh()).await?;
            Ok(SshAuth::Certificate { signer, certificate_openssh })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use battalion_host::keyvault::VaultSettings;
    use battalion_host::paths::Paths;
    use std::sync::Mutex;

    struct Issuer(Mutex<Vec<String>>);
    impl CertificateIssuer for Issuer {
        fn certificate(&self, line: &str) -> Pin<Box<dyn Future<Output = Result<String, SshError>> + Send + '_>> {
            self.0.lock().unwrap().push(line.to_string());
            Box::pin(async { Ok("ssh-ed25519-cert-v01 AAAA test".to_string()) })
        }
    }

    pub fn cheap_vault(dir: &std::path::Path) -> KeyVault {
        let v = KeyVault::open_with(&Paths::new(dir), &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
        v.create("test passphrase 1").unwrap();
        v
    }

    #[tokio::test]
    async fn certificate_source_asks_the_issuer_for_each_connection_with_the_vault_key() {
        let dir = tempfile::tempdir().unwrap();
        let vault = cheap_vault(dir.path());
        let issuer = Arc::new(Issuer(Mutex::new(Vec::new())));
        let src = CertificateAuth { vault: vault.clone(), issuer: issuer.clone() };
        for _ in 0..2 {
            match src.auth().await.unwrap() {
                SshAuth::Certificate { certificate_openssh, .. } => assert!(certificate_openssh.starts_with("ssh-ed25519-cert-v01")),
                SshAuth::Key(_) => panic!("a droplet logs in with a certificate"),
            }
        }
        let asked = issuer.0.lock().unwrap().clone();
        assert_eq!(asked.len(), 2, "a fresh certificate per new connection");
        assert_eq!(asked[0], vault.status().ssh_public.unwrap());
        assert!(matches!(VaultKeyAuth { vault }.auth().await.unwrap(), SshAuth::Key(_)));
    }

    #[tokio::test]
    async fn no_vault_no_login() {
        let dir = tempfile::tempdir().unwrap();
        let vault = KeyVault::open(&Paths::new(dir.path()));
        assert!(matches!(VaultKeyAuth { vault }.auth().await, Err(SshError::BadKey(_))));
    }
}
