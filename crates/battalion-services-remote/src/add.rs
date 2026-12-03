// SPDX-License-Identifier: MPL-2.0
//! "Add server" (CLOUD-MANAGER.md 5.1 and 5.3), in the Services app's four calls:
//!
//! 1. [`Remote::probe`] `{host, port, user}`: connect and read the host key. Nothing is trusted or sent: the key is
//!    checked against a throwaway `known_hosts`, so the real one is untouched. Answers the fingerprint to confirm and
//!    this device's SSH public line (for the server's `authorized_keys`).
//! 2. [`Remote::trust`] `{probeId, fingerprint}`: the person confirmed. Connect again under TOFU on `<home>/ssh/
//!    known_hosts`, accepting exactly that fingerprint (a key already pinned differently is a hard stop), log in with the
//!    vault's SSH key, run the checks: OS, arch, memory, free disk, `docker version`, Docker access, TCP forwarding, and
//!    whether a manager already runs.
//! 3. [`Remote::install`] `{probeId, name}`: put the manager image on the server (`docker save` here, `docker load`
//!    there), run it in the exact run shape with this device's services key as `--admin-key`, then `hello` over a
//!    `direct-tcpip` channel must show `paired` for that manager and a session signed by this device must open. Saves the
//!    server in `targets.json`.
//! 4. [`Remote::pair`] `{probeId, name, code}`: a manager already runs unpaired (a manual install): pair with the
//!    one-time code from its log (design 4.2 B).

use crate::{device_id_for, now_ms, random_hex, ssh_err, Answer, Decided, Remote, SavedTarget};
use battalion_services_api::command::{CommandRequest, Hello, PairArgs, PairingState, Proof};
use battalion_ssh::{HostKeyPolicy, KnownHosts, SshAuth, SshConnection, SshError, SshTarget};
use serde::Serialize;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The manager container's fixed name (design 5.3).
pub const MANAGER_CONTAINER: &str = "battalion-cloud-manager";
/// The manager's state volume (design 3.2).
pub const MANAGER_VOLUME: &str = "battalion-manager-state";

/// A first connect waiting for the person's answer (held in memory until the server is added).
#[derive(Debug, Clone)]
pub(crate) struct Probe {
    target: SshTarget,
    fingerprint: String,
    /// Set by `trust`: the host key is pinned and the login worked.
    trusted: bool,
}

/// `os_services_server_probe`'s answer (the app's `ServerProbe`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeAnswer {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub probe_id: String,
    pub host_key: HostKey,
    pub device_ssh_key: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostKey {
    pub alg: String,
    pub fingerprint: String,
}

/// What the check found (the app's `ServerCheck`), plus the raw facts behind it.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCheck {
    pub os: String,
    pub arch: String,
    pub memory_mb: u64,
    pub disk_free_gb: f64,
    /// `docker version` of the server engine; `None` when Docker is missing or not usable.
    pub docker: Option<String>,
    pub docker_access: bool,
    pub forwarding: bool,
    /// `none`, `unpaired` (a manager runs, waiting for its code) or `paired` (a manager runs that knows a device).
    pub manager: String,
    /// Problems that stop the install, one sentence each.
    pub problems: Vec<String>,
}

/// `os_services_server_install` / `_pair`'s answer (the app's `ServerAdded`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerAdded {
    pub target: Value,
    pub admin: Admin,
    pub set_version: u64,
    pub via: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Admin {
    pub device_id: String,
    pub name: String,
    pub fingerprint: String,
}

/// Where the manager image comes from: its content id and the tar `docker load` reads.
pub trait ImageSource: Send + Sync {
    /// `(image id "sha256:...", docker save tar)`.
    fn image(&self, max_bytes: usize) -> Answer<(String, Vec<u8>)>;
}

