// SPDX-License-Identifier: MPL-2.0
//! CM-B4: the remote targets of the Cloud Manager (CLOUD-MANAGER.md 3.3, 4.2 A, 5.1, 5.3). No window here: the desktop's
//! `os_frame_services` calls this, and the opt-in end-to-end test drives it against a simulated server
//! (`scripts/test-server/`).
//!
//! - **Add server** ([`Remote::probe`], [`Remote::trust`], [`Remote::install`], [`Remote::pair`]): connect and show the
//!   host key (nothing is trusted yet); on the person's confirm, pin it in `<home>/ssh/known_hosts` (TOFU), log in with
//!   the device SSH key from the vault, run the checks of 5.3; install the manager with the exact run shape (`docker run
//!   -d --name battalion-cloud-manager --restart unless-stopped --network host ...`) from an image loaded into the
//!   server's Docker (`docker save` here, `docker load` there, no registry), with this device's services key as the
//!   pinned admin; then `hello` over a `direct-tcpip` channel must say `paired` and a session with this device's key
//!   must open. The server is saved in `<home>/services/targets.json`.
//! - **Targets** ([`Remote::targets`]): each saved server with online/offline (its manager answered `hello` through the
//!   tunnel, or why not).
//! - **Calls** ([`Remote::call`], [`Remote::plan`], [`Remote::apply`]): the remote half of `os_frame_services`. Reads and
//!   plans run on a session (made with a signed challenge, cached until shortly before it ends); `install` / `remove` are
//!   signed by the vault's services key over the plan hash the person was shown.
//!
//! Login: [`auth::VaultKeyAuth`] (an existing server) or [`auth::CertificateAuth`] (a droplet's 1-hour certificate; no
//! issuer ships in this build). Errors are `"<code>: <one sentence>"`, the desktop's form.

pub mod add;
pub mod auth;
pub mod targets;

use battalion_host::keyvault::KeyVault;
use battalion_services_api::command::{CommandRequest, Hello, Proof, SessionArgs, SessionAnswer};
use battalion_services_api::message::SignedFields;
use battalion_ssh::{ConnectOptions, ExecLimits, HostKeyConfirm, HostKeyPolicy, HttpRequest, KnownHosts, PoolSettings, PoolTarget, SshError, TofuPrompt, TunnelPool};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use add::{ImageSource, LocalDockerImage, ProbeAnswer, ServerAdded, ServerCheck, SignedRegistryImage};
pub use auth::{CertificateAuth, CertificateIssuer, VaultKeyAuth};
pub use targets::{SavedTarget, Targets};

/// The numbers of the remote side. Each is an `os.json` `"services"` key with a default (read by the host).
#[derive(Debug, Clone)]
pub struct RemoteSettings {
    /// `managerPort`: the manager's loopback port on the server (18995).
    pub manager_port: u16,
    /// `tunnelIdleMs`, connect timers, backoff.
    pub pool: PoolSettings,
    /// `targetCheckConnectMs`: the connect timeout when the targets list asks each server whether it is online.
    pub status_connect_ms: u64,
    /// `callTimeoutMs`: one call to a manager (open channel, request, answer).
    pub call_timeout_ms: u64,
    /// `applyTimeoutMs`: one signed write (install, update, rollback, remove), which runs a whole journaled transaction
    /// on the server: pulls, a pre-update snapshot (CM-BKP-1), health waits and the settle.
    pub apply_timeout_ms: u64,
    /// The check and run commands over SSH.
    pub exec: ExecLimits,
    /// `managerLoadTimeoutMs`: `docker load` of the manager image on the server.
    pub load_timeout_ms: u64,
    /// `managerImageMaxBytes`: the largest image `docker save` may hand over.
    pub image_max_bytes: usize,
    /// `managerHelloWaitMs`: how long after `docker run` the install waits for `hello` to answer.
    pub hello_wait_ms: u64,
    /// `sessionMarginMs`: a cached session is renewed this long before it ends.
    pub session_margin_ms: u64,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        RemoteSettings {
            manager_port: battalion_services_api::names::DEFAULT_MANAGER_PORT,
            pool: PoolSettings::default(),
            status_connect_ms: 5_000,
            call_timeout_ms: 120_000,
            apply_timeout_ms: 900_000,
            exec: ExecLimits::default(),
            load_timeout_ms: 600_000,
            image_max_bytes: 512 * 1024 * 1024,
            hello_wait_ms: 60_000,
            session_margin_ms: 60_000,
        }
    }
}

