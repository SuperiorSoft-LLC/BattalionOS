// SPDX-License-Identifier: MPL-2.0
//! CM-B4 end to end against a SIMULATED server (never a real one): a container `bos-test-srv-<random>` built from
//! `scripts/test-server/` (Debian slim, sshd on a random 127.0.0.1 port, a login user in the docker group, its own
//! dockerd). Opt-in, Docker Desktop:
//!
//! ```text
//! BOS_SIM_SERVER_IT=1 cargo test -j 1 -p battalion-services-remote --test sim_server -- --nocapture
//! ```
//!
//! - Add server: probe (host key), trust (TOFU pin + key login + checks), install the manager (`docker save` here,
//!   `docker load` there, the exact run shape, this device pinned as admin), paired through the tunnel;
//! - the server is listed online; a small test service is installed on it from this PC (plan, signed apply), listed,
//!   its logs read, then removed;
//! - the server goes offline when its container stops.
//!
//! The device keys live in a vault in a temp HOME (never the owner's keystore). The manager image is
//! `BOS_B4_MANAGER_IMAGE` (default `bos-test-b4-manager:local`, built from `crates/bos-cloud-manager/Dockerfile` when
//! missing). Everything made is named `bos-test-srv-*` and removed at the end, also when an assertion fails; the test
//! service's registry and images live inside that server's own Docker and go with it. No fixed host port is bound.

use battalion_host::keyvault::{KeyVault, VaultSettings};
use battalion_host::Paths;
use battalion_services_remote::{LocalDockerImage, Remote, RemoteSettings};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SERVER_IMAGE: &str = "bos-test-srv:b4";
const DEFAULT_MANAGER_IMAGE: &str = "bos-test-b4-manager:local";
const SERVICE: &str = "test-b4-hello";
const BUSYBOX: &str = "busybox:1.36";
const REGISTRY: &str = "registry:2";

