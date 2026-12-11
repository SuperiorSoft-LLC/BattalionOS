// SPDX-License-Identifier: MPL-2.0
//! SIM-SERVER-3: a website on a FRESH simulated server, reached only through the OS's `ssh.tunnel_open` (never a real
//! server; loopback only). The sim is the Services repo's `scripts/test-server/fresh` image (`bos-sim-server:fresh`, built
//! there). Opt-in, Docker Desktop:
//!
//! ```text
//! BOS_SIM_FRESH_IT=1 BOS_SIM_INSTALL_DOCKER=<services repo>/crates/battalion-services-remote/src/install-docker.sh //!   cargo test -j 2 -p battalion-desktop --test ssh_tunnel_sim -- --nocapture --test-threads 1
//! ```
//!
//! 1. The app's own SSH key (`ssh.key`, in the OS keystore) is trusted by the sim's root; the host key is pinned.
//! 2. Docker and a test site are installed on the sim through `ssh.exec`: Docker by the Services app's own "Install Docker"
//!    script (Docker's official repository, its signing key checked against the published fingerprint), sent on stdin; the
//!    site is busybox httpd published on the SIM's 127.0.0.1 only, so nothing but a tunnel reaches it.
//! 3. `ssh.tunnel_open` to the site's port answers 200 with the page on this PC's 127.0.0.1; another app can neither see
//!    nor close the tunnel.
//! 4. `ssh.tunnel_close`: the local port is gone and the tunnel is no longer listed.
//!
//! The container and its volume are `bos-sim-it-<random>`, removed by name at the end (also on failure; `BOS_SIM_KEEP=1`
//! keeps a failed one).

use battalion_desktop::ssh_caps::{SshCap, SshCapSettings};
use battalion_host::caps::{Caller, Capability};
use battalion_host::keyvault::{KeyVault, VaultSettings};
use battalion_host::Paths;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SITE: &str = "bos-sim-site";
const BUSYBOX: &str = "busybox:1.36";

fn enabled() -> bool {
    std::env::var("BOS_SIM_FRESH_IT").map(|v| v == "1").unwrap_or(false)
}