impl RemoteSettings {
    /// From the `os.json` `"services"` section: missing keys default, unknown keys are ignored.
    pub fn from_section(s: &serde_json::Map<String, Value>) -> RemoteSettings {
        let d = RemoteSettings::default();
        let n = |k: &str, def: u64| s.get(k).and_then(Value::as_u64).unwrap_or(def);
        let mut pool = d.pool.clone();
        pool.idle = Duration::from_millis(n("tunnelIdleMs", pool.idle.as_millis() as u64).max(1_000));
        RemoteSettings {
            manager_port: s.get("managerPort").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0).unwrap_or(d.manager_port),
            pool,
            status_connect_ms: n("targetCheckConnectMs", d.status_connect_ms).max(100),
            call_timeout_ms: n("callTimeoutMs", d.call_timeout_ms).max(1_000),
            apply_timeout_ms: n("applyTimeoutMs", d.apply_timeout_ms).max(1_000),
            exec: d.exec,
            load_timeout_ms: n("managerLoadTimeoutMs", d.load_timeout_ms).max(1_000),
            image_max_bytes: n("managerImageMaxBytes", d.image_max_bytes as u64) as usize,
            hello_wait_ms: n("managerHelloWaitMs", d.hello_wait_ms),
            session_margin_ms: n("sessionMarginMs", d.session_margin_ms),
        }
    }
}

/// An error as the page shows it: `"<code>: <sentence>"`.
pub type Answer<T> = Result<T, String>;

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub(crate) fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).expect("os randomness");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// An SSH failure in the page's words. A changed host key is a hard stop with no way around it here.
pub(crate) fn ssh_err(e: SshError) -> String {
    match e {
        SshError::HostKeyChanged { host, port, fingerprint, .. } => format!(
            "host-key-changed: the host key of {host}:{port} is not the one pinned (it now shows {fingerprint}); BattalionOS will not connect. If the server was really reinstalled, use \"Forget this server's key\" first"
        ),
        SshError::HostKeyRejected { host, port, .. } => format!("host-key-rejected: the host key of {host}:{port} was not confirmed"),
        SshError::AuthRejected { user, .. } => format!("auth-rejected: the server refused the login of '{user}'; add this device's SSH key to that user's authorized_keys"),
        SshError::Locked => "locked: unlock the BattalionOS keystore first".into(),
        SshError::Timeout(step) => format!("unreachable: the server did not answer in time ({step})"),
        SshError::Channel(m) => format!("forwarding: the server refused a tunnel channel ({m}); sshd must allow TCP forwarding"),
        e => format!("unreachable: {e}"),
    }
}

/// The device's id in a manager's device set: `dev-` + the first 16 hex of its services key fingerprint (the manager's
/// rule for a pinned admin, `DeviceSigned::pin_admin`).
pub fn device_id_for(services_public_line: &str) -> String {
    format!("dev-{}", &battalion_services_auth::devices::key_fingerprint(services_public_line.trim())[..16])
}

/// A TOFU confirm that answers from a decision made before connecting: `Some(fp)` accepts exactly that fingerprint,
/// `None` records what was offered and declines (the probe).
pub(crate) struct Decided {
    pub accept: Option<String>,
    pub seen: Mutex<Option<TofuPrompt>>,
}

impl HostKeyConfirm for Decided {
    fn confirm(&self, prompt: TofuPrompt) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        let yes = self.accept.as_deref().is_some_and(|fp| fp == prompt.fingerprint);
        *self.seen.lock().unwrap_or_else(|p| p.into_inner()) = Some(prompt);
        Box::pin(async move { yes })
    }
}

struct Session {
    token: String,
    expires_at: u64,
}

/// The remote targets of this device.
pub struct Remote {
    home: PathBuf,
    vault: KeyVault,
    settings: RemoteSettings,
    rt: tokio::runtime::Runtime,
    pool: Arc<TunnelPool>,
    /// Pool entries made, by target id (with the pin they were made with).
    pooled: Mutex<HashMap<String, String>>,
    probes: Mutex<HashMap<String, add::Probe>>,
    sessions: Mutex<HashMap<String, Session>>,
    issuer: Mutex<Option<Arc<dyn CertificateIssuer>>>,
}

