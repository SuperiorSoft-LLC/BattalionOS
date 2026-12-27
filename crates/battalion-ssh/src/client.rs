// SPDX-License-Identifier: MPL-2.0
//! One SSH connection: host-key check, login through the signer, `direct-tcpip` channels.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::{Certificate, PublicKey, PublicKeyOrCertificate};

use crate::known_hosts::{fingerprint, HostKeyPolicy, Lookup, TofuPrompt};
use crate::signer::RusshSigner;
use crate::{ChannelStream, HttpRequest, HttpResponse, SshError, SshSigner};

/// Where to connect and as whom.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
}

/// A login password held only for one connect: its bytes are wiped when it is dropped, and neither `Debug` nor
/// `Display` shows it. For a one-time setup step (put the device key in `authorized_keys`), never a saved login.
#[derive(Clone)]
pub struct SshPassword(zeroize::Zeroizing<String>);

impl SshPassword {
    pub fn new(password: String) -> SshPassword {
        SshPassword(zeroize::Zeroizing::new(password))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SshPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SshPassword(..)")
    }
}

/// How to log in. `Key` and `Certificate` sign through the [`SshSigner`] and never touch key bytes; `Password` is for a
/// one-time setup login only.
#[derive(Clone)]
pub enum SshAuth {
    /// The device key, listed in the server's `authorized_keys`.
    Key(Arc<dyn SshSigner>),
    /// The device key plus an OpenSSH user certificate for it (an `ssh-ed25519-cert-v01` line), e.g. a short-lived
    /// certificate a host provider issues for the device key.
    Certificate { signer: Arc<dyn SshSigner>, certificate_openssh: String },
    /// SIM-SERVER-2: a password, once, to add the device key to the server (Add server "Password once"). Callers drop
    /// it right after the connect; it is never stored or logged.
    Password(SshPassword),
    /// SERVER-KIT-1: the person's own SSH agent signs (`None`: the one this computer runs; else its socket or pipe). Only when the
    /// person chose it for this login.
    Agent(Option<String>),
}

/// Timers and keepalive for one connection. The defaults are the design's numbers; callers pass their settings.
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    /// TCP connect + key exchange + host-key check.
    pub connect_timeout: Duration,
    /// SSH keepalive interval (CLOUD-MANAGER.md 5.1: the pool keeps the connection alive with keepalives).
    pub keepalive_interval: Option<Duration>,
    /// Unanswered keepalives before the connection counts as lost.
    pub keepalive_max: usize,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        ConnectOptions { connect_timeout: Duration::from_secs(15), keepalive_interval: Some(Duration::from_secs(30)), keepalive_max: 3 }
    }
}

/// The russh handler: only the host-key decision lives here.
pub(crate) struct Client {
    host: String,
    port: u16,
    policy: HostKeyPolicy,
    /// Why the key was refused, so `connect` can return a precise error rather than russh's generic one.
    refusal: Arc<Mutex<Option<SshError>>>,
}

impl Client {
    async fn decide(&self, key: &PublicKey) -> Result<bool, SshError> {
        let fp = fingerprint(key);
        let refuse = |e: SshError| {
            *self.refusal.lock().unwrap() = Some(e);
            Ok(false)
        };
        match &self.policy {
            HostKeyPolicy::Pinned { known_hosts, fingerprint: pin } => {
                if fp != pin.trim() {
                    return refuse(SshError::HostKeyChanged {
                        host: self.host.clone(),
                        port: self.port,
                        fingerprint: fp,
                        known_hosts_line: None,
                    });
                }
                match known_hosts.lookup(&self.host, self.port, key)? {
                    Lookup::Match => {}
                    Lookup::Unknown => known_hosts.learn(&self.host, self.port, key)?,
                    // The caller's pin wins over an older line (a re-created server on the same address); the stale
                    // line is replaced so the file and the pin agree.
                    Lookup::Changed { .. } => {
                        known_hosts.forget(&self.host, self.port)?;
                        known_hosts.learn(&self.host, self.port, key)?;
                    }
                }
                Ok(true)
            }
            HostKeyPolicy::Tofu { known_hosts, confirm } => match known_hosts.lookup(&self.host, self.port, key)? {
                Lookup::Match => Ok(true),
                Lookup::Changed { line } => refuse(SshError::HostKeyChanged {
                    host: self.host.clone(),
                    port: self.port,
                    fingerprint: fp,
                    known_hosts_line: Some(line),
                }),
                Lookup::Unknown => {
                    let prompt = TofuPrompt {
                        host: self.host.clone(),
                        port: self.port,
                        fingerprint: fp.clone(),
                        algorithm: key.algorithm().as_str().to_string(),
                    };
                    if confirm.confirm(prompt).await {
                        known_hosts.learn(&self.host, self.port, key)?;
                        Ok(true)
                    } else {
                        refuse(SshError::HostKeyRejected { host: self.host.clone(), port: self.port, fingerprint: fp })
                    }
                }
            },
        }
    }
}

impl client::Handler for Client {
    type Error = SshError;