/// CM-E2E-1: a signed registry image, `<repository>@sha256:<hex>` with the cosign public key it must be signed with
/// (the image pipeline's `cosign.pub`). The signature is checked with the engine's verifier (`battalion-cosign`) BEFORE
/// anything is pulled; then this PC's Docker pulls the digest (Docker checks the content against it) and the image goes
/// to the server as a `docker save` tar like [`LocalDockerImage`]. Nothing unsigned reaches the server.
pub struct SignedRegistryImage {
    pub repository: String,
    pub digest: String,
    pub cosign_key_pem: String,
}

impl SignedRegistryImage {
    /// `services.managerImage` = `<repository>@sha256:<hex>` and its key; `None` when the reference is not digest-pinned.
    pub fn parse(reference: &str, cosign_key_pem: &str) -> Option<SignedRegistryImage> {
        let (repository, digest) = reference.trim().split_once('@')?;
        let hex = digest.strip_prefix("sha256:")?;
        (!repository.is_empty() && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| SignedRegistryImage { repository: repository.into(), digest: digest.into(), cosign_key_pem: cosign_key_pem.into() })
    }
}

impl ImageSource for SignedRegistryImage {
    fn image(&self, max_bytes: usize) -> Answer<(String, Vec<u8>)> {
        use battalion_services::executor::SignatureVerifier as _;
        use battalion_services_api::ContainerRuntime as _;
        let image = battalion_services_api::runtime::ImageRef { repository: self.repository.clone(), digest: self.digest.clone() };
        battalion_services::cosign::CosignVerifier
            .verify(&image, &self.cosign_key_pem)
            .map_err(|_| format!("image-signature: the manager image {}@{} is not signed by the expected key", self.repository, self.digest))?;
        let rt = battalion_docker::DockerRuntime::connect_local().map_err(|e| format!("runtime-down: Docker on this PC does not answer ({e})"))?;
        rt.pull(&image, None).map_err(|e| format!("upstream: cannot pull the manager image ({e})"))?;
        let pinned = format!("{}@{}", self.repository, self.digest);
        let id = rt.image_id(&pinned).map_err(|_| format!("internal: the manager image '{pinned}' is not on this PC after the pull"))?;
        let tar = rt.save_image(&id, max_bytes).map_err(|e| format!("internal: cannot read the manager image ({e})"))?;
        Ok((id, tar))
    }
}

/// An image in this PC's Docker (Docker Desktop): the manager image built locally (no registry until phase C).
pub struct LocalDockerImage {
    pub reference: String,
}

impl ImageSource for LocalDockerImage {
    fn image(&self, max_bytes: usize) -> Answer<(String, Vec<u8>)> {
        let rt = battalion_docker::DockerRuntime::connect_local().map_err(|e| format!("runtime-down: Docker on this PC does not answer ({e})"))?;
        let id = rt.image_id(&self.reference).map_err(|_| format!("not_available: the manager image '{}' is not on this PC", self.reference))?;
        let tar = rt.save_image(&id, max_bytes).map_err(|e| format!("internal: cannot read the manager image ({e})"))?;
        Ok((id, tar))
    }
}

/// A shell word: single-quoted, with `'` written as `'\''`.
pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A device name the manager accepts and a shell line can carry: 1 to 64 characters, no control characters.
fn valid_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && n.chars().count() <= 64 && !n.chars().any(char::is_control)
}

/// The run command of design 5.3, in the B2 run shape (host network, the manager binds loopback itself).
pub fn run_command(image_id: &str, admin_key: &str, admin_name: &str) -> String {
    format!(
        "docker run -d --name {MANAGER_CONTAINER} --restart unless-stopped --network host -v /var/run/docker.sock:/var/run/docker.sock -v {MANAGER_VOLUME}:/state {} serve --admin-key {} --admin-name {}",
        sh_quote(image_id),
        sh_quote(admin_key.trim()),
        sh_quote(admin_name.trim())
    )
}

