// SPDX-License-Identifier: MPL-2.0
//! SVC-APP-2: `ssh.*`, the OS's SSH transport as a capability (permission `ssh`). Any app may reach its servers over SSH with
//! its OWN key, kept in the OS keystore and signing there: the app never holds the private key, and no `ssh.exe`, `~/.ssh` or
//! agent is used (`battalion-ssh`).
//!
//! | cmd | args | value |
//! |---|---|---|
//! | `ssh.key` | `key`? (default `ssh`) | `{public}`: the app's SSH public key line, made on first use (needs the keystore unlocked) |
//! | `ssh.exec` | `host`, `port`?, `user`, `command`, `hostKey`?, `key`?, `stdin`? (base64), `timeoutMs`? | `{status, stdout, stderr, truncated}` (stdout and stderr base64) |
//! | `ssh.tunnel_open` | `host`, `port`?, `user`, `hostKey`?, `key`?, `remoteHost`, `remotePort` | `{id, localPort}`: `127.0.0.1:<localPort>` reaches `remoteHost:remotePort` as the server sees it |
//! | `ssh.tunnel_close` | `id` | `{closed}` |
//! | `ssh.tunnels` | | `{tunnels: [{id, localPort, host, remoteHost, remotePort}]}` |
//!
//! Host keys: with `hostKey` (`SHA256:...`) the server's key must be exactly that one. Without it, a key the app's
//! `known_hosts` (`<root>/ssh/<app>/known_hosts`) already holds must match, and an unknown key is refused with code
//! `host-key-unknown` and its fingerprint: the app shows it to the person and calls again with `hostKey` once they agree. A changed
//! key is `host-key-changed`, a hard stop. Locked keystore: `locked` (ask with `keystore.unlock_prompt`).
//!
//! The numbers are os.json `ssh` settings ([`SshCapSettings`]).

