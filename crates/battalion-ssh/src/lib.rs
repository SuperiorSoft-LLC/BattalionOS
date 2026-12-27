// SPDX-License-Identifier: MPL-2.0
//! CM-B1: `battalion-ssh`, the in-process SSH client (design: CLOUD-MANAGER.md section 5.1).
//!
//! SSH is part of the OS: no `ssh.exe`, no `~/.ssh`, no Windows OpenSSH. An SSH agent signs only
//! where the person chose it for that login ([`SshAuth::Agent`], SERVER-KIT-1). Everything this crate reads or
//! writes lives under a folder the caller gives (by convention `<home>/ssh/`).
//!
//! - [`SshSigner`]: login signs through this trait, never with key bytes in this crate. The vault
//!   (`battalion-keystore`, CM-A6) implements it as `VaultSshSigner` (feature `keystore`, CM-K1); tests may also use
//!   `MemorySigner` (feature `test-signer`).
//! - [`KnownHosts`] and [`HostKeyPolicy`]: `known_hosts` under the given folder, a TOFU confirm callback
//!   ([`HostKeyConfirm`]) or a pin handed in by the caller. A changed key is a hard stop.
//! - [`SshConnection::connect`]: key login ([`SshAuth::Key`]) or OpenSSH user-certificate login
//!   ([`SshAuth::Certificate`]), or a one-time password login ([`SshAuth::Password`], SIM-SERVER-2: only to put the
//!   device key on a new server; the password is wiped on drop and never printed).
//! - [`SshConnection::open_direct_tcpip`]: a `direct-tcpip` channel as an `AsyncRead + AsyncWrite` stream; no local
//!   listening port is opened.
//! - [`SshConnection::http`]: one HTTP/1.1 request spoken over a fresh channel ([`HttpRequest`], [`HttpResponse`]).
//! - [`SshConnection::exec`] / [`SshConnection::exec_with_stdin`] (CM-B4): one command over a `session` channel, stdin
//!   streamed, output bounded ([`ExecLimits`]): the "Add server" checks and the manager install.
//!   [`SshConnection::exec_streamed`] (OS-CAPS-2): the same with stdout streamed into a writer (a file), for file transfer.
//! - [`TunnelPool`]: one connection per target, connect on first use, idle close, reconnect with backoff.

mod agent;
mod client;
mod error;
mod exec;
mod http;
mod known_hosts;
mod pool;
mod signer;

pub use client::{ConnectOptions, SshAuth, SshConnection, SshPassword, SshTarget};
pub use error::SshError;
pub use exec::{ExecLimits, ExecOutput, StreamedOutput};
pub use http::{HttpRequest, HttpResponse};
pub use known_hosts::{fingerprint_of_openssh, HostKeyConfirm, HostKeyPolicy, KnownHosts, TofuPrompt};
pub use pool::{AuthSource, PoolSettings, PoolTarget, TunnelPool};
#[cfg(feature = "test-signer")]
pub use signer::MemorySigner;
pub use signer::{SignError, SshSigner};
#[cfg(feature = "keystore")]
pub use signer::VaultSshSigner;

/// The stream a `direct-tcpip` channel turns into (`AsyncRead + AsyncWrite`).
pub type ChannelStream = russh::ChannelStream<russh::client::Msg>;
