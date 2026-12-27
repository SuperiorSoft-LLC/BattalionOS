// SPDX-License-Identifier: MPL-2.0
//! SVC-APP-2: `ssh.*`, the OS's SSH transport as a capability (permission `ssh`). Any app may reach its servers over SSH with
//! its OWN key, kept in the OS keystore and signing there: the app never holds the private key, and no `ssh.exe`, `~/.ssh` or
//! agent is used (`battalion-ssh`).
//!
//! | cmd | args | value |
//! |---|---|---|
//! | `ssh.key` | `key`? (default `ssh`) | `{public}`: the app's SSH public key line, made on first use (needs the keystore unlocked) |
//! | `ssh.exec` | `host`, `port`?, `user`, `command`, `hostKey`?, `key`?, `stdin`? (base64) or `stdinFile`?, `timeoutMs`?, `id`? | `{status, stdout, stderr, truncated}` (stdout and stderr base64) |
//! | `ssh.upload` | the connection args, `file`, `path`, `mode`? (`"600"`), `timeoutMs`?, `id`? | `{path, bytes}` |
//! | `ssh.download` | the connection args, `path`, `file`, `timeoutMs`?, `id`? | `{file, bytes}` |
//! | `ssh.tunnel_open` | `host`, `port`?, `user`, `hostKey`?, `key`?, `remoteHost`, `remotePort` | `{id, localPort}`: `127.0.0.1:<localPort>` reaches `remoteHost:remotePort` as the server sees it |
//! | `ssh.tunnel_close` | `id` | `{closed}` |
//! | `ssh.tunnels` | | `{tunnels: [{id, localPort, host, remoteHost, remotePort}]}` |
//!
//! Host keys: with `hostKey` (`SHA256:...`) the server's key must be exactly that one. Without it, a key the app's
//! `known_hosts` (`<root>/ssh/<app>/known_hosts`) already holds must match, and an unknown key is refused with code
//! `host-key-unknown` and its fingerprint: the app shows it to the person and calls again with `hostKey` once they agree. A changed
//! key is `host-key-changed`, a hard stop. Locked keystore: `locked` (ask with `keystore.unlock_prompt`).
//!
//! OS-CAPS-2 (bos.ssh 1.1): files move to and from a server, streamed, never held in memory or carried in a call. `file` (and
//! `stdinFile`) is a path in the app's OWN folder ([`battalion_host::appfiles`]); `path` is the path on the server (relative = from
//! the login's home). `ssh.upload` streams the file into `<path>.bos-part` (folders made), sets `mode` if given, renames it over
//! `<path>` and checks the server holds every byte. `ssh.download` reads the size first, streams the file into the app's
//! `<file>.bos-part` and renames it over `<file>` only when every byte came. The server needs a POSIX `sh` with `cat`, `wc`,
//! `mkdir`, `mv` (every Linux and BSD has them): no SFTP subsystem is needed. `ssh.exec` `stdinFile` streams a file as the
//! command's stdin (a database restore, an image load), past the inline `stdin` cap. These take `maxTransferBytes` and the
//! transfer timeouts; the same login, host-key and permission rules as every `ssh.*` call.
//!
//! Progress: while bytes move, the app hears `ssh.progress` events (its own only, `/v1/events`) `{id, op, bytes, total, done}`
//! (`op` = `upload`, `download` or `exec`; `total` is null when unknown; the last has `done: true` and `ok`). `id` is the
//! app's own label for the transfer (default: one the OS picks, also in the answer).
//!
//! The numbers are os.json `ssh` settings ([`SshCapSettings`]).

use battalion_host::caps::{CapError, Caller, Capability, Events};
use battalion_host::keyvault::{KeyUse, KeyVault, VaultError};
use battalion_host::Paths;
use battalion_ssh::{ConnectOptions, ExecLimits, HostKeyConfirm, HostKeyPolicy, KnownHosts, SshAuth, SshConnection, SshError, SshTarget, TofuPrompt, VaultSshSigner};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use battalion_host::appfiles;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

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
    /// The most stdin bytes one `ssh.exec` takes inline (`stdin`, base64 in the call); a bigger stdin is a `stdinFile`.
    pub max_stdin_bytes: usize,
    /// Open tunnels per app.
    pub max_tunnels_per_app: usize,
    /// OS-CAPS-2: the largest file `ssh.upload`, `ssh.download` or a `stdinFile` moves (bytes).
    pub max_transfer_bytes: u64,
    /// OS-CAPS-2: a transfer's whole run when the app gives no `timeoutMs`.
    pub transfer_timeout_ms: u64,
    /// OS-CAPS-2: the most `timeoutMs` a transfer may ask for.
    pub max_transfer_timeout_ms: u64,
    /// OS-CAPS-2: an `ssh.progress` event after at least this many more bytes.
    pub progress_every_bytes: u64,
}

