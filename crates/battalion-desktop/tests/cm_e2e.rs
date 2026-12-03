// SPDX-License-Identifier: MPL-2.0
//! CM-E2E-1: the whole Cloud Manager prototype, end to end, with only real pieces (no FakeRuntime), through the same
//! desktop calls the Services app makes (`LocalServices`, `RemoteServices`). Opt-in; run by `scripts/cm-e2e.ps1`, which
//! publishes the images and writes the sandboxed catalog first:
//!
//! ```text
//! BOS_CM_E2E=1 cargo test -j 2 -p battalion-desktop --test cm_e2e -- --nocapture --test-threads 1
//! ```
//!
//! Inputs (environment, all set by the script):
//! - `BOS_E2E_CATALOG`: `file:` URL of the sandboxed copy of the signed local catalog (starbase 0.1.0 and 0.1.1);
//! - `BOS_E2E_CATALOG_KEY_ID`: the catalog signer's key id the trust step must be offered (72B6A8F666FC55DD);
//! - `BOS_E2E_MANAGER_IMAGE`, `BOS_E2E_MANAGER_NEXT`: `127.0.0.1:18980/bos/cloud-manager@sha256:..` (install, then the
//!   self-update), `BOS_E2E_COSIGN_PUB`: the cosign public key file they and the services are signed with;
//! - `BOS_E2E_STARBASE_NEXT`, `BOS_E2E_CADDY_NEXT`: the second signed starbase and caddy versions (0.1.1, 2.9.2);
//!   starbase 0.1.0 is C6c and 0.1.1 is C6f (forward-only migration V3, `collection_write_only`), whose manifest says
//!   `stateSchema: 2`: its update snapshots, its rollback restores, and the schema history must be back at C6c's level;
//! - `BOS_E2E_BACKUP_IMAGE`: `127.0.0.1:18980/bos/backup@sha256:..`, the bos-backup helper (CM-BKP-1), signed with the
//!   same cosign key; set as `backupImage` / `backupCosignKey` on both engines;
//! - `BOS_E2E_PARTS`: `server,local` (default both).
//!
//! What it makes, all named `bos-test-e2e-*` and removed at the end (also on failure): the simulated server
//! `bos-test-e2e-srv` (the `bos-test-srv:b4` image, sshd + its own dockerd) and its volume. Inside the sim's own Docker a
//! pull-through registry on the sim's loopback `127.0.0.1:18980` serves the local registry's images and signatures
//! (this PC as `bos-test-e2e-pc:18980`, an `--add-host` alias of the Docker host gateway), so the manifests' loopback image addresses hold on the server too. The This PC part
//! installs one service (postgres) on Docker Desktop in a sandboxed HOME and removes it again. The owner's BattalionOS,
//! its keystore and port 18990 are never touched; no fixed host port is bound.
#![cfg(not(target_os = "android"))]

use battalion_desktop::services_host::{Events, LocalServices};
use battalion_desktop::services_remote::RemoteServices;
use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::keyvault::{KeyVault, VaultSettings};
use battalion_host::Paths;
use battalion_services_remote::{Remote, RemoteSettings};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const SERVER_IMAGE: &str = "bos-test-srv:b4";
const SIM: &str = "bos-test-e2e-srv";
const SIM_REGISTRY: &str = "bos-test-e2e-registry";
/// This PC as the sim sees it: an `--add-host` alias of Docker's host gateway (the local registry listens there).
const PC_ALIAS: &str = "bos-test-e2e-pc";
const REGISTRY_IMAGE: &str = "registry:2";
const THIS_PC: &str = "this-pc";
const DOMAIN: &str = "sim.bos-e2e.test";

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set (run scripts/cm-e2e.ps1)"))
}