/// The check script: one line per fact, `key=value`.
const CHECK_SCRIPT: &str = r#"
. /etc/os-release 2>/dev/null; echo "os=${PRETTY_NAME:-$(uname -s)}"
echo "arch=$(uname -m)"
echo "memKb=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo 2>/dev/null)"
d=/var/lib/docker; [ -d "$d" ] || d=/
echo "diskKb=$(df -Pk "$d" 2>/dev/null | awk 'NR==2 {print $4}')"
if command -v docker >/dev/null 2>&1; then
  echo "dockerCli=1"
  v=$(docker version --format '{{.Server.Version}}' 2>/dev/null) && echo "docker=$v" || echo "dockerDenied=1"
  docker inspect -f '{{.State.Running}}' battalion-cloud-manager >/dev/null 2>&1 && echo "manager=1"
fi
"#;

fn fact<'a>(out: &'a str, key: &str) -> Option<&'a str> {
    out.lines().find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('='))).map(str::trim).filter(|v| !v.is_empty())
}

/// Read the check script's answer.
pub(crate) fn read_check(out: &str) -> ServerCheck {
    let mut c = ServerCheck {
        os: fact(out, "os").unwrap_or("unknown").to_string(),
        arch: fact(out, "arch").unwrap_or("unknown").to_string(),
        memory_mb: fact(out, "memKb").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) / 1024,
        disk_free_gb: (fact(out, "diskKb").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) / (1024.0 * 1024.0) * 10.0).round() / 10.0,
        docker: fact(out, "docker").map(str::to_string),
        docker_access: fact(out, "docker").is_some(),
        manager: if fact(out, "manager").is_some() { "unpaired".into() } else { "none".into() },
        ..ServerCheck::default()
    };
    if fact(out, "dockerCli").is_none() {
        c.problems.push("Docker is not installed on this server.".into());
    } else if !c.docker_access {
        c.problems.push("The login user may not use Docker: add it to the docker group.".into());
    }
    c
}

impl Remote {
    fn probe_entry(&self, probe_id: &str) -> Answer<Probe> {
        self.probes.lock().unwrap_or_else(|p| p.into_inner()).get(probe_id).cloned().ok_or_else(|| "bad_args: that server check has ended; start Add server again".into())
    }

    /// Key login to `target` under `policy`, with the vault's SSH key.
    fn login(&self, target: &SshTarget, policy: HostKeyPolicy) -> Result<SshConnection, SshError> {
        let signer = crate::auth::vault_ssh_signer(&self.vault)?;
        let opts = self.connect_options(self.settings.pool.connect.connect_timeout.as_millis() as u64);
        self.block(SshConnection::connect(target, &SshAuth::Key(signer), policy, &opts))
    }

    /// Login to a probe the person confirmed: TOFU on the real `known_hosts`, accepting only the confirmed key.
    fn login_trusted(&self, p: &Probe) -> Answer<SshConnection> {
        let confirm = Arc::new(Decided { accept: Some(p.fingerprint.clone()), seen: Mutex::new(None) });
        self.login(&p.target, HostKeyPolicy::Tofu { known_hosts: self.known_hosts(), confirm }).map_err(ssh_err)
    }

    /// Step 1: the host key of `host:port`, for the person to confirm. Nothing is trusted, nothing is sent.
    pub fn probe(&self, host: &str, port: u16, user: &str) -> Answer<ProbeAnswer> {
        let (host, user) = (host.trim(), user.trim());
        if host.is_empty() || user.is_empty() || port == 0 {
            return Err("bad_args: give the server's address, port and login user".into());
        }
        let device_ssh_key = self.vault.status().ssh_public.ok_or("locked: create the BattalionOS keystore first; it holds this device's SSH key")?;
        let target = SshTarget { host: host.into(), port, user: user.into() };
        // A throwaway known_hosts: an unknown key reaches the prompt, which records it and declines.
        let scratch = std::env::temp_dir().join(format!("bos-probe-{}", random_hex(8)));
        let decided = Arc::new(Decided { accept: None, seen: Mutex::new(None) });
        let policy = HostKeyPolicy::Tofu { known_hosts: KnownHosts::in_dir(&scratch), confirm: decided.clone() };
        let r = self.login(&target, policy);
        let _ = std::fs::remove_dir_all(&scratch);
        let seen = decided.seen.lock().unwrap_or_else(|p| p.into_inner()).take();
        let Some(prompt) = seen else {
            return Err(match r {
                Err(e) => ssh_err(e),
                Ok(_) => "internal: the server's host key was not seen".into(),
            });
        };
        let probe_id = random_hex(12);
        self.probes.lock().unwrap_or_else(|p| p.into_inner()).insert(probe_id.clone(), Probe { target, fingerprint: prompt.fingerprint.clone(), trusted: false });
        Ok(ProbeAnswer {
            host: host.into(),
            port,
            user: user.into(),
            probe_id,
            host_key: HostKey { alg: prompt.algorithm, fingerprint: prompt.fingerprint },
            device_ssh_key,
        })
    }