impl Default for SshCapSettings {
    fn default() -> Self {
        SshCapSettings {
            connect_timeout_ms: 15_000, exec_timeout_ms: 120_000, max_exec_timeout_ms: 600_000, max_output_bytes: 1024 * 1024, max_stdin_bytes: 512 * 1024,
            max_tunnels_per_app: 16,
            max_transfer_bytes: 4 * 1024 * 1024 * 1024,
            transfer_timeout_ms: 1_800_000,
            max_transfer_timeout_ms: 6 * 3_600_000,
            progress_every_bytes: 1024 * 1024,
        }
    }
}

impl SshCapSettings {
    pub fn load(paths: &Paths) -> SshCapSettings {
        battalion_app_api::settings::section(&paths.os_json(), "ssh")
    }
}

struct Tunnel {
    /// LOCK-PERSON-1: whose it is; the same app of another person neither lists nor closes it.
    user: battalion_host::UserId,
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
    /// OS-CAPS-2: where `ssh.progress` goes; `None` = no progress events (a transfer still works).
    events: Option<Arc<Events>>,
}

impl SshCap {
    pub fn new(paths: Paths, vault: KeyVault, settings: SshCapSettings) -> SshCap {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("bos-ssh").enable_all().build().expect("the ssh runtime");
        SshCap { paths, vault, settings, rt, tunnels: Mutex::new(HashMap::new()), next: std::sync::atomic::AtomicU64::new(1), events: None }
    }

    /// OS-CAPS-2: tell each app the progress of its transfers on `events` (`ssh.progress`).
    pub fn with_events(mut self, events: Arc<Events>) -> SshCap {
        self.events = Some(events);
        self
    }