fn enabled() -> bool {
    std::env::var("BOS_SIM_SERVER_IT").map(|v| v == "1").unwrap_or(false)
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker CLI");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn docker_ok(args: &[&str]) -> bool {
    Command::new("docker").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

/// `docker save <image> | docker exec -i <server> docker load`: an image into the simulated server's own Docker.
fn load_into(server: &str, image: &str) {
    let save = Command::new("docker").args(["save", image]).output().expect("docker save");
    assert!(save.status.success(), "docker save {image}");
    let mut load = Command::new("docker").args(["exec", "-i", server, "docker", "load"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().expect("docker exec");
    load.stdin.take().unwrap().write_all(&save.stdout).unwrap();
    assert!(load.wait().unwrap().success(), "docker load {image} in {server}");
}

fn rand_hex() -> String {
    let mut b = [0u8; 4];
    getrandom::getrandom(&mut b).unwrap();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The simulated server. Its container and its Docker volume are removed on drop (by name, `bos-test-srv-*` only).
struct Server {
    name: String,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        assert!(self.name.starts_with("bos-test-srv-"));
        if std::thread::panicking() {
            // The manager's own log, to see why (it never holds a secret).
            let o = Command::new("docker").args(["exec", &self.name, "docker", "logs", "--tail", "40", "battalion-cloud-manager"]).output();
            if let Ok(o) = o {
                eprintln!("manager log:
{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            }
            // BOS_SIM_SERVER_KEEP=1: leave the failed server for a look (remove it with scripts/test-server/test-server.sh stop-all).
            if std::env::var("BOS_SIM_SERVER_KEEP").is_ok_and(|v| v == "1") {
                eprintln!("kept {} for inspection", self.name);
                return;
            }
        }
        docker_ok(&["rm", "-f", &self.name]);
        docker_ok(&["volume", "rm", &format!("{}-docker", self.name)]);
    }
}

impl Server {
    fn start(authorized_key: &str) -> Server {
        if !docker_ok(&["image", "inspect", SERVER_IMAGE]) {
            docker(&["build", "-q", "-t", SERVER_IMAGE, root().join("scripts").join("test-server").to_str().unwrap()]);
        }
        let name = format!("bos-test-srv-{}", rand_hex());
        let mut s = Server { name: name.clone(), port: 0 };
        docker(&[
            "run", "-d", "--name", &name, "--privileged", "-p", "127.0.0.1::22", "-v", &format!("{name}-docker:/var/lib/docker"), "-e",
            &format!("BOS_AUTHORIZED_KEY={authorized_key}"), SERVER_IMAGE,
        ]);
        let until = Instant::now() + Duration::from_secs(120);
        let logs = |n: &str| {
            let o = Command::new("docker").args(["logs", n]).output().expect("docker logs");
            format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
        };
        while !logs(&name).contains("dockerd ready") {
            assert!(Instant::now() < until, "the simulated server did not start");
            std::thread::sleep(Duration::from_millis(500));
        }
        let mapped = docker(&["port", &name, "22/tcp"]);
        let port = mapped.lines().next().unwrap().rsplit(':').next().unwrap().parse().unwrap();
        s.port = port;
        s
    }

    fn exec(&self, script: &str) -> String {
        docker(&["exec", &self.name, "sh", "-c", script])
    }
}

fn manager_image() -> String {
    let image = std::env::var("BOS_B4_MANAGER_IMAGE").unwrap_or_else(|_| DEFAULT_MANAGER_IMAGE.into());
    if !docker_ok(&["image", "inspect", &image]) {
        let r = root();
        docker(&["build", "-q", "-f", r.join("crates").join("bos-cloud-manager").join("Dockerfile").to_str().unwrap(), "-t", &image, r.to_str().unwrap()]);
    }
    image
}

fn pull_if_missing(image: &str) {
    if !docker_ok(&["image", "inspect", image]) {
        docker(&["pull", "-q", image]);
    }
}

fn target<'a>(list: &'a [Value], id: &str) -> &'a Value {
    list.iter().find(|t| t["id"] == id).unwrap_or_else(|| panic!("{id} not in {list:?}"))
}

#[test]
fn add_server_install_manager_run_a_service_and_go_offline() {
    if !enabled() {
        eprintln!("skipped: set BOS_SIM_SERVER_IT=1 (Docker Desktop) to run");
        return;
    }
    let manager = manager_image();
    pull_if_missing(BUSYBOX);
    pull_if_missing(REGISTRY);

    // A sandboxed HOME with its own vault: the device's SSH and services keys.
    let home = tempfile::tempdir().unwrap();
    let vault = KeyVault::open_with(&Paths::new(home.path()), &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
    vault.create("b4 test passphrase").unwrap();
    let ssh_public = vault.status().ssh_public.unwrap();

    // The owner's own server is mimicked: this device's SSH key is in the login user's authorized_keys.
    let srv = Server::start(&ssh_public);
    let settings = RemoteSettings { status_connect_ms: 5_000, hello_wait_ms: 60_000, ..RemoteSettings::default() };
    let remote = Remote::open(home.path(), vault.clone(), settings).unwrap();

    // 1. Probe: the host key, nothing trusted yet.
    let probe = remote.probe("127.0.0.1", srv.port, "bos").unwrap();
    println!("PASS probe: host key {} {}", probe.host_key.alg, probe.host_key.fingerprint);
    assert_eq!(probe.device_ssh_key, ssh_public);
    assert!(!home.path().join("ssh").join("known_hosts").exists(), "the probe pins nothing");
    assert!(remote.trust(&probe.probe_id, "SHA256:not-the-key").unwrap_err().starts_with("bad_args:"));
    assert!(remote.install(&probe.probe_id, "B4 Test PC", &LocalDockerImage { reference: manager.clone() }).unwrap_err().starts_with("bad_args:"), "no install before the key is confirmed");

    // 2. Trust: TOFU pin in the BattalionOS known_hosts, key login, the checks of 5.3.
    let check = remote.trust(&probe.probe_id, &probe.host_key.fingerprint).unwrap();
    println!("PASS trust + checks: {}", serde_json::to_string(&check).unwrap());
    let kh = std::fs::read_to_string(home.path().join("ssh").join("known_hosts")).unwrap();
    assert!(kh.contains(&format!("[127.0.0.1]:{}", srv.port)), "{kh}");
    assert!(check.docker.is_some() && check.docker_access && check.forwarding, "{check:?}");
    assert!(check.memory_mb > 0 && check.disk_free_gb > 0.0 && check.arch != "unknown", "{check:?}");
    assert_eq!(check.manager, "none");
    assert!(check.problems.is_empty(), "{check:?}");

    // 3. Install the manager pinned to this device; paired through a direct-tcpip channel.
    let added = remote.install(&probe.probe_id, "B4 Test PC", &LocalDockerImage { reference: manager.clone() }).unwrap();
    println!("PASS install + paired: {}", serde_json::to_string(&added).unwrap());
    assert_eq!(added.via, "install");
    let id = added.target["id"].as_str().unwrap().to_string();
    assert_eq!(added.target["server"]["pairing"], "paired");
    let shape = srv.exec("docker inspect battalion-cloud-manager --format '{{.HostConfig.NetworkMode}} {{.HostConfig.RestartPolicy.Name}} {{range .Mounts}}{{.Destination}},{{end}}'");
    assert!(shape.starts_with("host unless-stopped "), "{shape}");
    assert!(shape.contains("/state,") && shape.contains("/var/run/docker.sock,"), "{shape}");
    assert!(!srv.exec("docker port battalion-cloud-manager || true").contains("18995"), "no port is published");

    // 4. Listed online, paired.
    let list = remote.targets();
    let t = target(&list, &id);
    assert_eq!((t["reachable"].as_bool(), t["server"]["pairing"].as_str()), (Some(true), Some("paired")), "{t}");
    println!("PASS target online: {t}");

    // 5. A small test service from this PC: a registry inside the server's own Docker serves it by digest.
    load_into(&srv.name, REGISTRY);
    load_into(&srv.name, BUSYBOX);
    srv.exec("docker run -d --name bos-test-b4-registry --network host -e REGISTRY_HTTP_ADDR=127.0.0.1:5000 registry:2 >/dev/null");
    srv.exec("for i in $(seq 1 60); do curl -sf http://127.0.0.1:5000/v2/ >/dev/null && exit 0; sleep 0.5; done; exit 1");
    srv.exec("docker tag busybox:1.36 127.0.0.1:5000/bos-test-b4/hello:1 && docker push -q 127.0.0.1:5000/bos-test-b4/hello:1 >/dev/null");
    // The digest the registry serves (under the containerd image store `RepoDigests` may name the upstream index).
    let digest = srv.exec(
        "curl -sI -H 'Accept: application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' http://127.0.0.1:5000/v2/bos-test-b4/hello/manifests/1 | tr -d '\r' | awk 'tolower($1)==\"docker-content-digest:\" {print $2}'",
    );
    assert!(digest.starts_with("sha256:"), "{digest}");
    let manifest = json!({
        "schema": 1, "id": SERVICE, "name": "Hello (B4 test)", "version": "1.0.0",
        "image": {"ref": "127.0.0.1:5000/bos-test-b4/hello", "digest": digest, "platforms": ["linux/amd64", "linux/arm64"]},
        "run": {"command": ["sh", "-c", "echo hello-from-b4; trap 'exit 0' TERM; while true; do sleep 1; done"], "stopTimeoutMs": 2000},
        "health": {"exec": ["true"], "intervalMs": 1000, "timeoutMs": 2000, "retries": 5, "startPeriodMs": 2000},
        "resources": {"memoryMb": 32, "memoryMinMb": 16},
    });
    let args = json!({"op": "install", "manifests": [manifest]});
    let plan = remote.plan(&id, SERVICE, args.clone()).unwrap();
    let sha = plan["planSha256"].as_str().unwrap().to_string();
    let e = remote.apply(&id, "install", SERVICE, args.clone(), &"0".repeat(64)).unwrap_err();
    assert!(e.starts_with("plan-changed:"), "a signature over another plan is refused: {e}");
    let r = remote.apply(&id, "install", SERVICE, args.clone(), &sha).unwrap();
    println!("PASS install service: {r}");

    let list = remote.call(&id, "services.list", "", Value::Null).unwrap();
    let svc = &list["services"][0];
    assert_eq!((svc["id"].as_str(), svc["live"]["status"].as_str()), (Some(SERVICE), Some("running")), "{list}");
    println!("PASS service listed: {} {}", svc["id"], svc["live"]["status"]);

    let until = Instant::now() + Duration::from_secs(30);
    let logs = loop {
        let l = remote.call(&id, "logs", SERVICE, json!({"tail": 20})).unwrap();
        if l.to_string().contains("hello-from-b4") || Instant::now() > until {
            break l;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    assert!(logs.to_string().contains("hello-from-b4"), "{logs}");
    println!("PASS logs: {logs}");

    let rm = json!({"op": "remove"});
    let sha = remote.plan(&id, SERVICE, rm.clone()).unwrap()["planSha256"].as_str().unwrap().to_string();
    remote.apply(&id, "remove", SERVICE, rm, &sha).unwrap();
    let list = remote.call(&id, "services.list", "", Value::Null).unwrap();
    assert_eq!(list["services"], json!([]), "{list}");
    assert!(srv.exec(&format!("docker ps -a --format '{{{{.Names}}}}' | grep -c {SERVICE} || true")) == "0", "the service's container is gone");
    println!("PASS service removed");

    // 6. Offline when the server stops.
    docker(&["stop", "-t", "2", &srv.name]);
    let list = remote.targets();
    let t = target(&list, &id);
    assert_eq!(t["reachable"], false, "{t}");
    println!("PASS target offline: {}", t["reason"]);
}