    /// Step 2: the person confirmed `fingerprint`: pin it, log in, check the server.
    pub fn trust(&self, probe_id: &str, fingerprint: &str) -> Answer<ServerCheck> {
        let mut p = self.probe_entry(probe_id)?;
        if fingerprint.trim() != p.fingerprint {
            return Err("bad_args: that is not the fingerprint the server showed".into());
        }
        let conn = self.login_trusted(&p)?;
        let check = self.check(&conn);
        self.block(conn.disconnect());
        let check = check?;
        p.trusted = true;
        self.probes.lock().unwrap_or_else(|p| p.into_inner()).insert(probe_id.into(), p);
        Ok(check)
    }

    /// The checks of 5.3 step 1 on a logged-in connection.
    fn check(&self, conn: &SshConnection) -> Answer<ServerCheck> {
        let out = self.block(conn.exec(CHECK_SCRIPT, &self.settings.exec)).map_err(ssh_err)?;
        let mut c = read_check(&out.stdout_text());
        // TCP forwarding: a direct-tcpip channel to the server's own sshd (always listening).
        let mut ports = vec![conn.target().port];
        if conn.target().port != 22 {
            ports.push(22);
        }
        // The channel is opened and dropped inside the runtime (its stream needs the reactor).
        c.forwarding = ports.iter().any(|port| self.block(async { conn.open_direct_tcpip("127.0.0.1", *port).await.is_ok() }));
        if !c.forwarding {
            c.problems.push("sshd refuses TCP forwarding (AllowTcpForwarding): BattalionOS reaches the manager through it.".into());
        }
        if c.manager != "none" && c.docker_access && c.forwarding {
            if let Ok(h) = self.hello_on(conn) {
                c.manager = if h.pairing == PairingState::Paired { "paired".into() } else { "unpaired".into() };
            }
        }
        Ok(c)
    }

    /// `hello` over a direct-tcpip channel of `conn`.
    fn hello_on(&self, conn: &SshConnection) -> Answer<Hello> {
        let res = self
            .block(async { tokio::time::timeout(Duration::from_millis(self.settings.call_timeout_ms), conn.http("127.0.0.1", self.settings.manager_port, battalion_ssh::HttpRequest::get("/v1/hello"))).await })
            .map_err(|_| "unreachable: the manager did not answer in time".to_string())?
            .map_err(ssh_err)?;
        let v: Value = serde_json::from_slice(&res.body).map_err(|_| "upstream: the manager's hello did not read".to_string())?;
        serde_json::from_value(v.get("state").cloned().unwrap_or(Value::Null)).map_err(|_| "upstream: the manager's hello did not read".into())
    }

    /// `hello` until it answers or `hello_wait_ms` passes (the manager is starting).
    fn wait_hello(&self, conn: &SshConnection) -> Answer<Hello> {
        let until = Instant::now() + Duration::from_millis(self.settings.hello_wait_ms);
        loop {
            match self.hello_on(conn) {
                Ok(h) => return Ok(h),
                Err(e) if Instant::now() >= until => return Err(format!("install-failed: the manager did not answer after it started ({e})")),
                Err(_) => self.block(tokio::time::sleep(Duration::from_millis(500))),
            }
        }
    }

