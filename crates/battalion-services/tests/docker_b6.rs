// SPDX-License-Identifier: MPL-2.0
//! CM-B6 opt-in e2e against a real Docker engine (Docker Desktop on Windows, the socket on Linux):
//!
//! ```text
//! BOS_DOCKER_IT=1 cargo test -p battalion-services --test docker_b6 -- --ignored --nocapture
//! ```
//!
//! - a local `registry:2` (`bos-test-b6-registry`, a random loopback port) serves images built here from
//!   `caddy:2-alpine`; real `cosign sign --key` (the `gcr.io/projectsigstore/cosign` image, sharing the registry's
//!   network namespace) signs the web image with a throwaway key made for this run;
//! - the edge (`test-b6-caddy`, Caddy with `edgeTls: internal`, 443 published on a random loopback port) and a web
//!   service behind it (`test-b6-web`): reached over HTTPS through Caddy, the certificate checked against Caddy's own
//!   root CA; after the remove its route is gone from the Caddyfile, from Caddy's loaded config and from the wire;
//! - the signed web image installs through the engine's [`CosignVerifier`]; an unsigned image, a signature copied
//!   from another image, a forged payload and the wrong key are each refused `image-signature` with nothing made.
//!
//! Every Docker object it makes is named `bos-test-b6-*` (service ids `test-b6-*`, the edge network
//! `bos-test-b6-edge`), and everything with that prefix is removed at the end, also when an assertion fails. It binds
//! no fixed host port; the throwaway private keys live in a temp dir that is deleted.

use battalion_docker::DockerRuntime;
use battalion_services::executor::{Engine, EngineSettings, InstallRequest};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::StateStore;
use battalion_services::CosignVerifier;
use battalion_services_api::runtime::ContainerRuntime;
use battalion_services_api::{schemas, Refusal, ServiceManifest};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const PREFIX: &str = "bos-test-b6-";
const REGISTRY: &str = "bos-test-b6-registry";
const BASE: &str = "caddy:2-alpine";
const COSIGN_IMAGE: &str = "gcr.io/projectsigstore/cosign:v2.4.1";
const EDGE_NET: &str = "bos-test-b6-edge";
const CADDY: &str = "test-b6-caddy";
const WEB: &str = "test-b6-web";
const HOST: &str = "web.bos-test-b6.test";
const BODY: &str = "hello from cm-b6";

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker CLI");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn docker_quiet(args: &[&str]) -> String {
    Command::new("docker").args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Removes every `bos-test-b6-*` container, volume and network and the images pushed under `bos-test-b6/`, on
/// success and on panic. Name-prefix only.
struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        for c in docker_quiet(&["ps", "-a", "--filter", &format!("name={PREFIX}"), "--format", "{{.Names}}"]).lines() {
            if c.starts_with(PREFIX) {
                docker_quiet(&["rm", "-f", c]);
            }
        }
        for v in docker_quiet(&["volume", "ls", "-q", "--filter", &format!("name={PREFIX}")]).lines() {
            if v.starts_with(PREFIX) {
                docker_quiet(&["volume", "rm", v]);
            }
        }
        for n in docker_quiet(&["network", "ls", "--format", "{{.Name}}", "--filter", &format!("name={PREFIX}")]).lines() {
            if n.starts_with(PREFIX) {
                docker_quiet(&["network", "rm", n]);
            }
        }
        for line in docker_quiet(&["images", "--format", "{{.Repository}} {{.ID}}"]).lines() {
            if let Some((repo, id)) = line.split_once(' ') {
                if repo.contains("/bos-test-b6/") {
                    docker_quiet(&["rmi", "-f", id]);
                }
            }
        }
    }
}