    async fn check_server_key(&mut self, server_key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let key = match server_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            // A host certificate is checked by the key it certifies; host CAs are not trusted here.
            PublicKeyOrCertificate::Certificate(cert) => PublicKey::new(cert.public_key().clone(), ""),
        };
        self.decide(&key).await
    }
}

/// A logged-in SSH connection.
pub struct SshConnection {
    target: SshTarget,
    handle: Handle<Client>,
}

impl SshConnection {
    /// Connect, check the host key against `policy`, and log in with `auth`.
    pub async fn connect(
        target: &SshTarget,
        auth: &SshAuth,
        policy: HostKeyPolicy,
        options: &ConnectOptions,
    ) -> Result<SshConnection, SshError> {
        let config = Arc::new(client::Config {
            keepalive_interval: options.keepalive_interval,
            keepalive_max: options.keepalive_max,
            ..Default::default()
        });
        let refusal = Arc::new(Mutex::new(None));
        let handler = Client { host: target.host.clone(), port: target.port, policy, refusal: refusal.clone() };
        let connecting = client::connect(config, (target.host.as_str(), target.port), handler);
        let mut handle = match tokio::time::timeout(options.connect_timeout, connecting).await {
            Err(_) => return Err(SshError::Timeout("ssh connect")),
            Ok(Ok(h)) => h,
            Ok(Err(e)) => return Err(refusal.lock().unwrap().take().unwrap_or(e)),
        };

        let (accepted, method) = match auth {
            SshAuth::Key(signer) => {
                let key = PublicKey::from_openssh(&signer.public_key_openssh())
                    .map_err(|e| SshError::BadKey(e.to_string()))?;
                let mut s = RusshSigner(signer.as_ref());
                (handle.authenticate_publickey_with(target.user.clone(), key, None, &mut s).await?.success(), "publickey")
            }
            SshAuth::Certificate { signer, certificate_openssh } => {
                let cert = Certificate::from_openssh(certificate_openssh.trim())
                    .map_err(|e| SshError::BadKey(format!("certificate: {e}")))?;
                let key = PublicKey::from_openssh(&signer.public_key_openssh())
                    .map_err(|e| SshError::BadKey(e.to_string()))?;
                if cert.public_key() != key.key_data() {
                    return Err(SshError::BadKey("the certificate is for a different key than the signer's".into()));
                }
                let mut s = RusshSigner(signer.as_ref());
                (handle.authenticate_certificate_with(target.user.clone(), cert, None, &mut s).await?.success(), "certificate")
            }
            SshAuth::Password(password) => {
                if password.is_empty() {
                    return Err(SshError::AuthRejected { user: target.user.clone(), method: "password" });
                }
                // russh takes its own String; the copy is passed straight through and dropped by russh after the request.
                (handle.authenticate_password(target.user.clone(), password.0.as_str()).await?.success(), "password")
            }
            SshAuth::Agent(at) => (crate::agent::login(&mut handle, &target.user, at.as_deref()).await?, "agent"),
        };
        if !accepted {
            return Err(SshError::AuthRejected { user: target.user.clone(), method });
        }
        Ok(SshConnection { target: target.clone(), handle })
    }

    pub fn target(&self) -> &SshTarget {
        &self.target
    }

    pub(crate) fn handle(&self) -> &Handle<Client> {
        &self.handle
    }

    /// True once the session ended (network loss, server closed, keepalives unanswered).
    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    /// A `direct-tcpip` channel to `host:port` as seen from the server (e.g. `127.0.0.1:18995`). Nothing listens on the
    /// PC: the stream is only in this process.
    pub async fn open_direct_tcpip(&self, host: &str, port: u16) -> Result<ChannelStream, SshError> {
        let channel = self
            .handle
            .channel_open_direct_tcpip(host, port as u32, "127.0.0.1", 0)
            .await
            .map_err(|e| SshError::Channel(format!("{host}:{port}: {e}")))?;
        Ok(channel.into_stream())
    }

    /// One HTTP/1.1 request to `host:port` on the server's side, over a fresh `direct-tcpip` channel.
    pub async fn http(&self, host: &str, port: u16, request: HttpRequest) -> Result<HttpResponse, SshError> {
        let stream = self.open_direct_tcpip(host, port).await?;
        crate::http::send(stream, &format!("{host}:{port}"), request).await
    }

    /// Close the connection politely.
    pub async fn disconnect(&self) {
        let _ = self.handle.disconnect(russh::Disconnect::ByApplication, "bye", "en").await;
    }
}

#[cfg(test)]
mod password_tests {
    use super::*;

    #[test]
    fn a_password_never_prints() {
        let p = SshPassword::new("hunter2-secret".into());
        let auth = SshAuth::Password(p.clone());
        assert_eq!(format!("{p:?}"), "SshPassword(..)");
        assert!(!format!("{:?}", match &auth { SshAuth::Password(p) => p, _ => unreachable!() }).contains("hunter2"));
        assert!(!p.is_empty() && SshPassword::new(String::new()).is_empty());
    }
}