    /// Step 3: install the manager pinned to this device, verify, save the server.
    pub fn install(&self, probe_id: &str, name: &str, image: &dyn ImageSource) -> Answer<ServerAdded> {
        let p = self.probe_entry(probe_id)?;
        if !p.trusted {
            return Err("bad_args: confirm the server's host key first".into());
        }
        if !valid_name(name) {
            return Err("bad_args: give this device a name of 1 to 64 characters".into());
        }
        let admin_key = self.services_public()?;
        let conn = self.login_trusted(&p)?;
        let r = self.install_on(&conn, &p, name, &admin_key, image);
        self.block(conn.disconnect());
        r
    }

    fn install_on(&self, conn: &SshConnection, p: &Probe, name: &str, admin_key: &str, image: &dyn ImageSource) -> Answer<ServerAdded> {
        let check = self.check(conn)?;
        if let Some(problem) = check.problems.first() {
            return Err(format!("check-failed: {problem}"));
        }
        if check.manager != "none" {
            return Err("manager-exists: a manager already runs on this server; pair with the code from its log instead".into());
        }
        let (image_id, tar) = image.image(self.settings.image_max_bytes)?;
        let load = battalion_ssh::ExecLimits { timeout: Duration::from_millis(self.settings.load_timeout_ms), ..self.settings.exec.clone() };
        let out = self.block(conn.exec_with_stdin("docker load", Some(std::io::Cursor::new(tar)), &load)).map_err(ssh_err)?;
        if !out.ok() {
            return Err(format!("install-failed: docker load failed on the server ({})", out.stderr_text()));
        }
        // The loaded image must be the exact content this PC holds.
        let got = self.block(conn.exec(&format!("docker image inspect --format '{{{{.Id}}}}' {}", crate::add::sh_quote(&image_id)), &self.settings.exec)).map_err(ssh_err)?;
        if got.stdout_text() != image_id {
            return Err("install-failed: the server does not hold the manager image that was sent".into());
        }
        let out = self.block(conn.exec(&run_command(&image_id, admin_key, name), &self.settings.exec)).map_err(ssh_err)?;
        if !out.ok() {
            return Err(format!("install-failed: docker run failed on the server ({})", out.stderr_text()));
        }
        let hello = self.wait_hello(conn)?;
        if hello.pairing != PairingState::Paired {
            return Err("install-failed: the manager started but is not paired with this device".into());
        }
        self.finish(p, name, admin_key, hello, "install")
    }

    /// Step 3 (other path): a manager runs unpaired; pair with its one-time code.
    pub fn pair(&self, probe_id: &str, name: &str, code: &str) -> Answer<ServerAdded> {
        let p = self.probe_entry(probe_id)?;
        if !p.trusted {
            return Err("bad_args: confirm the server's host key first".into());
        }
        if !valid_name(name) {
            return Err("bad_args: give this device a name of 1 to 64 characters".into());
        }
        let key = self.services_public()?;
        let conn = self.login_trusted(&p)?;
        let r = (|| {
            let hello = self.hello_on(&conn)?;
            if hello.pairing == PairingState::Paired {
                return Err("already-paired: this manager already has its first device; ask its admin to add this one".into());
            }
            let device_id = device_id_for(&key);
            let (at, nonce) = (now_ms(), random_hex(16));
            let code = code.trim().to_uppercase();
            let signature = self.vault.services_signer().sign_pair(&hello.instance_id, &code, &device_id, at, &nonce).map_err(|e| format!("locked: unlock the BattalionOS keystore first ({e})"))?;
            let args = serde_json::to_value(PairArgs { code, device_id, name: name.trim().into(), key: key.clone(), at, nonce, signature }).map_err(|e| format!("internal: {e}"))?;
            let req = CommandRequest { op: "pair".into(), subject: String::new(), args, plan_sha256: None, proof: Proof::None };
            let body = serde_json::to_vec(&req).map_err(|e| format!("internal: {e}"))?;
            let res = self.block(conn.http("127.0.0.1", self.settings.manager_port, battalion_ssh::HttpRequest::post("/v1/cmd", "application/json", body))).map_err(ssh_err)?;
            let v: Value = serde_json::from_slice(&res.body).map_err(|_| "upstream: the pair answer did not read".to_string())?;
            if v.get("ok").and_then(Value::as_bool) != Some(true) {
                let code = v.pointer("/error/code").and_then(Value::as_str).unwrap_or("upstream");
                let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("the manager refused to pair");
                return Err(format!("{code}: {msg}"));
            }
            let hello = self.hello_on(&conn)?;
            self.finish(&p, name, &key, hello, "code")
        })();
        self.block(conn.disconnect());
        r
    }