/// Build `FROM caddy:2-alpine` with a label (a distinct digest), push it, answer (repository, digest).
fn build_and_push(dir: &Path, port: &str, name: &str) -> (String, String) {
    let ctx = dir.join(format!("ctx-{name}"));
    std::fs::create_dir_all(&ctx).unwrap();
    std::fs::write(ctx.join("Dockerfile"), format!("FROM {BASE}\nLABEL org.battalionos.test=\"b6-{name}\"\n")).unwrap();
    let repo = format!("localhost:{port}/bos-test-b6/{name}");
    let tag = format!("{repo}:e2e");
    docker(&["build", "-q", "-t", &tag, ctx.to_str().unwrap()]);
    docker(&["push", "-q", &tag]);
    let rd = docker(&["inspect", "--format", "{{range .RepoDigests}}{{println .}}{{end}}", &tag]);
    let digest = rd.lines().find_map(|l| l.strip_prefix(&format!("{repo}@"))).expect("repo digest").to_string();
    docker_quiet(&["rmi", &tag]);
    (repo, digest)
}

/// `cosign <args>` in a throwaway container that shares the registry's network (the registry is `localhost:5000`
/// there) with `dir` mounted at `/w`.
fn cosign(dir: &Path, name: &str, args: &[&str]) -> String {
    let mount = format!("{}:/w", dir.to_str().unwrap());
    let net = format!("container:{REGISTRY}");
    let cname = format!("{PREFIX}cosign-{name}");
    let mut a = vec!["run", "--rm", "--name", &cname, "--network", &net, "-v", &mount, "-w", "/w", "-e", "COSIGN_PASSWORD=", COSIGN_IMAGE];
    a.extend_from_slice(args);
    docker(&a)
}

fn registry_get(port: &str, path: &str) -> Vec<u8> {
    let r = ureq::get(&format!("http://127.0.0.1:{port}{path}"))
        .set("Accept", "application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json")
        .call()
        .unwrap_or_else(|e| panic!("GET {path}: {e}"));
    let mut v = Vec::new();
    std::io::Read::read_to_end(&mut r.into_reader(), &mut v).unwrap();
    v
}

fn put_blob(port: &str, repo_path: &str, body: &[u8]) -> String {
    let digest = format!("sha256:{:x}", Sha256::digest(body));
    let r = ureq::post(&format!("http://127.0.0.1:{port}/v2/{repo_path}/blobs/uploads/")).call().expect("start upload");
    let loc = r.header("location").expect("upload location").to_string();
    let url = if loc.starts_with("http") { loc } else { format!("http://127.0.0.1:{port}{loc}") };
    let sep = if url.contains('?') { '&' } else { '?' };
    ureq::put(&format!("{url}{sep}digest={digest}")).set("Content-Type", "application/octet-stream").send_bytes(body).expect("finish upload");
    digest
}

fn put_manifest(port: &str, repo_path: &str, tag: &str, manifest: &Value) {
    let media = manifest["mediaType"].as_str().unwrap_or("application/vnd.oci.image.manifest.v1+json").to_string();
    ureq::put(&format!("http://127.0.0.1:{port}/v2/{repo_path}/manifests/{tag}"))
        .set("Content-Type", &media)
        .send_bytes(&serde_json::to_vec(manifest).unwrap())
        .unwrap_or_else(|e| panic!("PUT manifest {tag}: {e}"));
}

fn sig_tag(digest: &str) -> String {
    format!("{}.sig", digest.replace(':', "-"))
}

fn caddy_manifest(repo: &str, digest: &str) -> ServiceManifest {
    let (_, text) = schemas::fixtures::ALL.iter().find(|(n, _)| *n == "caddy").unwrap();
    let mut v: Value = serde_json::from_str(text).unwrap();
    v["id"] = json!(CADDY);
    v["image"] = json!({ "ref": repo, "digest": digest, "platforms": ["linux/amd64", "linux/arm64"] });
    v.as_object_mut().unwrap().remove("signature");
    // Never 80/443 on the host: only HTTPS, on a random loopback port.
    v["ports"] = json!([{ "name": "https", "container": 443, "protocol": "tcp", "expose": "loopback" }]);
    v["health"] = json!({ "exec": ["caddy", "validate", "--config", "/etc/caddy/Caddyfile"], "intervalMs": 1000, "timeoutMs": 5000, "retries": 10, "startPeriodMs": 5000 });
    ServiceManifest::from_value(v).unwrap()
}