impl Remote {
    /// The remote side over `<home>` (`ssh/known_hosts`, `services/targets.json`) and the OS vault.
    pub fn open(home: &Path, vault: KeyVault, settings: RemoteSettings) -> Answer<Remote> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("services-remote")
            .enable_all()
            .build()
            .map_err(|e| format!("internal: the remote services runtime did not start ({e})"))?;
        let pool = {
            let _g = rt.enter();
            let p = TunnelPool::new(settings.pool.clone());
            p.spawn_reaper();
            p
        };
        Ok(Remote {
            home: home.to_path_buf(),
            vault,
            settings,
            rt,
            pool,
            pooled: Mutex::new(HashMap::new()),
            probes: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            issuer: Mutex::new(None),
        })
    }

    pub fn settings(&self) -> &RemoteSettings {
        &self.settings
    }

    /// Phase D: the source of droplet certificates. Without one a `ws-cert` target cannot connect.
    pub fn set_certificate_issuer(&self, issuer: Arc<dyn CertificateIssuer>) {
        *self.issuer.lock().unwrap_or_else(|p| p.into_inner()) = Some(issuer);
    }

    pub fn targets_file(&self) -> Targets {
        Targets::in_home(&self.home)
    }

    pub(crate) fn known_hosts(&self) -> KnownHosts {
        KnownHosts::in_dir(self.home.join("ssh"))
    }

    pub(crate) fn block<F: Future>(&self, f: F) -> F::Output {
        self.rt.block_on(f)
    }

    fn saved(&self, id: &str) -> Answer<SavedTarget> {
        self.targets_file().get(id).map_err(|e| format!("internal: targets.json: {e}"))?.ok_or_else(|| format!("unknown-target: no server named '{id}'"))
    }

    /// The pool entry of a saved target: its pinned host key (never TOFU after Add server) and its login source.
    fn ensure_pooled(&self, t: &SavedTarget) -> Answer<()> {
        let mut pooled = self.pooled.lock().unwrap_or_else(|p| p.into_inner());
        if pooled.get(&t.id) == Some(&t.host_key_pin) {
            return Ok(());
        }
        let auth: Arc<dyn battalion_ssh::AuthSource> = match t.auth.as_str() {
            "ws-cert" => match self.issuer.lock().unwrap_or_else(|p| p.into_inner()).clone() {
                Some(issuer) => Arc::new(CertificateAuth { vault: self.vault.clone(), issuer }),
                None => return Err("not_available: WebServices servers are connected in a later version of BattalionOS".into()),
            },
            _ => Arc::new(VaultKeyAuth { vault: self.vault.clone() }),
        };
        let spec = PoolTarget {
            target: battalion_ssh::SshTarget { host: t.host.clone(), port: t.port, user: t.user.clone() },
            policy: HostKeyPolicy::Tofu { known_hosts: self.known_hosts(), confirm: Arc::new(Decided { accept: None, seen: Mutex::new(None) }) },
            auth,
        };
        self.block(self.pool.add_target(&t.id, spec));
        pooled.insert(t.id.clone(), t.host_key_pin.clone());
        Ok(())
    }

    /// Drop a target's connection (a failed call: the next call connects again).
    fn drop_connection(&self, id: &str) {
        self.block(self.pool.remove_target(id));
        self.pooled.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    }

    /// One `POST /v1/cmd` (or `GET /v1/hello`) to the manager of `t`, over the pool. Answers the result's `state`, or
    /// `"<code>: <message>"` from the manager's refusal.
    fn request(&self, t: &SavedTarget, req: Option<&CommandRequest>, timeout: Duration) -> Answer<Value> {
        self.ensure_pooled(t)?;
        let http = match req {
            None => HttpRequest::get("/v1/hello"),
            Some(r) => HttpRequest::post("/v1/cmd", "application/json", serde_json::to_vec(r).map_err(|e| format!("internal: {e}"))?),
        };
        let port = self.settings.manager_port;
        let res = self.block(async { tokio::time::timeout(timeout, self.pool.http(&t.id, "127.0.0.1", port, http)).await });
        let res = match res {
            Err(_) => {
                self.drop_connection(&t.id);
                return Err("unreachable: the server's manager did not answer in time".into());
            }
            Ok(Err(e)) => {
                self.drop_connection(&t.id);
                return Err(ssh_err(e));
            }
            Ok(Ok(r)) => r,
        };
        let body: Value = serde_json::from_slice(&res.body).map_err(|_| format!("upstream: the manager answered {} without a result", res.status))?;
        if body.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(body.get("state").cloned().unwrap_or(Value::Null))
        } else {
            let code = body.pointer("/error/code").and_then(Value::as_str).unwrap_or("upstream");
            let msg = body.pointer("/error/message").and_then(Value::as_str).unwrap_or("the manager refused the call");
            Err(format!("{code}: {msg}"))
        }
    }

    /// `hello` of a saved target.
    pub fn hello(&self, id: &str) -> Answer<Hello> {
        let t = self.saved(id)?;
        let v = self.request(&t, None, Duration::from_millis(self.settings.call_timeout_ms))?;
        serde_json::from_value(v).map_err(|_| "upstream: the manager's hello did not read".into())
    }

    fn services_public(&self) -> Answer<String> {
        self.vault.services_signer().public_line().map_err(|e| format!("locked: the BattalionOS keystore has no services key yet ({e})"))
    }

    /// A session token for `t`: the cached one, else a new one from a signed challenge.
    fn session(&self, t: &SavedTarget) -> Answer<String> {
        if let Some(s) = self.sessions.lock().unwrap_or_else(|p| p.into_inner()).get(&t.id) {
            if s.expires_at > now_ms() + self.settings.session_margin_ms {
                return Ok(s.token.clone());
            }
        }
        let (at, nonce) = (now_ms(), random_hex(16));
        let signature = self
            .vault
            .services_signer()
            .sign_session(&t.manager_instance_id, &t.device_id, at, &nonce)
            .map_err(|e| format!("locked: unlock the BattalionOS keystore first ({e})"))?;
        let args = serde_json::to_value(SessionArgs { device_id: t.device_id.clone(), at, nonce, signature }).map_err(|e| format!("internal: {e}"))?;
        let req = CommandRequest { op: "session".into(), subject: String::new(), args, plan_sha256: None, proof: Proof::None };
        let s: SessionAnswer = serde_json::from_value(self.request(t, Some(&req), Duration::from_millis(self.settings.call_timeout_ms))?).map_err(|_| "upstream: the session answer did not read".to_string())?;
        let token = s.token.clone();
        self.sessions.lock().unwrap_or_else(|p| p.into_inner()).insert(t.id.clone(), Session { token: s.token, expires_at: s.expires_at });
        Ok(token)
    }

    /// A session-level call (`services.list`, `plan`, `logs`, `status`, `start`...) on server `id`.
    pub fn call(&self, id: &str, op: &str, subject: &str, args: Value) -> Answer<Value> {
        let t = self.saved(id)?;
        let token = self.session(&t)?;
        let req = CommandRequest { op: op.into(), subject: subject.into(), args, plan_sha256: None, proof: Proof::Session { token } };
        let r = self.request(&t, Some(&req), Duration::from_millis(self.settings.call_timeout_ms));
        if r.as_ref().is_err_and(|e| e.starts_with("no-session")) {
            // The manager restarted (sessions live in memory only): one new session, once.
            self.sessions.lock().unwrap_or_else(|p| p.into_inner()).remove(&t.id);
            let token = self.session(&t)?;
            let req = CommandRequest { proof: Proof::Session { token }, ..req };
            return self.request(&t, Some(&req), Duration::from_millis(self.settings.call_timeout_ms));
        }
        r
    }

    /// `plan` on server `id`: `{plan, planSha256}`.
    pub fn plan(&self, id: &str, subject: &str, args: Value) -> Answer<Value> {
        self.call(id, "plan", subject, args)
    }

    /// A signed write (`install`, `remove`) on server `id`: the vault signs the plan hash the person was shown.
    pub fn apply(&self, id: &str, op: &str, subject: &str, args: Value, plan_sha256: &str) -> Answer<Value> {
        let t = self.saved(id)?;
        let (rid, at, nonce) = (random_hex(16), now_ms(), random_hex(16));
        let mut req = CommandRequest {
            op: op.into(),
            subject: subject.into(),
            args,
            plan_sha256: Some(plan_sha256.into()),
            proof: Proof::Signed { device_id: t.device_id.clone(), rid: rid.clone(), at, nonce: nonce.clone(), signature: String::new() },
        };
        let fields = SignedFields::from_request(&t.manager_instance_id, &req).map_err(|r| format!("{}: {}", r.code(), r.message()))?;
        let signature = self.vault.services_signer().sign_command(&fields).map_err(|e| format!("locked: unlock the BattalionOS keystore first ({e})"))?;
        req.proof = Proof::Signed { device_id: t.device_id.clone(), rid, at, nonce, signature };
        self.request(&t, Some(&req), Duration::from_millis(self.settings.apply_timeout_ms))
    }

    /// Each saved server, with whether its manager answers now (`reachable`), its version and pairing.
    pub fn targets(&self) -> Vec<Value> {
        let saved = self.targets_file().all().unwrap_or_default();
        let mut out = Vec::new();
        for t in saved {
            let mut v = json!({
                "id": t.id, "label": t.label, "kind": t.kind, "reachable": false,
                "server": {"host": t.host, "port": t.port, "user": t.user, "hostKeyFingerprint": t.host_key_pin, "pairing": "unpaired"},
            });
            if t.kind == "droplet" && self.issuer.lock().unwrap_or_else(|p| p.into_inner()).is_none() {
                v["comingSoon"] = json!(true);
                v["reason"] = json!("WebServices servers are connected in a later version of BattalionOS.");
                out.push(v);
                continue;
            }
            match self.request(&t, None, Duration::from_millis(self.settings.status_connect_ms)) {
                Ok(h) => {
                    let paired = h.get("pairing").and_then(Value::as_str) == Some("paired") && h.get("instanceId").and_then(Value::as_str) == Some(t.manager_instance_id.as_str());
                    v["reachable"] = json!(true);
                    v["server"]["managerVersion"] = h.get("version").cloned().unwrap_or(Value::Null);
                    v["server"]["pairing"] = json!(if paired { "paired" } else { "unpaired" });
                    v["server"]["lastSeen"] = json!(now_ms());
                    if paired {
                        v["server"]["role"] = json!("admin");
                    } else {
                        v["reason"] = json!("The manager on this server does not know this device.");
                    }
                }
                Err(e) => {
                    v["reason"] = json!(e.split_once(": ").map(|(_, s)| s).unwrap_or(&e).to_string());
                }
            }
            out.push(v);
        }
        out
    }

    /// Forget a server: its entry, its pool connection and its session. Its `known_hosts` line stays unless asked.
    pub fn forget(&self, id: &str, forget_host_key: bool) -> Answer<bool> {
        let t = self.targets_file().get(id).map_err(|e| format!("internal: {e}"))?;
        self.drop_connection(id);
        self.sessions.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
        if let (Some(t), true) = (&t, forget_host_key) {
            self.known_hosts().forget(&t.host, t.port).map_err(|e| format!("internal: known_hosts: {e}"))?;
        }
        self.targets_file().remove(id).map_err(|e| format!("internal: {e}"))
    }

    pub(crate) fn connect_options(&self, timeout_ms: u64) -> ConnectOptions {
        ConnectOptions { connect_timeout: Duration::from_millis(timeout_ms), ..self.settings.pool.connect.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_default_and_read() {
        let d = RemoteSettings::default();
        assert_eq!(d.manager_port, 18995);
        let m = json!({"managerPort": 19000, "tunnelIdleMs": 5, "managerHelloWaitMs": 7});
        let s = RemoteSettings::from_section(m.as_object().unwrap());
        assert_eq!((s.manager_port, s.pool.idle, s.hello_wait_ms), (19000, Duration::from_millis(1_000), 7));
        // CM-BKP-1: a signed write (a transaction with a snapshot) gets more time than a read.
        assert!(d.apply_timeout_ms > d.call_timeout_ms);
        let s = RemoteSettings::from_section(json!({"applyTimeoutMs": 5}).as_object().unwrap());
        assert_eq!((s.apply_timeout_ms, s.call_timeout_ms), (1_000, d.call_timeout_ms));
    }

    #[test]
    fn device_id_follows_the_managers_rule() {
        let line = "RWQBAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fICEiIyQlJico";
        let id = device_id_for(line);
        assert!(id.starts_with("dev-") && id.len() == 20, "{id}");
        assert_eq!(id, device_id_for(&format!("  {line}\n")));
    }

    #[test]
    fn a_changed_host_key_reads_as_a_hard_stop() {
        let e = ssh_err(SshError::HostKeyChanged { host: "h".into(), port: 22, fingerprint: "SHA256:x".into(), known_hosts_line: Some(1) });
        assert!(e.starts_with("host-key-changed:") && e.contains("will not connect"), "{e}");
    }
}