    /// The progress meter of one transfer (`id` from the app, else one picked here).
    fn meter(&self, caller: &Caller, args: &Value, op: &'static str, total: Option<u64>) -> Result<Arc<Meter>, CapError> {
        let id = match args.get("id") {
            None | Some(Value::Null) => format!("x{}", self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst)),
            Some(Value::String(s)) if !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) => s.clone(),
            Some(_) => return Err(CapError::bad_args("'id' is 1 to 64 letters, digits, '-', '_' or '.'")),
        };
        Ok(Arc::new(Meter { events: self.events.clone(), user: caller.user.clone(), app: caller.id.clone(), id, op, total, step: self.settings.progress_every_bytes.max(1), bytes: AtomicU64::new(0), told: AtomicU64::new(0) }))
    }

    fn transfer_limits(&self, args: &Value) -> ExecLimits {
        let timeout = args.get("timeoutMs").and_then(Value::as_u64).unwrap_or(self.settings.transfer_timeout_ms).min(self.settings.max_transfer_timeout_ms);
        ExecLimits { max_output_bytes: self.settings.max_output_bytes, timeout: Duration::from_millis(timeout) }
    }

    /// A file of the app's own folder to send: opened, its size checked against `maxTransferBytes`.
    fn local_source(&self, caller: &Caller, rel: &str, what: &str) -> Result<(std::path::PathBuf, u64), CapError> {
        let (path, size) = appfiles::for_read(&caller.paths(&self.paths), &caller.id, rel, what)?;
        if size > self.settings.max_transfer_bytes {
            return Err(CapError::new("too-large", format!("'{what}' is {size} bytes; a transfer is at most {} (ssh.maxTransferBytes)", self.settings.max_transfer_bytes)));
        }
        Ok((path, size))
    }

    /// `ssh.upload`: stream an app file to `path` on the server.
    fn upload(&self, caller: &Caller, args: &Value) -> Result<Value, CapError> {
        let (target, auth, policy) = self.prepare(caller, args)?;
        let remote = remote_path(args)?;
        let mode = match args.get("mode") {
            None | Some(Value::Null) => None,
            Some(Value::String(m)) if (3..=4).contains(&m.len()) && m.bytes().all(|b| (b'0'..=b'7').contains(&b)) => Some(m.clone()),
            Some(_) => return Err(CapError::bad_args("'mode' is an octal mode such as \"600\"")),
        };
        let (local, size) = self.local_source(caller, text(args, "file")?, "file")?;
        let limits = self.transfer_limits(args);
        let meter = self.meter(caller, args, "upload", Some(size))?;
        let command = upload_command(&remote, mode.as_deref());
        let result = self.rt.block_on(async {
            let file = tokio::fs::File::open(&local).await.map_err(|e| CapError::new("failed", format!("'file': {e}")))?;
            let conn = self.connect(&target, &auth, policy).await?;
            let out = conn.exec_with_stdin(&command, Some(Metered { inner: file, meter: meter.clone() }), &limits).await.map_err(ssh_error);
            conn.disconnect().await;
            let out = out?;
            if !out.ok() {
                return Err(remote_failed("upload", &remote, &out));
            }
            let held: u64 = out.stdout_text().trim().parse().map_err(|_| CapError::new("failed", format!("the server did not say how much of {remote} it holds")))?;
            if held != size {
                return Err(CapError::new("failed", format!("the server holds {held} of {size} bytes of {remote}")));
            }
            Ok(json!({"path": remote, "bytes": size, "id": meter.id}))
        });
        meter.finish(result.is_ok());
        result
    }

    /// `ssh.download`: stream `path` on the server into an app file.
    fn download(&self, caller: &Caller, args: &Value) -> Result<Value, CapError> {
        let (target, auth, policy) = self.prepare(caller, args)?;
        let remote = remote_path(args)?;
        let part = appfiles::for_write(&caller.paths(&self.paths), &caller.id, text(args, "file")?, "file")?;
        let limits = self.transfer_limits(args);
        let max = self.settings.max_transfer_bytes;
        let id_meter = self.meter(caller, args, "download", None)?;
        let result = self.rt.block_on(async {
            let conn = self.connect(&target, &auth, policy).await?;
            let r = async {
                let sized = conn.exec(&format!("wc -c < {}", sh_quote(&remote)), &ExecLimits { max_output_bytes: 64, timeout: limits.timeout }).await.map_err(ssh_error)?;
                if !sized.ok() {
                    return Err(remote_failed("download", &remote, &sized));
                }
                let size: u64 = sized.stdout_text().parse().map_err(|_| CapError::new("failed", format!("the size of {remote} did not read")))?;
                if size > max {
                    return Err(CapError::new("too-large", format!("{remote} is {size} bytes; a transfer is at most {max} (ssh.maxTransferBytes)")));
                }
                let meter = Arc::new(Meter { total: Some(size), ..id_meter.fresh() });
                let file = tokio::fs::File::create(&part.part).await.map_err(|e| CapError::new("failed", format!("'file': {e}")))?;
                let mut sink = Metered { inner: file, meter: meter.clone() };
                let out = conn.exec_streamed(&format!("cat -- {}", sh_quote(&remote)), None::<tokio::io::Empty>, &mut sink, size, &limits).await.map_err(ssh_error);
                meter.finish_quiet();
                let out = out?;
                if !out.output.ok() {
                    return Err(remote_failed("download", &remote, &out.output));
                }
                if out.output.truncated || out.stdout_bytes != size {
                    return Err(CapError::new("failed", format!("{remote} changed while it was read ({} of {size} bytes)", out.stdout_bytes)));
                }
                sink.inner.sync_all().await.map_err(|e| CapError::new("failed", format!("'file': {e}")))?;
                Ok(size)
            }
            .await;
            conn.disconnect().await;
            r
        });
        let result = result.and_then(|size| {
            let rel = part.rel.clone();
            part.commit()?;
            Ok(json!({"file": rel, "bytes": size, "id": id_meter.id}))
        });
        id_meter.finish(result.is_ok());
        result
    }

    /// UR-4: the known hosts of the caller's user, per app.
    fn known_hosts(&self, caller: &Caller) -> KnownHosts {
        KnownHosts::in_dir(caller.paths(&self.paths).ssh_dir(&caller.id))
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
        let vault = self.vault.for_user(&caller.user);
        let app = vault.app(&caller.id).map_err(CapError::from)?;
        let key = key_of(args);
        let signer = VaultSshSigner::new(vault.keystore(), &app.vault_name(key)?).map_err(|e| match e {
            battalion_ssh::SignError::Locked => CapError::from(VaultError::Locked),
            battalion_ssh::SignError::Failed(m) if m.starts_with("no keystore") => CapError::from(VaultError::NoVault),
            battalion_ssh::SignError::Failed(m) => CapError::new("failed", m),
        })?;
        let known_hosts = self.known_hosts(caller);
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
        let given = |k: &str| args.get(k).is_some_and(|v| !v.is_null());
        if given("stdin") && given("stdinFile") {
            return Err(CapError::bad_args("give 'stdin' (base64) or 'stdinFile', not both"));
        }
        let stdin = match args.get("stdin").and_then(Value::as_str) {
            Some(s) => Some(b64_decode(s).ok_or_else(|| CapError::bad_args("'stdin' must be base64"))?),
            None => None,
        };
        if stdin.as_ref().is_some_and(|s| s.len() > self.settings.max_stdin_bytes) {
            return Err(CapError::new("too-large", format!("stdin is at most {} bytes inline (ssh.maxStdinBytes); stream a bigger one with stdinFile", self.settings.max_stdin_bytes)));
        }
        if given("stdinFile") {
            // OS-CAPS-2: a file of the app's own folder streamed as stdin, with the transfer limits and progress.
            let (local, size) = self.local_source(caller, text(args, "stdinFile")?, "stdinFile")?;
            let limits = self.transfer_limits(args);
            let meter = self.meter(caller, args, "exec", Some(size))?;
            let result = self.rt.block_on(async {
                let file = tokio::fs::File::open(&local).await.map_err(|e| CapError::new("failed", format!("'stdinFile': {e}")))?;
                let conn = self.connect(&target, &auth, policy).await?;
                let out = conn.exec_with_stdin(&command, Some(Metered { inner: file, meter: meter.clone() }), &limits).await.map_err(ssh_error);
                conn.disconnect().await;
                let out = out?;
                Ok(json!({"status": out.status, "stdout": b64(&out.stdout), "stderr": b64(&out.stderr), "truncated": out.truncated, "id": meter.id}))
            });
            meter.finish(result.as_ref().is_ok_and(|v| v["status"] == 0));
            return result;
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
        let open = self.tunnels.lock().unwrap_or_else(|p| p.into_inner()).values().filter(|t| (&t.user, &t.app) == (&caller.user, &caller.id)).count();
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
        self.tunnels.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), Tunnel { user: caller.user.clone(), app: caller.id.clone(), local_port, host: target.host, remote_host, remote_port, task, conn });
        Ok(json!({"id": id, "localPort": local_port}))
    }

    fn tunnel_close(&self, caller: &Caller, args: &Value) -> Result<Value, CapError> {
        let id = text(args, "id")?;
        let t = {
            let mut g = self.tunnels.lock().unwrap_or_else(|p| p.into_inner());
            match g.get(id) {
                Some(t) if (&t.user, &t.app) == (&caller.user, &caller.id) => g.remove(id),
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
                let app = self.vault.for_user(&caller.user).app(&caller.id)?;
                Ok(json!({"public": app.ensure_key(key_of(args), KeyUse::Ssh)?}))
            }
            "ssh.exec" => self.exec(caller, args),
            "ssh.upload" => self.upload(caller, args),
            "ssh.download" => self.download(caller, args),
            "ssh.tunnel_open" => self.tunnel_open(caller, args),
            "ssh.tunnel_close" => self.tunnel_close(caller, args),
            "ssh.tunnels" => {
                let g = self.tunnels.lock().unwrap_or_else(|p| p.into_inner());
                let list: Vec<Value> = g
                    .iter()
                    .filter(|(_, t)| (&t.user, &t.app) == (&caller.user, &caller.id))
                    .map(|(id, t)| json!({"id": id, "localPort": t.local_port, "host": t.host, "remoteHost": t.remote_host, "remotePort": t.remote_port}))
                    .collect();
                Ok(json!({"tunnels": list}))
            }
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not an ssh call"))),
        }
    }
}

