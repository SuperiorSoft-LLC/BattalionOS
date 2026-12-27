// SPDX-License-Identifier: MPL-2.0
use std::fmt;

/// Every way a connection, login, channel or request can fail. Host-key outcomes are their own variants so a caller can
/// say plainly why it stopped (a changed key is never "continue anyway").
#[derive(Debug)]
pub enum SshError {
    /// The server's host key differs from the one pinned in `known_hosts` (or from the caller's pin). Hard stop.
    HostKeyChanged { host: String, port: u16, fingerprint: String, known_hosts_line: Option<usize> },
    /// An unknown host key was declined at the TOFU prompt.
    HostKeyRejected { host: String, port: u16, fingerprint: String },
    /// The server refused the login (key not in `authorized_keys`, certificate not trusted, wrong principal, expired).
    AuthRejected { user: String, method: &'static str },
    /// The vault is locked: unlock it and try again (CM-K1). Never retried by the pool.
    Locked,
    /// SERVER-KIT-1: the person's SSH agent cannot be used (none runs, or it holds no key).
    Agent(String),
    /// The signer would not sign (unsupported key, damaged vault).
    Sign(String),
    /// A key, certificate or fingerprint string could not be parsed.
    BadKey(String),
    /// The server would not open the channel (forwarding disabled, nothing listening).
    Channel(String),
    /// The HTTP exchange over a channel failed.
    Http(String),
    /// A step took longer than its setting allows.
    Timeout(&'static str),
    /// The `known_hosts` file could not be read or written.
    Io(std::io::Error),
    /// Any other protocol or network error from russh.
    Ssh(String),
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SshError::HostKeyChanged { host, port, fingerprint, known_hosts_line } => write!(
                f,
                "the host key of {host}:{port} changed (now {fingerprint}; pinned at known_hosts line {}): refusing to connect",
                known_hosts_line.map(|l| l.to_string()).unwrap_or_else(|| "-".into())
            ),
            SshError::HostKeyRejected { host, port, fingerprint } => {
                write!(f, "the host key {fingerprint} of {host}:{port} was not accepted")
            }
            SshError::AuthRejected { user, method } => write!(f, "the server refused {method} login for {user}"),
            SshError::Locked => write!(f, "locked: unlock the keystore first"),
            SshError::Agent(e) => write!(f, "{e}"),
            SshError::Sign(e) => write!(f, "signing failed: {e}"),
            SshError::BadKey(e) => write!(f, "bad key: {e}"),
            SshError::Channel(e) => write!(f, "channel refused: {e}"),
            SshError::Http(e) => write!(f, "http over ssh failed: {e}"),
            SshError::Timeout(step) => write!(f, "timed out: {step}"),
            SshError::Io(e) => write!(f, "known_hosts: {e}"),
            SshError::Ssh(e) => write!(f, "ssh: {e}"),
        }
    }
}

impl std::error::Error for SshError {}

impl From<russh::Error> for SshError {
    fn from(e: russh::Error) -> Self {
        SshError::Ssh(e.to_string())
    }
}

impl From<russh::SendError> for SshError {
    fn from(_: russh::SendError) -> Self {
        SshError::Ssh("the session is closed".into())
    }
}

impl From<std::io::Error> for SshError {
    fn from(e: std::io::Error) -> Self {
        SshError::Io(e)
    }
}