/// A web service (`caddy respond`, a fixed body on :8080) behind the edge; `key`: the cosign key its manifest names.
fn web_manifest(id: &str, repo: &str, digest: &str, key: &str, web: bool) -> ServiceManifest {
    let mut v = json!({
        "schema": 1, "id": id, "name": "B6 web (test)", "version": "1.0.0",
        "image": { "ref": repo, "digest": digest, "platforms": ["linux/amd64", "linux/arm64"] },
        "signature": { "cosign": { "key": key } },
        "ports": [ { "name": "http", "container": 8080, "expose": "proxy" } ],
        "run": { "command": ["caddy", "respond", "--listen", ":8080", "--body", BODY] },
        "health": { "exec": ["wget", "-qO-", "http://127.0.0.1:8080/"], "intervalMs": 1000, "timeoutMs": 3000, "retries": 10, "startPeriodMs": 5000 },
        "resources": { "memoryMb": 64, "memoryMinMb": 32 }
    });
    if web {
        v["web"] = json!({ "port": "http", "domain": HOST });
    }
    ServiceManifest::from_value(v).unwrap()
}

struct World {
    rt: DockerRuntime,
    state: StateStore,
    catalog: MemoryCatalog,
    verifier: CosignVerifier,
}

impl World {
    fn engine(&self) -> Engine<'_> {
        let settings = EngineSettings { health_poll_ms: 300, ..EngineSettings::from_settings(&self.state.manager().unwrap().settings) };
        Engine::new(&self.rt, &self.state, Target { domain: None, reserve_mb: 0, edge_network: Some(EDGE_NET.into()) })
            .unwrap()
            .with_settings(settings)
            .with_verifier(&self.verifier)
    }

    fn install(&self, m: &ServiceManifest) -> Result<battalion_services::InstallReport, Refusal> {
        let asked = BTreeMap::new();
        let e = self.engine();
        let req = InstallRequest { manifest: m, manifest_json: None, catalog: &self.catalog, asked: &asked };
        let sha = e.plan_install(&req)?.sha256();
        e.install(&req, &sha, "e2e-device")
    }

    fn remove(&self, id: &str) {
        let e = self.engine();
        let sha = e.plan_remove(id, true).unwrap().sha256();
        e.remove(id, true, &sha, "e2e-device").unwrap_or_else(|r| panic!("remove {id}: {r:?}"));
    }

    fn exec_out(&self, container: &str, argv: &[&str]) -> String {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        let r = self.rt.exec(container, &argv, 30_000).unwrap();
        assert_eq!(r.exit_code, 0, "{argv:?}: {}", String::from_utf8_lossy(&r.stderr));
        String::from_utf8_lossy(&r.stdout).to_string()
    }

    /// The host matchers Caddy reports as loaded.
    fn loaded(&self) -> String {
        self.exec_out(&format!("bos-{CADDY}"), &["wget", "-qO-", "http://127.0.0.1:2019/config/"])
    }
}