/// OS-CAPS-2: the progress of one transfer, told to its app as `ssh.progress` events.
struct Meter {
    events: Option<Arc<Events>>,
    user: battalion_host::UserId,
    app: String,
    id: String,
    op: &'static str,
    total: Option<u64>,
    step: u64,
    bytes: AtomicU64,
    told: AtomicU64,
}

impl Meter {
    /// A meter for the same transfer, counting from zero (a download learns its total once it started).
    fn fresh(&self) -> Meter {
        Meter { events: self.events.clone(), user: self.user.clone(), app: self.app.clone(), id: self.id.clone(), op: self.op, total: self.total, step: self.step, bytes: AtomicU64::new(0), told: AtomicU64::new(0) }
    }

    fn add(&self, n: u64) {
        let now = self.bytes.fetch_add(n, Ordering::Relaxed) + n;
        let told = self.told.load(Ordering::Relaxed);
        if now >= told + self.step && self.told.compare_exchange(told, now, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            self.tell(json!({"id": self.id, "op": self.op, "bytes": now, "total": self.total, "done": false}));
        }
    }

    fn tell(&self, data: Value) {
        if let Some(e) = &self.events {
            e.publish_to_user(self.user.as_str(), &self.app, "ssh.progress", data);
        }
    }

    /// The last event: `done`, and whether it worked.
    fn finish(&self, ok: bool) {
        self.tell(json!({"id": self.id, "op": self.op, "bytes": self.bytes.load(Ordering::Relaxed), "total": self.total, "done": true, "ok": ok}));
    }