use battalion_host::caps::{CapError, Caller, Capability};
use battalion_host::keyvault::{KeyUse, KeyVault, VaultError};
use battalion_host::Paths;
use battalion_ssh::{ConnectOptions, ExecLimits, HostKeyConfirm, HostKeyPolicy, KnownHosts, SshAuth, SshConnection, SshError, SshTarget, TofuPrompt, VaultSshSigner};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The numbers of `ssh.*` (os.json `ssh`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SshCapSettings {
    /// TCP connect + key exchange + host-key check + login.
    pub connect_timeout_ms: u64,
    /// One `ssh.exec` when the app gives no `timeoutMs`.
    pub exec_timeout_ms: u64,
    /// The most `timeoutMs` an app may ask for.
    pub max_exec_timeout_ms: u64,
    /// Bytes kept of stdout and of stderr each.
    pub max_output_bytes: usize,
    /// The most stdin bytes one `ssh.exec` takes.
    pub max_stdin_bytes: usize,
    /// Open tunnels per app.
    pub max_tunnels_per_app: usize,
}

impl Default for SshCapSettings {
    fn default() -> Self {
        SshCapSettings { connect_timeout_ms: 15_000, exec_timeout_ms: 120_000, max_exec_timeout_ms: 600_000, max_output_bytes: 1024 * 1024, max_stdin_bytes: 512 * 1024, max_tunnels_per_app: 16 }
    }
}

impl SshCapSettings {
    pub fn load(paths: &Paths) -> SshCapSettings {
        battalion_app_api::settings::section(&paths.os_json(), "ssh")
    }
}

struct Tunnel {
    app: String,
    local_port: u16,
    host: String,
    remote_host: String,
    remote_port: u16,
    task: tokio::task::JoinHandle<()>,
    conn: Arc<SshConnection>,
}

/// The `ssh.*` capability.
pub struct SshCap {
    paths: Paths,
    vault: KeyVault,
    settings: SshCapSettings,
    rt: tokio::runtime::Runtime,
    tunnels: Mutex<HashMap<String, Tunnel>>,
    next: std::sync::atomic::AtomicU64,
}

impl SshCap {
    pub fn new(paths: Paths, vault: KeyVault, settings: SshCapSettings) -> SshCap {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("bos-ssh").enable_all().build().expect("the ssh runtime");
        SshCap { paths, vault, settings, rt, tunnels: Mutex::new(HashMap::new()), next: std::sync::atomic::AtomicU64::new(1) }
    }

    fn known_hosts(&self, app: &str) -> KnownHosts {
        KnownHosts::in_dir(self.paths.root().join("ssh").join(app))
    }

    /// The target, the login and the host-key policy of one call.
    fn prepare(&self, caller: &Caller, args: &Value) -> Result<(SshTarget, SshAuth, HostKeyPolicy), CapError> {
        let host = text(args, "host")?;
        if host.is_empty() || host.len() > 253 || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(CapError::bad_args("'host' is a host name or address"));
        }
        let port = match args.get("port") {
            None | Some(Value::Null) => 22,
            Some(v) => v.as_u64().filter(|p| (1..=65535).contains(p)).ok_or_else(|| CapError::bad_args("'port' is 1 to 65535"))? as u16,
        };
        let user = text(args, "user")?;
        if user.is_empty() || user.len() > 64 || user.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(CapError::bad_args("'user' is a user name"));
        }
        let app = self.vault.app(&caller.id).map_err(CapError::from)?;
        let key = key_of(args);
        let signer = VaultSshSigner::new(self.vault.keystore(), &app.vault_name(key)?).map_err(|e| match e {
            battalion_ssh::SignError::Locked => CapError::from(VaultError::Locked),
            battalion_ssh::SignError::Failed(m) if m.starts_with("no keystore") => CapError::from(VaultError::NoVault),
            battalion_ssh::SignError::Failed(m) => CapError::new("failed", m),
        })?;
        let known_hosts = self.known_hosts(&caller.id);
        let policy = match args.get("hostKey").and_then(Value::as_str) {
            Some(fp) if fp.starts_with("SHA256:") && fp.len() < 128 => HostKeyPolicy::Pinned { known_hosts, fingerprint: fp.to_string() },
            Some(_) => return Err(CapError::bad_args("'hostKey' is a SHA256:... fingerprint")),
            None => HostKeyPolicy::Tofu { known_hosts, confirm: Arc::new(Decline) },
        };
        Ok((SshTarget { host: host.to_string(), port, user: user.to_string() }, SshAuth::Key(Arc::new(signer)), policy))
    }

    async fn connect(&self, target: &SshTarget, auth: &SshAuth, policy: HostKeyPolicy) -> Result<SshConnection, CapError> {
        let options = ConnectOptions { connect_timeout: Duration::from_millis(self.settings.connect_timeout_ms), ..ConnectOptions::default() };
        SshConnection::connect(target, auth, policy, &options).await.map_err(ssh_error)
    }

    fn exec(&self, caller: &Caller, args: &Value) -> Result<Value, CapError> {
        let (target, auth, policy) = self.prepare(caller, args)?;
        let command = text(args, "command")?.to_string();
        if command.is_empty() {
            return Err(CapError::bad_args("'command' is empty"));
        }
        let stdin = match args.get("stdin").and_then(Value::as_str) {
            Some(s) => Some(b64_decode(s).ok_or_else(|| CapError::bad_args("'stdin' must be base64"))?),
            None => None,
        };
        if stdin.as_ref().is_some_and(|s| s.len() > self.settings.max_stdin_bytes) {
            return Err(CapError::new("too-large", format!("stdin is at most {} bytes", self.settings.max_stdin_bytes)));
        }
        let timeout = args.get("timeoutMs").and_then(Value::as_u64).unwrap_or(self.settings.exec_timeout_ms).min(self.settings.max_exec_timeout_ms);
        let limits = ExecLimits { max_output_bytes: self.settings.max_output_bytes, timeout: Duration::from_millis(timeout) };
        self.rt.block_on(async {
            let conn = self.connect(&target, &auth, policy).await?;
            let out = match stdin {
                Some(bytes) => conn.exec_with_stdin(&command, Some(std::io::Cursor::new(bytes)), &limits).await,
                None => conn.exec(&command, &limits).await,
            }
            .map_err(ssh_error);
            conn.disconnect().await;
            let out = out?;
            Ok(json!({"status": out.status, "stdout": b64(&out.stdout), "stderr": b64(&out.stderr), "truncated": out.truncated}))
        })
    }

    fn tunnel_open(&self, caller: &Caller, args: &Value) -> Result<Value, CapError> {
        let open = self.tunnels.lock().unwrap_or_else(|p| p.into_inner()).values().filter(|t| t.app == caller.id).count();
        if open >= self.settings.max_tunnels_per_app {
            return Err(CapError::new("too-large", format!("an app keeps at most {} tunnels open", self.settings.max_tunnels_per_app)));
        }
        let (target, auth, policy) = self.prepare(caller, args)?;
        let remote_host = text(args, "remoteHost")?.to_string();
        let remote_port = args.get("remotePort").and_then(Value::as_u64).filter(|p| (1..=65535).contains(p)).ok_or_else(|| CapError::bad_args("'remotePort' is 1 to 65535"))? as u16;
        let (conn, listener) = self.rt.block_on(async {
            let conn = Arc::new(self.connect(&target, &auth, policy).await?);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| CapError::new("failed", format!("no local port: {e}")))?;
            Ok::<_, CapError>((conn, listener))
        })?;
        let local_port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let (c2, rh) = (conn.clone(), remote_host.clone());
        let task = self.rt.spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let (c, rh) = (c2.clone(), rh.clone());
                tokio::spawn(async move {
                    if let Ok(mut ch) = c.open_direct_tcpip(&rh, remote_port).await {
                        let _ = tokio::io::copy_bidirectional(&mut tcp, &mut ch).await;
                    }
                });
            }
        });
        let id = format!("t{}", self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        self.tunnels.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), Tunnel { app: caller.id.clone(), local_port, host: target.host, remote_host, remote_port, task, conn });
        Ok(json!({"id": id, "localPort": local_port}))
    }

    fn tunnel_close(&self, caller: &Caller, args: &Value) -> Result<Value, CapError> {
        let id = text(args, "id")?;
        let t = {
            let mut g = self.tunnels.lock().unwrap_or_else(|p| p.into_inner());
            match g.get(id) {
                Some(t) if t.app == caller.id => g.remove(id),
                _ => None,
            }
        };
        let closed = t.is_some();
        if let Some(t) = t {
            t.task.abort();
            self.rt.block_on(t.conn.disconnect());
        }
        Ok(json!({"closed": closed}))
    }
}