fn image() -> String {
    std::env::var("BOS_SIM_FRESH_IMAGE").unwrap_or_else(|_| "bos-sim-server:fresh".into())
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker CLI");
    assert!(out.status.success(), "docker {:?}: {}", &args[..args.len().min(3)], String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn docker_ok(args: &[&str]) -> bool {
    Command::new("docker").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

fn rand_hex() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() ^ std::process::id().rotate_left(16);
    format!("{n:08x}")
}

struct Sim {
    name: String,
    port: u16,
}

impl Drop for Sim {
    fn drop(&mut self) {
        assert!(self.name.starts_with("bos-sim-it-"));
        if std::thread::panicking() && std::env::var("BOS_SIM_KEEP").is_ok_and(|v| v == "1") {
            eprintln!("kept {} for inspection", self.name);
            return;
        }
        docker_ok(&["rm", "-f", &self.name]);
        docker_ok(&["volume", "rm", &format!("{}-docker", self.name)]);
    }
}

impl Sim {
    fn start() -> Sim {
        let name = format!("bos-sim-it-{}", rand_hex());
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let s = Sim { name: name.clone(), port };
        let (vol, publish) = (format!("{name}-docker:/var/lib/docker"), format!("127.0.0.1:{port}:22"));
        docker(&["run", "-d", "--name", &name, "--privileged", "--memory", "2g", "--ulimit", "nofile=1024:1048576", "-p", &publish, "-v", &vol, &image()]);
        let until = Instant::now() + Duration::from_secs(120);
        loop {
            let banner = TcpStream::connect(("127.0.0.1", port)).ok().and_then(|mut c| {
                c.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
                let mut b = [0u8; 4];
                c.read_exact(&mut b).ok().map(|_| b)
            });
            if banner == Some(*b"SSH-") {
                return s;
            }
            assert!(Instant::now() < until, "{name} did not start");
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

fn b64(s: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}

/// `GET /` on this PC's `127.0.0.1:port`: the status line and the body.
fn get(port: u16) -> std::io::Result<String> {
    let mut c = TcpStream::connect(("127.0.0.1", port))?;
    c.set_read_timeout(Some(Duration::from_secs(10)))?;
    c.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut out = String::new();
    c.read_to_string(&mut out)?;
    Ok(out)
}

#[test]
fn a_website_on_a_fresh_box_through_the_ssh_tunnel() {
    if !enabled() {
        eprintln!("skipped: set BOS_SIM_FRESH_IT=1 (Docker Desktop) to run");
        return;
    }
    assert!(docker_ok(&["image", "inspect", &image()]), "build {} from the Services repo (scripts/test-server/fresh) first", image());
    let installer = std::path::PathBuf::from(std::env::var("BOS_SIM_INSTALL_DOCKER").expect("set BOS_SIM_INSTALL_DOCKER to the Services repo's install-docker.sh"));
    assert!(installer.is_file(), "{}", installer.display());
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path());
    let vault = KeyVault::open_with(&paths, &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
    vault.create("sim-server-3 tunnel passphrase").unwrap();
    let cap = SshCap::new(paths, vault, SshCapSettings::default());
    let app = Caller { id: "services".into(), permissions: vec!["ssh".into()], user: battalion_host::UserId::owner() };
    let call = |cmd: &str, args: Value| cap.call(&app, cmd, &args).unwrap_or_else(|e| panic!("{cmd}: {e}"));

    // ---------------------------------------------------------------- 1. the app's key, the pinned host key
    let sim = Sim::start();
    let public = call("ssh.key", Value::Null)["public"].as_str().unwrap().to_string();
    let mut c = Command::new("docker").args(["exec", "-i", &sim.name, "sh", "-c", "cat >> /root/.ssh/authorized_keys"]).stdin(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(format!("{public}\n").as_bytes()).unwrap();
    assert!(c.wait().unwrap().success());
    let host_key = docker(&["exec", &sim.name, "sh", "-c", "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub | awk '{print $2}'"]);
    assert!(host_key.starts_with("SHA256:"), "{host_key}");
    let target = json!({"host": "127.0.0.1", "port": sim.port, "user": "root", "hostKey": host_key});
    let exec_in = |command: &str, stdin: Option<&[u8]>, timeout_ms: u64| {
        let mut a = target.clone();
        a["command"] = json!(command);
        if let Some(bytes) = stdin {
            use base64::Engine;
            a["stdin"] = json!(base64::engine::general_purpose::STANDARD.encode(bytes));
        }
        a["timeoutMs"] = json!(timeout_ms);
        let v = call("ssh.exec", a);
        (v["status"].as_i64().unwrap_or(-1), String::from_utf8_lossy(&b64(v["stdout"].as_str().unwrap())).to_string(), String::from_utf8_lossy(&b64(v["stderr"].as_str().unwrap())).to_string())
    };
    let exec = |command: &str, timeout_ms: u64| exec_in(command, None, timeout_ms);
    let (st, out, _) = exec("id -un", 30_000);
    assert_eq!((st, out.trim()), (0, "root"));
    println!("PASS 1 ssh.exec with the app's own key, host key pinned ({host_key})");

    // ---------------------------------------------------------------- 2. Docker and a test site on the sim
    let t0 = Instant::now();
    let (st, out, err) = exec_in("sh -s", Some(std::fs::read_to_string(&installer).unwrap().replace('\r', "").as_bytes()), 600_000);
    assert_eq!(st, 0, "Install Docker: {}
{err}", out.lines().rev().take(5).collect::<Vec<_>>().join(" | "));
    assert!(out.contains("== the key's fingerprint is Docker's published one"), "{out}");
    let (_, version, _) = exec("docker version --format '{{.Server.Version}}'", 30_000);
    // The site image comes from this PC (no Docker Hub pull inside the sim).
    if !docker_ok(&["image", "inspect", BUSYBOX]) {
        docker(&["pull", "-q", BUSYBOX]);
    }
    let tar = dir.path().join("busybox.tar");
    docker(&["save", "-o", tar.to_str().unwrap(), BUSYBOX]);
    docker(&["cp", tar.to_str().unwrap(), &format!("{}:/tmp/busybox.tar", sim.name)]);
    let site = format!(
        "docker load -q -i /tmp/busybox.tar >/dev/null && docker run -d --name {SITE} -p 127.0.0.1:8080:8080 {BUSYBOX} sh -c 'mkdir -p /www && echo bos-sim-site-ok > /www/index.html && exec httpd -f -p 8080 -h /www' >/dev/null && for i in $(seq 30); do curl -fsS http://127.0.0.1:8080/ >/dev/null 2>&1 && exit 0; sleep 1; done; docker logs {SITE} >&2; exit 9"
    );
    let (st, _, err) = exec(&site, 120_000);
    assert_eq!(st, 0, "site: {err}");
    let (_, binds, _) = exec(&format!("docker port {SITE}"), 30_000);
    assert!(binds.lines().all(|l| l.contains("127.0.0.1:8080")), "the site is published on the sim's loopback only: {binds}");
    println!("PASS 2 Docker {} installed ({} s) and the site runs on the sim's 127.0.0.1:8080 only", version.trim(), t0.elapsed().as_secs());

    // ---------------------------------------------------------------- 3. the tunnel answers 200
    let mut a = target.clone();
    a["remoteHost"] = json!("127.0.0.1");
    a["remotePort"] = json!(8080);
    let t = call("ssh.tunnel_open", a);
    let (id, local) = (t["id"].as_str().unwrap().to_string(), t["localPort"].as_u64().unwrap() as u16);
    let page = get(local).unwrap();
    let status = page.lines().next().unwrap_or("").to_string();
    assert!(status.starts_with("HTTP/1.") && status.contains(" 200"), "{page}");
    assert!(page.contains("bos-sim-site-ok"), "{page}");
    let listed = call("ssh.tunnels", Value::Null)["tunnels"].clone();
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "{listed}");
    let other = Caller { id: "other-app".into(), permissions: vec!["ssh".into()], user: battalion_host::UserId::owner() };
    assert_eq!(cap.call(&other, "ssh.tunnels", &Value::Null).unwrap()["tunnels"], json!([]), "another app does not see it");
    assert_eq!(cap.call(&other, "ssh.tunnel_close", &json!({"id": id})).unwrap()["closed"], false, "nor close it");
    assert!(get(local).unwrap().contains("bos-sim-site-ok"), "still open after the other app tried");
    println!("PASS 3 ssh.tunnel_open: 127.0.0.1:{local} -> sim 127.0.0.1:8080 answers `{status}` with the page; another app cannot see or close it");

    // ---------------------------------------------------------------- 4. closed: the port is gone
    assert_eq!(call("ssh.tunnel_close", json!({"id": id}))["closed"], true);
    let end = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect_timeout(&([127, 0, 0, 1], local).into(), Duration::from_secs(1)).is_ok() {
        assert!(Instant::now() < end, "127.0.0.1:{local} still accepts after the tunnel closed");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(call("ssh.tunnels", Value::Null)["tunnels"], json!([]));
    println!("PASS 4 ssh.tunnel_close: 127.0.0.1:{local} refuses connections and the tunnel is no longer listed");
    drop(sim);
}