    /// The bytes so far told once more (a download's inner meter; the outer one says `done`).
    fn finish_quiet(&self) {
        let now = self.bytes.load(Ordering::Relaxed);
        if now > self.told.swap(now, Ordering::Relaxed) {
            self.tell(json!({"id": self.id, "op": self.op, "bytes": now, "total": self.total, "done": false}));
        }
    }
}

/// A file read or written through a [`Meter`].
struct Metered<T> {
    inner: T,
    meter: Arc<Meter>,
}

impl<T: AsyncRead + Unpin> AsyncRead for Metered<T> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = r {
            self.meter.add((buf.filled().len() - before) as u64);
        }
        r
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Metered<T> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<std::io::Result<usize>> {
        let r = Pin::new(&mut self.inner).poll_write(cx, data);
        if let Poll::Ready(Ok(n)) = r {
            self.meter.add(n as u64);
        }
        r
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A path on the server: 1 to 4096 characters, no control character.
fn remote_path(args: &Value) -> Result<String, CapError> {
    let p = text(args, "path")?;
    if p.is_empty() || p.len() > 4096 || p.chars().any(char::is_control) {
        return Err(CapError::bad_args("'path' is a path on the server (1 to 4096 characters, no control characters)"));
    }
    Ok(p.to_string())
}

/// A word the POSIX shell reads back as exactly `s`.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The server side of `ssh.upload`, run by `sh` whatever the login shell is: stdin into `<path>.bos-part` (folders made), the
/// mode, the rename, then the byte count the server holds (the caller compares it to what it sent).
fn upload_command(remote: &str, mode: Option<&str>) -> String {
    let (p, part) = (sh_quote(remote), sh_quote(&format!("{remote}{}", appfiles::PART_SUFFIX)));
    let chmod = mode.map(|m| format!(" && chmod {m} {part}")).unwrap_or_default();
    let script = format!("mkdir -p -- \"$(dirname -- {p})\" && cat > {part}{chmod} && mv -f -- {part} {p} && wc -c < {p}");
    format!("sh -c {}", sh_quote(&script))
}

/// A server-side step that exited non-zero, with what it said.
fn remote_failed(op: &str, remote: &str, out: &battalion_ssh::ExecOutput) -> CapError {
    let said: String = out.stderr_text().chars().take(400).collect();
    CapError::new("remote", format!("{op} of {remote}: the server answered {} ({said})", out.status.map(|s| s.to_string()).unwrap_or_else(|| "no status".into())))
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
        Caller { id: "example-a".into(), permissions: vec!["ssh".into()], user: battalion_host::UserId::owner() }
    }

    #[test]
    fn the_key_is_the_apps_own_and_needs_the_keystore() {
        let dir = tempfile::tempdir().unwrap();
        let (c, vault) = cap(dir.path());
        assert_eq!(c.call(&caller(), "ssh.key", &Value::Null).unwrap_err().code, "no-vault");
        vault.create("correct horse battery").unwrap();
        let p = c.call(&caller(), "ssh.key", &Value::Null).unwrap()["public"].as_str().unwrap().to_string();
        assert!(p.starts_with("ssh-ed25519 "));
        let other = Caller { id: "example-b".into(), permissions: vec!["ssh".into()], user: battalion_host::UserId::owner() };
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