fn docker_out(args: &[&str]) -> Result<String, String> {
    let o = Command::new("docker").args(args).output().map_err(|e| format!("docker: {e}"))?;
    if !o.status.success() {
        return Err(format!("docker {args:?}: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn docker_ok(args: &[&str]) -> bool {
    Command::new("docker").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn sim_exec(script: &str) -> Result<String, String> {
    docker_out(&["exec", SIM, "sh", "-c", script])
}

/// Waits until `f` answers `Some`, or `ms` passed.
fn wait<T>(ms: u64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let until = Instant::now() + Duration::from_millis(ms);
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() > until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
}

/// The done events of the Services calls, by `rid`.
#[derive(Default)]
struct Recorder {
    done: Mutex<Vec<Value>>,
    cv: Condvar,
}

impl Events for Recorder {
    fn emit(&self, host_event: &str, payload: Value) {
        if host_event == battalion_desktop::services_calls::HOST_DONE {
            self.done.lock().unwrap().push(payload);
            self.cv.notify_all();
        }
    }
}

impl Recorder {
    fn wait_done(&self, rid: &str, ms: u64) -> Result<Value, String> {
        let until = Instant::now() + Duration::from_millis(ms);
        let mut g = self.done.lock().unwrap();
        loop {
            if let Some(d) = g.iter().find(|d| d["rid"] == rid) {
                return if d["ok"] == true { Ok(d.clone()) } else { Err(format!("{d}")) };
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("no done event for {rid} in {ms} ms"));
            }
            g = self.cv.wait_timeout(g, left).unwrap().0;
        }
    }
}

/// The PASS/FAIL table.
#[derive(Default)]
struct Table(Vec<(String, String, String)>);

impl Table {
    fn record(&mut self, step: &str, r: Result<String, String>) -> bool {
        let (word, text) = match r {
            Ok(t) => ("PASS", t),
            Err(t) => ("FAIL", t),
        };
        let short: String = text.chars().take(300).collect();
        println!("{word} {step}: {short}");
        self.0.push((step.into(), word.into(), short));
        word == "PASS"
    }

    fn skip(&mut self, step: &str, why: &str) {
        println!("SKIP {step}: {why}");
        self.0.push((step.into(), "SKIP".into(), why.into()));
    }

    fn passed(&self) -> bool {
        self.0.iter().all(|(_, w, _)| w == "PASS")
    }
}

/// The simulated server and everything named for this run; removed on drop by name (no prune).
struct Sim;

impl Drop for Sim {
    fn drop(&mut self) {
        if std::env::var("BOS_E2E_KEEP").is_ok_and(|v| v == "1") {
            eprintln!("kept {SIM} for inspection (BOS_E2E_KEEP=1)");
            return;
        }
        docker_ok(&["rm", "-f", SIM]);
        docker_ok(&["volume", "rm", &format!("{SIM}-docker")]);
    }
}

impl Sim {
    fn start(authorized_key: &str) -> Result<(Sim, u16), String> {
        docker_ok(&["rm", "-f", SIM]);
        docker_ok(&["volume", "rm", &format!("{SIM}-docker")]);
        docker_out(&[
            "run", "-d", "--name", SIM, "--privileged", "-p", "127.0.0.1::22", "--add-host", &format!("{PC_ALIAS}:host-gateway"), "-v",
            &format!("{SIM}-docker:/var/lib/docker"), "-e", &format!("BOS_AUTHORIZED_KEY={authorized_key}"), SERVER_IMAGE,
        ])?;
        let sim = Sim;
        wait(120_000, || {
            let o = Command::new("docker").args(["logs", SIM]).output().ok()?;
            (String::from_utf8_lossy(&o.stdout).contains("dockerd ready") || String::from_utf8_lossy(&o.stderr).contains("dockerd ready")).then_some(())
        })
        .ok_or("the simulated server did not start in 120 s")?;
        let mapped = docker_out(&["port", SIM, "22/tcp"])?;
        let port = mapped.lines().next().and_then(|l| l.rsplit(':').next()).and_then(|p| p.parse().ok()).ok_or(format!("no ssh port in {mapped}"))?;
        Ok((sim, port))
    }

    /// `docker save <image> | docker exec -i SIM docker load`.
    fn load(image: &str) -> Result<(), String> {
        let save = Command::new("docker").args(["save", image]).output().map_err(|e| e.to_string())?;
        if !save.status.success() {
            return Err(format!("docker save {image}"));
        }
        let mut load = Command::new("docker").args(["exec", "-i", SIM, "docker", "load"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().map_err(|e| e.to_string())?;
        load.stdin.take().unwrap().write_all(&save.stdout).map_err(|e| e.to_string())?;
        load.wait().map_err(|e| e.to_string())?.success().then_some(()).ok_or(format!("docker load {image} in the sim"))
    }

    /// The pull-through registry on the sim's loopback 18980, in front of this PC's local registry.
    fn registry() -> Result<String, String> {
        if !docker_ok(&["image", "inspect", REGISTRY_IMAGE]) {
            docker_out(&["pull", "-q", REGISTRY_IMAGE])?;
        }
        Sim::load(REGISTRY_IMAGE)?;
        sim_exec(&format!(
            "docker run -d --name {SIM_REGISTRY} --restart unless-stopped --network host -e REGISTRY_HTTP_ADDR=127.0.0.1:18980 -e REGISTRY_PROXY_REMOTEURL=http://{PC_ALIAS}:18980 {REGISTRY_IMAGE} >/dev/null"
        ))?;
        sim_exec("for i in $(seq 1 60); do curl -sf http://127.0.0.1:18980/v2/ >/dev/null && exit 0; sleep 0.5; done; exit 1").map_err(|_| "the sim's registry did not answer".to_string())?;
        sim_exec("curl -sf http://127.0.0.1:18980/v2/bos/starbase/tags/list").map_err(|e| format!("the sim cannot reach this PC's registry through the proxy: {e}"))
    }
}

fn targets_of(rs: &RemoteServices, id: &str) -> Option<Value> {
    rs.targets().as_array()?.iter().find(|t| t["id"] == id).cloned()
}

/// plan + apply (signed over the plan's hash) + wait for the done event, through the Services calls.
fn plan_apply(rs: &Arc<RemoteServices>, pc: &Arc<LocalServices>, rec: &Recorder, req: Value, ms: u64) -> Result<Value, String> {
    let on_server = req["target"] != THIS_PC;
    let plan = if on_server { rs.plan(&req)? } else { pc.plan(&req)? };
    let sha = plan["planSha256"].as_str().ok_or("no planSha256")?.to_string();
    let mut a = req.clone();
    a["planSha256"] = json!(sha);
    let started = if on_server { rs.apply(&a)? } else { pc.apply(&a)? };
    let rid = started["rid"].as_str().ok_or("no rid")?.to_string();
    rec.wait_done(&rid, ms)?;
    Ok(plan["plan"].clone())
}

fn service_state(list: &Value, id: &str) -> Option<(String, Option<String>)> {
    let s = list.as_array()?.iter().find(|s| s["id"] == id)?;
    Some((s["state"].as_str().unwrap_or("").to_string(), s["version"].as_str().map(str::to_string)))
}

/// Every listed service of `target` running, with the versions asked.
fn all_running(rs: &RemoteServices, target: &str, want: &[(&str, Option<&str>)], ms: u64) -> Result<String, String> {
    let mut last = Value::Null;
    wait(ms, || {
        last = rs.list(target).ok()?;
        want.iter().all(|(id, v)| service_state(&last, id).is_some_and(|(s, ver)| s == "running" && v.is_none_or(|v| ver.as_deref() == Some(v)))).then_some(())
    })
    .map(|_| format!("{}", want.iter().map(|(id, v)| format!("{id}{}", v.map(|v| format!("@{v}")).unwrap_or_default())).collect::<Vec<_>>().join(", ")))
    .ok_or_else(|| {
        let brief: Vec<String> = last.as_array().into_iter().flatten().map(|s| format!("{}={}/{}@{}", s["id"].as_str().unwrap_or("?"), s["state"].as_str().unwrap_or("?"), s["health"].as_str().unwrap_or("?"), s["version"].as_str().unwrap_or("?"))).collect();
        format!("not all running: [{}] (raw: {})", brief.join(", "), last.to_string().chars().take(200).collect::<String>())
    })
}

/// CM-BKP-1: SQL as starbase's own role in its database on the sim (`psql` in the provider's container, local socket).
fn starbase_sql(sql: &str) -> Result<String, String> {
    docker_out(&["exec", SIM, "docker", "exec", "bos-postgres", "psql", "-X", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-U", "starbase", "-d", "starbase", "-c", sql])
}

/// The marker rows written around the update (`before`, `after`), sorted.
fn marks() -> Result<String, String> {
    starbase_sql("SELECT coalesce(string_agg(v, ',' ORDER BY v), '') FROM bos_e2e_mark")
}

/// Starbase's migration level: `<rows in its *schema_history table>`, and whether C6f's V3 table exists.
fn schema_level() -> Result<(u64, bool), String> {
    let t = starbase_sql("SELECT table_schema || '.' || table_name FROM information_schema.tables WHERE table_name LIKE '%schema_history%' AND table_schema NOT IN ('pg_catalog', 'information_schema') ORDER BY 1 LIMIT 1")?;
    let Some((schema, table)) = t.split_once('.').filter(|_| t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')) else {
        return Err(format!("no schema history table in starbase's database ({t:?})"));
    };
    let rows = starbase_sql(&format!("SELECT count(*) FROM \"{schema}\".\"{table}\""))?.parse().map_err(|e| format!("{t}: {e}"))?;
    let v3 = starbase_sql("SELECT to_regclass('collection_write_only') IS NOT NULL")? == "t";
    Ok((rows, v3))
}

/// The plan sheet's backup line ("Backup before update: about 12.3 MB").
fn backup_line(plan: &Value) -> Option<String> {
    plan["changes"].as_array()?.iter().find(|c| c["kind"] == "backup").and_then(|c| c["text"].as_str()).map(str::to_string)
}

/// Starbase `/healthz` through Caddy on the sim, by its routed name (internal TLS: Caddy's own CA, so `-k`).
fn healthz_through_caddy() -> Result<String, String> {
    let host = format!("starbase.{DOMAIN}");
    let mut last = String::new();
    wait(90_000, || {
        let r = sim_exec(&format!("curl -sk -o /dev/null -w '%{{http_code}}' --max-time 5 --resolve {host}:443:127.0.0.1 https://{host}/healthz || true"));
        last = r.unwrap_or_else(|e| e);
        (last == "200").then_some(())
    })
    .map(|_| format!("https://{host}/healthz -> 200 via Caddy"))
    .ok_or_else(|| format!("https://{host}/healthz answered {last:?}"))
}

/// CM-E2E-1 bug: neither This PC's engine nor the manager's was given the cosign verifier, so every signed manifest of
/// the catalog was refused `image-signature` (found by this scenario). Both engine constructors must attach it.
#[test]
fn both_engines_check_image_signatures() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for f in ["battalion-desktop/src/services_host.rs", "bos-cloud-manager/src/services.rs"] {
        let src = std::fs::read_to_string(root.join(f)).unwrap();
        let at = src.find("fn engine<").or_else(|| src.find("fn engine(")).unwrap_or_else(|| panic!("{f}: no fn engine"));
        let engine = &src[at..];
        let body = &engine[..engine.find("
    }").unwrap_or(engine.len())];
        assert!(body.contains(".with_verifier(&COSIGN)"), "{f}: the engine is built without the cosign verifier");
        assert!(src.contains("CosignVerifier"), "{f}");
    }
}

#[test]
fn cloud_manager_prototype_end_to_end() {
    if std::env::var("BOS_CM_E2E").map(|v| v != "1").unwrap_or(true) {
        eprintln!("skipped: run scripts/cm-e2e.ps1 (BOS_CM_E2E=1)");
        return;
    }
    let parts = std::env::var("BOS_E2E_PARTS").unwrap_or_else(|_| "server,local".into());
    let catalog_url = env("BOS_E2E_CATALOG");
    let key_id = env("BOS_E2E_CATALOG_KEY_ID");
    let mut t = Table::default();

    // A sandboxed BattalionOS dir and keystore (never the owner's).
    let home = tempfile::tempdir().unwrap();
    let vault = KeyVault::open_with(&Paths::new(home.path()), &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
    vault.create("cm-e2e test passphrase").unwrap();
    let ssh_public = vault.status().ssh_public.unwrap();
    let rec = Arc::new(Recorder::default());
    let pc = LocalServices::open(home.path(), LocalServices::docker()).unwrap();
    pc.set_events(rec.clone());

    // 2. The local catalog: probe (untrusted, its signer offered), trust that key, add. Both parts use it.
    let catalog_ok = t.record("2 catalog probe/trust/add", (|| {
        let p = pc.catalog_probe(&catalog_url)?;
        if p["state"] != "untrusted" || !p["keyId"].as_str().is_some_and(|k| k.eq_ignore_ascii_case(&key_id)) {
            return Err(format!("probe: expected untrusted key {key_id}, got {p}"));
        }
        let tr = pc.catalog_trust(&key_id, p["publicKey"].as_str().ok_or("probe offered no publicKey")?, "BattalionOS local test key")?;
        let added = pc.catalog_add(&catalog_url, false)?;
        let cat = pc.catalog(THIS_PC)?;
        let ids: Vec<&str> = cat["entries"].as_array().map(|a| a.iter().filter_map(|e| e["id"].as_str()).collect()).unwrap_or_default();
        if !(ids.contains(&"starbase") && ids.contains(&"postgres") && ids.contains(&"caddy")) || cat["rejected"].as_array().is_some_and(|r| !r.is_empty()) {
            return Err(format!("catalog: {cat}"));
        }
        Ok(format!("probe untrusted {key_id}; trusted {}; added {} services ({ids:?})", tr["fingerprint"], added["services"]))
    })());

    if parts.contains("server") {
        server_part(&mut t, home.path(), vault.clone(), pc.clone(), &rec, catalog_ok, &ssh_public);
    }
    if parts.contains("local") {
        local_part(&mut t, &pc, &rec, catalog_ok);
    }

    println!("\n| step | result | detail |\n|---|---|---|");
    for (s, w, d) in &t.0 {
        println!("| {s} | {w} | {} |", d.replace('|', "/"));
    }
    assert!(t.passed(), "not every step passed (table above)");
}

fn server_part(t: &mut Table, home: &Path, vault: KeyVault, pc: Arc<LocalServices>, rec: &Recorder, catalog_ok: bool, ssh_public: &str) {
    let manager_image = env("BOS_E2E_MANAGER_IMAGE");
    let manager_next = env("BOS_E2E_MANAGER_NEXT");
    let cosign_pub = std::fs::read_to_string(env("BOS_E2E_COSIGN_PUB")).unwrap();
    let starbase_next = env("BOS_E2E_STARBASE_NEXT");
    let backup_image = env("BOS_E2E_BACKUP_IMAGE");

    // The desktop's os.json: the signed manager image and the key it must be signed with; This PC's backup helper.
    let os_path = home.join("os.json");
    let mut os: Value = std::fs::read(&os_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({}));
    os["services"]["managerImage"] = json!(manager_image);
    os["services"]["managerCosignKey"] = json!(cosign_pub);
    os["services"]["backupImage"] = json!(backup_image);
    os["services"]["backupCosignKey"] = json!(cosign_pub.trim());
    std::fs::write(&os_path, serde_json::to_vec_pretty(&os).unwrap()).unwrap();

    let (sim, port) = match Sim::start(ssh_public) {
        Ok(s) => s,
        Err(e) => {
            t.record("0 sim server up", Err(e));
            return;
        }
    };
    let _sim = sim;
    if !t.record("0 sim server up + registry proxy", Sim::registry().map(|_| format!("ssh 127.0.0.1:{port}, registry 127.0.0.1:18980 in the sim"))) {
        return;
    }

    let settings = RemoteSettings { status_connect_ms: 5_000, hello_wait_ms: 60_000, ..RemoteSettings::default() };
    let remote = Remote::open(home, vault, settings).unwrap();
    let rs = Arc::new(RemoteServices { remote, pc: pc.clone() });

    // 1. Add server: probe, TOFU pin, checks, manager install from the signed image (cosign checked), paired, online.
    let mut id = String::new();
    let added = t.record("1 add server (TOFU, checks, signed manager, paired, online)", (|| {
        let probe = rs.server_probe(&json!({"host": "127.0.0.1", "port": port, "user": "bos"}))?;
        let (pid, fp) = (probe["probeId"].as_str().unwrap_or("").to_string(), probe["hostKey"]["fingerprint"].as_str().unwrap_or("").to_string());
        let check = rs.server_trust(&json!({"probeId": pid, "fingerprint": fp}))?;
        if check["problems"].as_array().is_some_and(|p| !p.is_empty()) || check["manager"] != "none" {
            return Err(format!("checks: {check}"));
        }
        let a = rs.server_install(&json!({"probeId": pid, "name": "E2E Sim"}))?;
        id = a["target"]["id"].as_str().ok_or(format!("no target id: {a}"))?.to_string();
        let tg = targets_of(&rs, &id).ok_or("not listed")?;
        if tg["reachable"] != true || tg["server"]["pairing"] != "paired" {
            return Err(format!("target: {tg}"));
        }
        let img = sim_exec("docker inspect battalion-cloud-manager --format '{{.Image}}'")?;
        Ok(format!("pinned {fp}; checks ok ({} MB, docker {}); manager {img} v{}; paired, online", check["memoryMb"], check["docker"], tg["server"]["managerVersion"]))
    })());
    // The cosign gate: the same install refuses an image signed by another key, before anything reaches a server.
    t.record("1b manager image with a wrong cosign key is refused", (|| {
        let other = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEWCeMSQ8bBbMRM5f6mRgxg1shqI8Y\nyQmF+nHk/K6uCs3w0bR8iDgCZwFf0cyEtBvs7zw9KJUxxuqYB3EDV0m1Wg==\n-----END PUBLIC KEY-----\n";
        let img = battalion_services_remote::SignedRegistryImage::parse(&manager_image, other).ok_or("parse")?;
        match battalion_services_remote::ImageSource::image(&img, 1 << 20) {
            Err(e) if e.starts_with("image-signature:") => Ok(e),
            Err(e) => Err(format!("refused for another reason: {e}")),
            Ok(_) => Err("an image checked against the wrong key was accepted".into()),
        }
    })());
    if !added {
        return;
    }

    // 4a. settings.set (signed): the server's domain and Caddy's internal CA, before anything is routed.
    let settings_ok = t.record("4 settings.set domain + edgeTls=internal (signed)", (|| {
        let a = rs.settings_set(&id, "domain", &json!(DOMAIN))?;
        let b = rs.settings_set(&id, "edgeTls", &json!("internal"))?;
        // CM-BKP-1: the server's backup helper (digest-pinned, cosign-checked before each snapshot).
        rs.settings_set(&id, "backupImage", &json!(backup_image))?;
        rs.settings_set(&id, "backupCosignKey", &json!(cosign_pub.trim()))?;
        let bad = rs.settings_set(&id, "controlPublicKey", &json!("x"));
        if bad.is_ok() {
            return Err("an unsettable key was accepted".into());
        }
        Ok(format!("{a} {b}; backupImage + backupCosignKey set; unsettable key refused ({})", bad.unwrap_err()))
    })());

    // 3. StarbaseCMS + Postgres behind Caddy, /healthz through Caddy.
    let installed = catalog_ok
        && settings_ok
        && t.record("3 install caddy + starbase(+postgres), healthz via Caddy", (|| {
            plan_apply(&rs, &pc, rec, json!({"target": id, "op": "install", "service": "caddy", "version": "2.9.1"}), 300_000)?;
            let plan = plan_apply(&rs, &pc, rec, json!({"target": id, "op": "install", "service": "starbase", "version": "0.1.0"}), 600_000)?;
            let running = all_running(&rs, &id, &[("caddy", None), ("postgres", None), ("starbase", Some("0.1.0"))], 180_000)?;
            let h = healthz_through_caddy()?;
            Ok(format!("{running}; {h}; plan changes {}", plan["changes"].as_array().map(|a| a.len()).unwrap_or(0)))
        })());

    // 5. Update starbase to the second signed tag (a data migration: snapshot first), then roll back (restore). A row
    // written before the update must be there after the rollback; a row written after the update must be gone.
    if installed {
        let level = std::cell::RefCell::new(None::<u64>);
        let upd = t.record(&format!("5a update starbase -> {starbase_next} (snapshot first)"), (|| {
            starbase_sql("CREATE TABLE IF NOT EXISTS bos_e2e_mark (v text); DELETE FROM bos_e2e_mark; INSERT INTO bos_e2e_mark VALUES ('before')")?;
            let (h0, v3) = schema_level()?;
            if v3 {
                return Err("0.1.0 (C6c) already has collection_write_only: the update pair is not C6c -> C6f".into());
            }
            let plan = plan_apply(&rs, &pc, rec, json!({"target": id, "op": "update", "service": "starbase"}), 600_000)?;
            let line = backup_line(&plan).ok_or(format!("the update plan shows no backup: {plan}"))?;
            if !line.starts_with("Backup before update: about ") {
                return Err(format!("the backup line has no size estimate: {line:?}"));
            }
            let r = all_running(&rs, &id, &[("starbase", Some(&starbase_next))], 180_000)?;
            let snaps = sim_exec(&format!("docker run --rm -v battalion-backups:/b:ro {backup_image} ls /b/starbase"))?;
            if snaps.lines().count() != 1 {
                return Err(format!("expected one snapshot of starbase, found [{snaps}]"));
            }
            let (h1, v3) = schema_level()?;
            if !(v3 && h1 > h0) {
                return Err(format!("C6f did not migrate: history {h0} -> {h1}, collection_write_only {v3}"));
            }
            starbase_sql("INSERT INTO bos_e2e_mark VALUES ('after')")?;
            *level.borrow_mut() = Some(h0);
            Ok(format!("{r}; plan: {line:?}; snapshot {snaps}; migrated: history {h0} -> {h1}, V3 table present; marks now [{}]; {}", marks()?, healthz_through_caddy()?))
        })());
        if upd {
            t.record("5b rollback starbase -> 0.1.0 (restore)", (|| {
                let plan = plan_apply(&rs, &pc, rec, json!({"target": id, "op": "rollback", "service": "starbase"}), 600_000)?;
                if !plan["changes"].as_array().is_some_and(|c| c.iter().any(|c| c["kind"] == "restore")) {
                    return Err(format!("the rollback plan restores nothing: {plan}"));
                }
                let r = all_running(&rs, &id, &[("starbase", Some("0.1.0"))], 180_000)?;
                let m = marks()?;
                if m != "before" {
                    return Err(format!("after the restore the marks are [{m}], expected [before]"));
                }
                let (h, v3) = schema_level()?;
                let h0 = level.borrow().ok_or("no level recorded before the update")?;
                if h != h0 || v3 {
                    return Err(format!("schema not back at the C6c level: history {h} (was {h0}), collection_write_only {v3}"));
                }
                Ok(format!("{r}; restored: marks [{m}] (the 'after' row is gone), history back at {h}, no V3 table; {}", healthz_through_caddy()?))
            })());
        } else {
            t.skip("5b rollback starbase -> 0.1.0", "the update failed");
        }
        // The same update/rollback seam on a service whose update needs no snapshot (caddy N+1, a trivial retag).
        let caddy_next = env("BOS_E2E_CADDY_NEXT");
        let upd = t.record(&format!("5c update caddy -> {caddy_next}"), (|| {
            plan_apply(&rs, &pc, rec, json!({"target": id, "op": "update", "service": "caddy"}), 600_000)?;
            let r = all_running(&rs, &id, &[("caddy", Some(&caddy_next))], 180_000)?;
            Ok(format!("{r}; {}", healthz_through_caddy()?))
        })());
        if upd {
            t.record("5d rollback caddy -> 2.9.1", (|| {
                plan_apply(&rs, &pc, rec, json!({"target": id, "op": "rollback", "service": "caddy"}), 600_000)?;
                let r = all_running(&rs, &id, &[("caddy", Some("2.9.1"))], 180_000)?;
                Ok(format!("{r}; {}", healthz_through_caddy()?))
            })());
        } else {
            t.skip("5d rollback caddy -> 2.9.1", "the update failed");
        }
    } else {
        t.skip("5 update/rollback", "nothing installed");
    }

    // 6. manager.update: a re-signed manager build by takeover; the services stay up.
    t.record("6 manager.update takeover, services stay up", (|| {
        let release_key = DeviceKey::generate().map_err(|e| e.to_string())?;
        rs.settings_set(&id, "managerReleaseKey", &json!(release_key.public_line()))?;
        let (reference, digest) = manager_next.split_once('@').ok_or("BOS_E2E_MANAGER_NEXT is not ref@digest")?;
        let manifest = json!({
            "schema": 1, "id": "battalion-cloud-manager", "name": "BattalionOS Cloud Manager", "version": "0.1.1", "publisher": "SuperiorSoft",
            "image": {"ref": reference, "digest": digest, "platforms": ["linux/amd64"]}, "health": {"exec": ["/bos-cloud-manager", "hello"]},
        })
        .to_string();
        let sig = release_key.sign_with(manifest.as_bytes(), "bos-test manager release", "signature from bos-test");
        let before = sim_exec("docker inspect battalion-cloud-manager --format '{{.Image}}'")?;
        let r = rs.manager_update(&id, &manifest, &sig)?;
        let mut last = String::new();
        wait(240_000, || {
            last = sim_exec("docker inspect battalion-cloud-manager --format '{{.Image}} {{.State.Running}}'").unwrap_or_default();
            (!last.starts_with(&before) && last.ends_with("true") && sim_exec("docker ps -a --format '{{.Names}}' | grep -c -x -e battalion-cloud-manager-prev -e battalion-cloud-manager-watchdog || true").ok()? == "0").then_some(())
        })
        .ok_or(format!("no committed takeover: manager {last}; answer {r}"))?;
        let tg = wait(60_000, || targets_of(&rs, &id).filter(|t| t["reachable"] == true && t["server"]["pairing"] == "paired")).ok_or("not online after the takeover")?;
        let running = all_running(&rs, &id, &[("caddy", None), ("postgres", None), ("starbase", None)], 60_000)?;
        Ok(format!("{r}; manager now {last}; online v{}; {running}; {}", tg["server"]["managerVersion"], healthz_through_caddy()?))
    })());

    // 7. Remove the services, then the server; the sim keeps nothing of them.
    t.record("7 remove services, remove server, sim clean", (|| {
        for s in ["starbase", "postgres", "caddy"] {
            plan_apply(&rs, &pc, rec, json!({"target": id, "op": "remove", "service": s, "deleteData": true}), 300_000).map_err(|e| format!("remove {s}: {e}"))?;
        }
        let list = rs.list(&id)?;
        if list.as_array().is_some_and(|a| !a.is_empty()) {
            return Err(format!("still listed: {list}"));
        }
        let left = sim_exec(&format!("docker ps -a --format '{{{{.Names}}}}' | grep -v -x -e battalion-cloud-manager -e {SIM_REGISTRY} || true"))?;
        let vols = sim_exec("docker volume ls -q | grep '^bos-' || true")?;
        if !left.is_empty() || !vols.is_empty() {
            return Err(format!("left on the sim: containers [{left}] volumes [{vols}]"));
        }
        rs.server_remove(&id)?;
        if targets_of(&rs, &id).is_some() {
            return Err("the server is still listed".into());
        }
        let kh = std::fs::read_to_string(home.join("ssh").join("known_hosts")).unwrap_or_default();
        if kh.contains(&format!("[127.0.0.1]:{port}")) {
            return Err("its host key is still pinned".into());
        }
        Ok("3 services removed with their data; no bos-* container or volume left; server forgotten, host key unpinned".into())
    })());
}

fn local_part(t: &mut Table, pc: &Arc<LocalServices>, rec: &Recorder, catalog_ok: bool) {
    if !catalog_ok {
        t.skip("8 This PC install/remove postgres", "the catalog was not added");
        return;
    }
    t.record("8 This PC (Docker Desktop): install + remove postgres", (|| {
        if docker_ok(&["container", "inspect", "bos-postgres"]) {
            return Err("a container bos-postgres already exists on this PC; not touching it".into());
        }
        let req = json!({"target": THIS_PC, "op": "install", "service": "postgres"});
        let plan = pc.plan(&req)?;
        let mut a = req.clone();
        a["planSha256"] = plan["planSha256"].clone();
        let rid = pc.apply(&a)?["rid"].as_str().ok_or("no rid")?.to_string();
        rec.wait_done(&rid, 600_000)?;
        let mut last = Value::Null;
        wait(120_000, || {
            last = pc.list(THIS_PC).ok()?;
            service_state(&last, "postgres").is_some_and(|(s, _)| s == "running").then_some(())
        })
        .ok_or(format!("postgres not running on This PC: {last}"))?;
        let rm = json!({"target": THIS_PC, "op": "remove", "service": "postgres", "deleteData": true});
        let plan = pc.plan(&rm)?;
        let mut a = rm.clone();
        a["planSha256"] = plan["planSha256"].clone();
        let rid = pc.apply(&a)?["rid"].as_str().ok_or("no rid")?.to_string();
        rec.wait_done(&rid, 300_000)?;
        if docker_ok(&["container", "inspect", "bos-postgres"]) {
            return Err("bos-postgres is still on this PC after remove".into());
        }
        Ok("installed from the local catalog (signed, digest-pinned), running, removed with its data".into())
    })());
}
