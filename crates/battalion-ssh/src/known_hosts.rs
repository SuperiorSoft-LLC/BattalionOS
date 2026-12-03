// SPDX-License-Identifier: MPL-2.0
//! `known_hosts` under the folder the caller gives (by convention `<home>/ssh/known_hosts`), never `~/.ssh`.
//! The file uses the OpenSSH format (`[host]:port` for a port other than 22), so it stays readable.

use russh::keys::{HashAlg, PublicKey};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use crate::SshError;

/// What the person is asked on first contact with a server (TOFU).
#[derive(Debug, Clone)]
pub struct TofuPrompt {
    pub host: String,
    pub port: u16,
    /// `SHA256:...`, as `ssh-keygen -lf` prints it.
    pub fingerprint: String,
    /// The key algorithm, e.g. `ssh-ed25519`.
    pub algorithm: String,
}

/// The TOFU confirm callback: show the fingerprint, answer `true` to trust and remember the key.
pub trait HostKeyConfirm: Send + Sync {
    fn confirm(&self, prompt: TofuPrompt) -> Pin<Box<dyn Future<Output = bool> + Send + '_>>;
}

/// How the server's host key is checked.
#[derive(Clone)]
pub enum HostKeyPolicy {
    /// An existing server: a key in `known_hosts` must match (a mismatch is a hard stop); an unknown key goes to the
    /// confirm callback and is written to `known_hosts` when accepted.
    Tofu { known_hosts: KnownHosts, confirm: Arc<dyn HostKeyConfirm> },
    /// A droplet: the fingerprint comes from the WebServices certificate route. It must match exactly; on a match the
    /// key is recorded in `known_hosts` so later connections see the same pin.
    Pinned { known_hosts: KnownHosts, fingerprint: String },
}

/// The `known_hosts` file in a folder of the BattalionOS home.
#[derive(Debug, Clone)]
pub struct KnownHosts {
    path: PathBuf,
}

/// Result of looking a host up.
pub(crate) enum Lookup {
    Match,
    Unknown,
    Changed { line: usize },
}

impl KnownHosts {
    /// `known_hosts` inside `dir` (created on first write).
    pub fn in_dir(dir: impl AsRef<Path>) -> Self {
        KnownHosts { path: dir.as_ref().join("known_hosts") }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn lookup(&self, host: &str, port: u16, key: &PublicKey) -> Result<Lookup, SshError> {
        if !self.path.exists() {
            return Ok(Lookup::Unknown);
        }
        match russh::keys::check_known_hosts_path(host, port, key, &self.path) {
            Ok(true) => Ok(Lookup::Match),
            // CM-SEC1: russh answers `false` (not `KeyChanged`) when the host is pinned under a key of ANOTHER algorithm.
            // A man in the middle offering, say, an ECDSA key for a host pinned as ed25519 would then get a fresh TOFU
            // prompt instead of the hard stop. Any recorded key for this host makes a non-matching key a change.
            Ok(false) => match russh::keys::known_hosts::known_host_keys_path(host, port, &self.path) {
                Ok(recorded) => match recorded.first() {
                    Some((line, _)) => Ok(Lookup::Changed { line: *line }),
                    None => Ok(Lookup::Unknown),
                },
                Err(e) => Err(SshError::Io(std::io::Error::other(e.to_string()))),
            },
            Err(russh::keys::Error::KeyChanged { line }) => Ok(Lookup::Changed { line }),
            Err(e) => Err(SshError::Io(std::io::Error::other(e.to_string()))),
        }
    }

    /// Record `key` for `host:port`.
    pub(crate) fn learn(&self, host: &str, port: u16, key: &PublicKey) -> Result<(), SshError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        russh::keys::known_hosts::learn_known_hosts_path(host, port, key, &self.path)
            .map_err(|e| SshError::Io(std::io::Error::other(e.to_string())))
    }

    /// "Forget this server's key" (Settings, for a real re-install): drop every line for `host:port`.
    /// Returns how many lines were removed.
    pub fn forget(&self, host: &str, port: u16) -> Result<usize, SshError> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e.into()),
        };
        let name = host_pattern(host, port);
        let mut removed = 0;
        let kept: Vec<&str> = text
            .lines()
            .filter(|line| {
                let hosts = line.split_whitespace().next().unwrap_or("");
                let hit = hosts.split(',').any(|h| h == name);
                if hit {
                    removed += 1;
                }
                !hit
            })
            .collect();
        let mut out = kept.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        std::fs::write(&self.path, out)?;
        Ok(removed)
    }
}

fn host_pattern(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    }
}

/// `SHA256:...` of a public key.
pub(crate) fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// `SHA256:...` of an OpenSSH public key line (`ssh-ed25519 AAAA... comment`): what a pin is compared against.
pub fn fingerprint_of_openssh(line: &str) -> Result<String, SshError> {
    let key = PublicKey::from_openssh(line.trim()).map_err(|e| SshError::BadKey(e.to_string()))?;
    Ok(fingerprint(&key))
}