/// `curl` over HTTPS to `HOST` on the edge's published port; `cacert`: verify against that root (else the system's).
fn curl(port: u16, cacert: Option<&Path>) -> Result<String, String> {
    let resolve = format!("{HOST}:{port}:127.0.0.1");
    let url = format!("https://{HOST}:{port}/");
    let mut c = Command::new("curl");
    c.args(["-sS", "--max-time", "10", "--resolve", &resolve]);
    if cfg!(windows) {
        // Schannel checks revocation, and a local CA publishes no CRL.
        c.arg("--ssl-no-revoke");
    }
    if let Some(ca) = cacert {
        c.args(["--cacert", ca.to_str().unwrap()]);
    }
    let out = c.arg(&url).output().expect("curl");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn containers() -> Vec<String> {
    let mut v: Vec<String> = docker_quiet(&["ps", "-a", "--filter", &format!("name={PREFIX}"), "--format", "{{.Names}}"])
        .lines()
        .filter(|n| n.starts_with(PREFIX) && *n != REGISTRY && !n.contains("-cosign-"))
        .map(str::to_string)
        .collect();
    v.sort();
    v
}

#[test]
#[ignore = "needs a Docker engine: BOS_DOCKER_IT=1 cargo test -p battalion-services --test docker_b6 -- --ignored"]
fn caddy_edge_https_and_cosign_against_docker() {
    if std::env::var("BOS_DOCKER_IT").as_deref() != Ok("1") {
        eprintln!("skipped: set BOS_DOCKER_IT=1 to run against Docker");
        return;
    }
    let _cleanup = Cleanup;
    drop(Cleanup); // a clean slate if an earlier run was killed
    let tmp = tempfile::tempdir().unwrap();

    // ---- registry, images, keys, signatures ----
    docker(&["run", "-d", "--name", REGISTRY, "-p", "127.0.0.1:0:5000", "registry:2"]);
    let port = docker(&["port", REGISTRY, "5000/tcp"]).lines().next().unwrap().rsplit(':').next().unwrap().to_string();
    let (caddy_repo, caddy_digest) = build_and_push(tmp.path(), &port, "caddy");
    let (web_repo, web_digest) = build_and_push(tmp.path(), &port, "web");
    let (unsigned_repo, unsigned_digest) = build_and_push(tmp.path(), &port, "unsigned");
    let (replay_repo, replay_digest) = build_and_push(tmp.path(), &port, "replay");
    let (forged_repo, forged_digest) = build_and_push(tmp.path(), &port, "forged");
    println!("PASS registry on 127.0.0.1:{port}, 5 images pushed");

    let keys = tmp.path().join("keys");
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    cosign(&keys, "keygen", &["generate-key-pair"]);
    cosign(&other, "keygen2", &["generate-key-pair"]);
    let good_pub = std::fs::read_to_string(keys.join("cosign.pub")).unwrap();
    let other_pub = std::fs::read_to_string(other.join("cosign.pub")).unwrap();
    cosign(&keys, "sign", &["sign", "--yes", "--allow-insecure-registry", "--tlog-upload=false", "--key", "/w/cosign.key", &format!("localhost:5000/bos-test-b6/web@{web_digest}")]);
    // replay: the web image's signature put under the replay image's tag (it names the web digest).
    let sig = registry_get(&port, &format!("/v2/bos-test-b6/web/manifests/{}", sig_tag(&web_digest)));
    let sig_m: Value = serde_json::from_slice(&sig).unwrap();
    let payload_digest = sig_m["layers"][0]["digest"].as_str().unwrap().to_string();
    let payload = registry_get(&port, &format!("/v2/bos-test-b6/web/blobs/{payload_digest}"));
    // A manifest is accepted only when the repository holds every blob it names.
    let config = registry_get(&port, &format!("/v2/bos-test-b6/web/blobs/{}", sig_m["config"]["digest"].as_str().unwrap()));
    for repo_path in ["bos-test-b6/replay", "bos-test-b6/forged"] {
        put_blob(&port, repo_path, &config);
    }
    put_blob(&port, "bos-test-b6/replay", &payload);
    put_manifest(&port, "bos-test-b6/replay", &sig_tag(&replay_digest), &sig_m);
    // forged: the payload rewritten to name the forged digest, the layer digest fixed up, the old signature kept.
    let forged_payload = String::from_utf8(payload.clone()).unwrap().replace(&web_digest, &forged_digest).into_bytes();
    let fd = put_blob(&port, "bos-test-b6/forged", &forged_payload);
    let mut forged_m = sig_m.clone();
    forged_m["layers"][0]["digest"] = json!(fd);
    forged_m["layers"][0]["size"] = json!(forged_payload.len());
    put_manifest(&port, "bos-test-b6/forged", &sig_tag(&forged_digest), &forged_m);
    println!("PASS cosign: web signed with a throwaway key; replayed and forged signatures planted");

    let state = StateStore::open(tmp.path().join("state")).unwrap();
    let mut settings = serde_json::Map::new();
    settings.insert("edgeTls".into(), "internal".into());
    state.set_settings(settings).unwrap();
    let w = World { rt: DockerRuntime::connect_local().unwrap(), state, catalog: MemoryCatalog::new(), verifier: CosignVerifier };
    w.rt.ping().expect("engine answers");

    // ---- refused images: nothing is made ----
    for (id, repo, digest, key, why) in [
        ("test-b6-unsigned", &unsigned_repo, &unsigned_digest, &good_pub, "unsigned"),
        ("test-b6-replay", &replay_repo, &replay_digest, &good_pub, "signature of another image"),
        ("test-b6-forged", &forged_repo, &forged_digest, &good_pub, "forged payload"),
        ("test-b6-wrongkey", &web_repo, &web_digest, &other_pub, "wrong key"),
    ] {
        assert_eq!(w.install(&web_manifest(id, repo, digest, key, false)).unwrap_err(), Refusal::ImageSignature, "{why}");
        assert!(containers().is_empty(), "{why}: {:?}", containers());
        assert!(w.state.service_ids().unwrap().is_empty(), "{why}");
        println!("PASS refused image-signature: {why}");
    }

    // ---- the edge, then the signed web service behind it ----
    w.install(&caddy_manifest(&caddy_repo, &caddy_digest)).unwrap_or_else(|r| panic!("install caddy: {r:?}"));
    let edge_port = w.rt.inspect(&format!("bos-{CADDY}")).unwrap().ports.iter().find(|p| p.container == 443).and_then(|p| p.host_port).expect("443 published");
    assert!(edge_port != 443 && edge_port != 80);
    println!("PASS edge installed: Caddy 443 on 127.0.0.1:{edge_port}");

    w.install(&web_manifest(WEB, &web_repo, &web_digest, &good_pub, true)).unwrap_or_else(|r| panic!("install web: {r:?}"));
    println!("PASS signed image installed (cosign verified by the engine)");
    let file = std::fs::read_to_string(w.state.caddyfile_path()).unwrap();
    assert!(file.contains(&format!("{HOST} {{\n\ttls internal\n\treverse_proxy bos-{WEB}:8080\n}}")), "{file}");
    assert!(w.loaded().contains(HOST));

    let ca = tmp.path().join("root.crt");
    std::fs::write(&ca, w.exec_out(&format!("bos-{CADDY}"), &["cat", "/data/caddy/pki/authorities/local/root.crt"])).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let body = loop {
        match curl(edge_port, Some(&ca)) {
            Ok(b) => break b,
            Err(e) if Instant::now() < deadline => {
                eprintln!("waiting for the certificate: {e}");
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(e) => panic!("HTTPS through Caddy: {e}"),
        }
    };
    assert_eq!(body.trim(), BODY);
    assert!(curl(edge_port, None).is_err(), "the internal CA is not publicly trusted, so the check above used it");
    println!("PASS https://{HOST}:{edge_port}/ through Caddy, certificate verified against Caddy's internal root");

    // ---- remove the service: its route goes away ----
    w.remove(WEB);
    assert_eq!(containers(), [format!("bos-{CADDY}")]);
    assert!(!std::fs::read_to_string(w.state.caddyfile_path()).unwrap().contains(HOST));
    assert!(!w.loaded().contains(HOST));
    let gone = curl(edge_port, Some(&ca));
    assert!(gone.is_err(), "still served after remove: {gone:?}");
    println!("PASS removed: route gone from the Caddyfile, Caddy's loaded config and the wire ({})", gone.unwrap_err());

    w.remove(CADDY);
    assert!(containers().is_empty(), "{:?}", containers());
    assert!(w.state.audit_verify().unwrap().is_ok());
    assert_eq!(w.state.journal().unwrap().pending().unwrap().len(), 0);
    println!("PASS audit chain holds over {} lines", w.state.audit().unwrap().len());
}