    /// Save the server, then prove the tunnel path end to end: `hello` through the pool shows `paired` for this
    /// manager and a session signed by this device opens.
    fn finish(&self, p: &Probe, name: &str, admin_key: &str, hello: Hello, via: &str) -> Answer<ServerAdded> {
        let device_id = device_id_for(admin_key);
        let id = format!("srv-{}", hello.instance_id.chars().filter(|c| c.is_ascii_hexdigit()).take(12).collect::<String>());
        let saved = SavedTarget {
            id: id.clone(),
            label: p.target.host.clone(),
            kind: "ssh".into(),
            host: p.target.host.clone(),
            port: p.target.port,
            user: p.target.user.clone(),
            auth: "key".into(),
            ssh_key_ref: "ssh-device".into(),
            host_key_pin: p.fingerprint.clone(),
            manager_instance_id: hello.instance_id.clone(),
            device_id: device_id.clone(),
        };
        self.targets_file().put(&saved).map_err(|e| format!("internal: targets.json: {e}"))?;
        let check = (|| {
            let h = self.hello(&id)?;
            if h.pairing != PairingState::Paired || h.instance_id != hello.instance_id {
                return Err("install-failed: the manager is not paired with this device".to_string());
            }
            self.session(&saved).map(|_| h)
        })();
        let h = match check {
            Ok(h) => h,
            Err(e) => {
                let _ = self.targets_file().remove(&id);
                return Err(e);
            }
        };
        self.probes.lock().unwrap_or_else(|p| p.into_inner()).retain(|_, q| q.target != p.target);
        let target = self.targets().into_iter().find(|t| t["id"] == id).unwrap_or(Value::Null);
        Ok(ServerAdded {
            target,
            admin: Admin { device_id, name: name.trim().into(), fingerprint: battalion_services_auth::devices::key_fingerprint(admin_key.trim()) },
            set_version: h.device_set_version,
            via: via.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_keeps_every_word_one_word() {
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        let cmd = run_command("sha256:abc", "RWQ key", "Tony's PC; rm -rf /");
        assert!(cmd.starts_with("docker run -d --name battalion-cloud-manager --restart unless-stopped --network host -v /var/run/docker.sock:/var/run/docker.sock -v battalion-manager-state:/state 'sha256:abc' serve"), "{cmd}");
        assert!(cmd.ends_with(r"--admin-key 'RWQ key' --admin-name 'Tony'\''s PC; rm -rf /'"), "{cmd}");
        assert!(!valid_name("") && !valid_name("a\nb") && valid_name("My PC"));
    }

    #[test]
    fn check_reads_the_facts_and_names_the_problems() {
        let c = read_check("os=Debian GNU/Linux 12 (bookworm)\narch=x86_64\nmemKb=2048000\ndiskKb=10485760\ndockerCli=1\ndocker=29.1.3\n");
        assert_eq!((c.os.as_str(), c.arch.as_str(), c.memory_mb, c.disk_free_gb), ("Debian GNU/Linux 12 (bookworm)", "x86_64", 2000, 10.0));
        assert_eq!((c.docker.as_deref(), c.docker_access, c.manager.as_str()), (Some("29.1.3"), true, "none"));
        assert!(c.problems.is_empty());
        let c = read_check("os=X\ndockerCli=1\ndockerDenied=1\nmanager=1\n");
        assert!(!c.docker_access && c.problems[0].contains("docker group"));
        let c = read_check("os=X\n");
        assert!(c.problems[0].contains("not installed"));
    }
}