impl Capability for SshCap {
    fn prefix(&self) -> &'static str {
        "ssh."
    }
    fn permission(&self) -> Option<&'static str> {
        Some(battalion_app_api::manifest::PERM_SSH)
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        match cmd {
            "ssh.key" => {
                let app = self.vault.app(&caller.id)?;
                Ok(json!({"public": app.ensure_key(key_of(args), KeyUse::Ssh)?}))
            }
            "ssh.exec" => self.exec(caller, args),
            "ssh.tunnel_open" => self.tunnel_open(caller, args),
            "ssh.tunnel_close" => self.tunnel_close(caller, args),
            "ssh.tunnels" => {
                let g = self.tunnels.lock().unwrap_or_else(|p| p.into_inner());
                let list: Vec<Value> = g
                    .iter()
                    .filter(|(_, t)| t.app == caller.id)
                    .map(|(id, t)| json!({"id": id, "localPort": t.local_port, "host": t.host, "remoteHost": t.remote_host, "remotePort": t.remote_port}))
                    .collect();
                Ok(json!({"tunnels": list}))
            }
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not an ssh call"))),
        }
    }
}

/// An unknown host key is never trusted silently here: the app asks the person and calls again with `hostKey`.
struct Decline;

impl HostKeyConfirm for Decline {
    fn confirm(&self, _prompt: TofuPrompt) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async { false })
    }
}

fn key_of(args: &Value) -> &str {
    args.get("key").and_then(Value::as_str).unwrap_or("ssh")
}

fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str, CapError> {
    args.get(key).and_then(Value::as_str).map(str::trim).ok_or_else(|| CapError::bad_args(format!("'{key}' (a string) is needed")))
}

fn b64(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

/// An SSH failure as a call error with a stable code.
fn ssh_error(e: SshError) -> CapError {
    let code = match &e {
        SshError::HostKeyRejected { .. } => "host-key-unknown",
        SshError::HostKeyChanged { .. } => "host-key-changed",
        SshError::AuthRejected { .. } => "auth-rejected",
        SshError::Locked => "locked",
        SshError::Timeout(_) => "timeout",
        SshError::Channel(_) => "channel",
        _ => "ssh",
    };
    let message = match &e {
        SshError::HostKeyRejected { host, port, fingerprint } => format!("{host}:{port} has a host key this app has not trusted yet: {fingerprint}. Show it to the person; call again with hostKey set to it once they agree"),
        e => e.to_string(),
    };
    CapError::new(code, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use battalion_host::keyvault::VaultSettings;

    fn cap(dir: &std::path::Path) -> (SshCap, KeyVault) {
        let paths = Paths::new(dir);
        let vault = KeyVault::open_with(&paths, &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
        (SshCap::new(paths, vault.clone(), SshCapSettings::default()), vault)
    }

    fn caller() -> Caller {
        Caller { id: "example-a".into(), permissions: vec!["ssh".into()] }
    }

    #[test]
    fn the_key_is_the_apps_own_and_needs_the_keystore() {
        let dir = tempfile::tempdir().unwrap();
        let (c, vault) = cap(dir.path());
        assert_eq!(c.call(&caller(), "ssh.key", &Value::Null).unwrap_err().code, "no-vault");
        vault.create("correct horse battery").unwrap();
        let p = c.call(&caller(), "ssh.key", &Value::Null).unwrap()["public"].as_str().unwrap().to_string();
        assert!(p.starts_with("ssh-ed25519 "));
        let other = Caller { id: "example-b".into(), permissions: vec!["ssh".into()] };
        assert_ne!(c.call(&other, "ssh.key", &Value::Null).unwrap()["public"].as_str().unwrap(), p, "each app has its own SSH key");
        vault.lock();
        assert_eq!(c.call(&caller(), "ssh.key", &Value::Null).unwrap()["public"].as_str().unwrap(), p, "the public half reads locked");
        assert_eq!(c.call(&caller(), "ssh.key", &json!({"key": "second"})).unwrap_err().code, "locked");
    }

    #[test]
    fn bad_arguments_are_refused_before_any_network() {
        let dir = tempfile::tempdir().unwrap();
        let (c, vault) = cap(dir.path());
        vault.create("correct horse battery").unwrap();
        for args in [json!({}), json!({"host": "a b", "user": "u", "command": "x"}), json!({"host": "h", "user": "u", "port": 0, "command": "x"}), json!({"host": "h", "user": "u", "command": "x", "hostKey": "MD5:aa"}), json!({"host": "h", "user": "u", "command": ""})] {
            assert_eq!(c.call(&caller(), "ssh.exec", &args).unwrap_err().code, "bad-args", "{args}");
        }
        assert_eq!(c.call(&caller(), "ssh.tunnel_close", &json!({"id": "t9"})).unwrap()["closed"], false);
        assert_eq!(c.call(&caller(), "ssh.tunnels", &Value::Null).unwrap()["tunnels"], json!([]));
    }

    #[test]
    fn a_server_that_is_not_there_is_a_plain_error() {
        let dir = tempfile::tempdir().unwrap();
        let (c, vault) = cap(dir.path());
        vault.create("correct horse battery").unwrap();
        // A port nothing listens on (bind then drop).
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let e = c.call(&caller(), "ssh.exec", &json!({"host": "127.0.0.1", "port": port, "user": "u", "command": "true"})).unwrap_err();
        assert!(matches!(e.code.as_str(), "ssh" | "timeout"), "{e}");
    }
}
