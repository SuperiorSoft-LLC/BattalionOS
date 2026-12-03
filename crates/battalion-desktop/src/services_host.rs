// SPDX-License-Identifier: MPL-2.0
//! CM-A7 (CLOUD-MANAGER.md 1.1, 3.3, 8.1): the embedded Cloud Manager engine for the target "This PC". No window here: the
//! Tauri commands (`os_frame_services`, `commands.rs`) call this, and the tests drive it on the engine's fake runtime.
//!
//! - **Docker Desktop.** The runtime is Docker Desktop's named pipe (or `/var/run/docker.sock`), reached through
//!   `battalion-docker`. Not answering is a normal state: This PC is listed as not reachable with one fixed sentence, and
//!   when Docker Desktop is installed but not running "Start Docker Desktop" is offered ([`LocalServices::docker_start`]).
//! - **Reconcile at start** ([`LocalServices::reconcile`]): settle a transaction a crash left open (the engine's journal),
//!   read every installed service's container and record what it really is, and report containers that carry this
//!   engine's labels but that no state names (never deleted: the engine removes nothing it cannot prove it made).
//! - **Events** ([`Events`]): `os://services-progress`, `os://services-done` and `os://services-changed`, which the shell
//!   passes to the Services app's frame as `os_services_progress` / `os_services_done` / `os_services_changed`. A watcher
//!   thread follows Docker's events (die, health, oom) for this engine's containers and says "changed".
//! - **State** (section 3.3): `<home>/services/local/` is This PC's engine state (the `/state` layout), `<home>/services/
//!   targets.json` the servers (phase B), and `os.json` `"services"` the settings, each with a default.
//!
//! - **Catalogs** (CM-A7b, design 7.5): sources are read through `battalion_services::catalogs`: signed by a key in the
//!   trust list `<home>/trust/catalog-keys.json`, minisign-verified, the last good copy kept under
//!   `<home>/services/local/catalog/`. An unsigned local file is read only when the person added it with the warning
//!   (`os.json` `services.unsignedSources`).
//! - **Update and rollback** (CM-A7b): `update` (automatic rollback inside the engine) and the manual `rollback` go
//!   through plan, then apply with the plan's hash, like install and remove.
//! - **Settings** (CM-A7b): `settings.set` of `battalion_services_api::settings::SETTABLE` keys into `os.json`
//!   `"services"`, audited. Only the Services app (the admin of This PC) can call it.
//!
//! Answers have the shapes of the Services app's `apps/services/src/types.ts`; an error is `"<code>: <one sentence>"`.

use crate::services_calls::THIS_PC;
use battalion_services::catalogs::{self, AutoFetch, CatalogRefusal, CatalogStore, LoadOpts, Signer, TrustList};
use battalion_services::executor::{Engine, InstallRequest, UpdateAllow, UpdateOutcome, UpdateRequest};
use battalion_services::planner::Target;
use battalion_services::resolver::{Catalog as _, MemoryCatalog};
use battalion_services::state::StateStore;
use battalion_services_api::command::{AuditLine, ServiceState};
use battalion_services_api::manifest::PortRef;
use battalion_services_api::names;
use battalion_services_api::plan::{BindingAction, ContainerAction, SecretAction, VolumeAction};
use battalion_services_api::runtime::{ContainerInspect, ContainerStatus, HealthStatus, ListFilter, LogOptions, LogSource};
use battalion_services_api::{ContainerRuntime, Plan, Refusal, ServiceManifest};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where the shell's events go (Tauri's `emit` in the app, a recorder in tests).
pub trait Events: Send + Sync {
    fn emit(&self, host_event: &str, payload: Value);
}

/// Opens a runtime: Docker in the app, the fake in tests.
pub type Connect = Box<dyn Fn() -> Result<Arc<dyn ContainerRuntime>, String> + Send + Sync>;

/// The `os.json` `"services"` numbers this host reads (missing keys default, unknown keys are ignored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSettings {
    /// `watchRetryMs`: how long the event watcher waits before it tries Docker again.
    pub watch_retry_ms: u64,
    /// `logTailDefault` / `logTailMax`: log lines a read answers.
    pub log_tail_default: u64,
    pub log_tail_max: u64,
    /// `dockerStartWaitMs`: how long after "Start Docker Desktop" the host watches for it to answer.
    pub docker_start_wait_ms: u64,
    /// `reserveMb`: memory kept for Docker itself, out of the plan's fit check.
    pub reserve_mb: u64,
    /// `dockerDesktopPath`: Docker Desktop's program, when not at its usual place.
    pub docker_desktop_path: Option<PathBuf>,
    /// `domain`: This PC's `${target.domain}` (`auto` routes become `<id>.<domain>`); `""` = none.
    pub domain: Option<String>,
}

impl Default for HostSettings {
    fn default() -> Self {
        HostSettings { watch_retry_ms: 5_000, log_tail_default: 200, log_tail_max: 5_000, docker_start_wait_ms: 120_000, reserve_mb: 256, docker_desktop_path: None, domain: Some("localhost".into()) }
    }
}

impl HostSettings {
    pub fn from_section(s: &Map<String, Value>) -> HostSettings {
        let d = HostSettings::default();
        let n = |k: &str, def: u64| s.get(k).and_then(Value::as_u64).unwrap_or(def);
        HostSettings {
            watch_retry_ms: n("watchRetryMs", d.watch_retry_ms).max(100),
            log_tail_default: n("logTailDefault", d.log_tail_default).max(1),
            log_tail_max: n("logTailMax", d.log_tail_max).max(1),
            docker_start_wait_ms: n("dockerStartWaitMs", d.docker_start_wait_ms),
            reserve_mb: n("reserveMb", d.reserve_mb),
            docker_desktop_path: s.get("dockerDesktopPath").and_then(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from),
            domain: match s.get("domain").and_then(Value::as_str) {
                Some(d) => (!d.is_empty()).then(|| d.to_string()),
                None => d.domain,
            },
        }
    }
}

/// What the start reconcile did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reconciled {
    /// Transactions a crash left open, settled: `(subject, outcome)` (`install-undone`, `remove-finished`).
    pub recovered: Vec<(String, String)>,
    /// Services whose recorded state changed to what their container is: `(id, from, to)`.
    pub updated: Vec<(String, String, String)>,
    /// Containers with this engine's labels that no installed service names. Reported, never removed.
    pub orphans: Vec<String>,
}

const NOT_YET_SERVERS: &str = "not_available: servers are connected in a later version of BattalionOS";
const DOCKER_DOWN: &str = "Docker Desktop is not running.";
const DOCKER_MISSING: &str = "Docker Desktop is not installed on this PC.";
/// The actor this PC's own writes are audited as (the embedded form trusts the OS: `LocalTrust`).
const ACTOR: &str = "this-pc";

fn refusal(r: Refusal) -> String {
    format!("{}: {}", r.code(), r.message())
}

fn io_err<E: std::fmt::Display>(e: E) -> String {
    eprintln!("services: {e}");
    refusal(Refusal::Internal)
}

/// The engine's image signature check (`battalion-cosign` over the registry v2 API).
static COSIGN: battalion_services::cosign::CosignVerifier = battalion_services::cosign::CosignVerifier;

/// The embedded engine of This PC and what it needs around it.
pub struct LocalServices {
    home: PathBuf,
    state: StateStore,
    connect: Connect,
    rt: Mutex<Option<Arc<dyn ContainerRuntime>>>,
    events: Mutex<Option<Arc<dyn Events>>>,
    /// The last Docker reachability the watcher reported, so "changed" is said once per change.
    up: Mutex<Option<bool>>,
}

impl LocalServices {
    /// The engine over `<home>/services/local/`, reaching Docker with `connect`.
    pub fn open(home: &Path, connect: Connect) -> Result<Arc<LocalServices>, String> {
        let state = StateStore::open(home.join("services").join("local")).map_err(io_err)?;
        Ok(Arc::new(LocalServices { home: home.to_path_buf(), state, connect, rt: Mutex::new(None), events: Mutex::new(None), up: Mutex::new(None) }))
    }

    /// Docker Desktop (or the platform's engine) as the runtime.
    pub fn docker() -> Connect {
        Box::new(|| battalion_docker::DockerRuntime::connect_local().map(|r| Arc::new(r) as Arc<dyn ContainerRuntime>).map_err(|e| e.to_string()))
    }

    pub fn set_events(&self, events: Arc<dyn Events>) {
        *self.events.lock().unwrap_or_else(|p| p.into_inner()) = Some(events);
    }

    pub fn state(&self) -> &StateStore {
        &self.state
    }

    pub(crate) fn emit(&self, host_event: &str, payload: Value) {
        if let Some(e) = self.events.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            e.emit(host_event, payload);
        }
    }

    fn changed(&self) {
        self.emit(crate::services_calls::HOST_CHANGED, json!({"target": THIS_PC}));
    }

    /// CM-B4: "changed" for a server target (`""`: the targets list itself).
    pub(crate) fn changed_target(&self, target: &str) {
        self.emit(crate::services_calls::HOST_CHANGED, json!({"target": target}));
    }

    /// CM-B4: the verified manifests of every catalog source (a server's plan carries them from here).
    pub(crate) fn engine_catalog(&self) -> MemoryCatalog {
        self.load_catalog().1
    }

    pub(crate) fn os_section(&self) -> Map<String, Value> {
        let v: Option<Value> = battalion_host::store::read_json(&self.home.join("os.json")).ok().flatten();
        v.and_then(|v| v.get("services").and_then(Value::as_object).cloned()).unwrap_or_default()
    }

    pub fn settings(&self) -> HostSettings {
        HostSettings::from_section(&self.os_section())
    }

    /// Docker Desktop's program when it is installed (the setting, else its usual place).
    pub fn docker_desktop(&self) -> Option<PathBuf> {
        if let Some(p) = self.settings().docker_desktop_path {
            return p.is_file().then_some(p);
        }
        docker_desktop_default().filter(|p| p.is_file())
    }

    /// The runtime when it answers. A dead connection is dropped so the next call connects again.
    fn runtime(&self) -> Result<Arc<dyn ContainerRuntime>, String> {
        let mut slot = self.rt.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(rt) = slot.clone() {
            if rt.info().is_ok() {
                return Ok(rt);
            }
            *slot = None;
        }
        let rt = (self.connect)().map_err(|_| format!("runtime-down: {DOCKER_DOWN}"))?;
        rt.info().map_err(|_| format!("runtime-down: {DOCKER_DOWN}"))?;
        *slot = Some(rt.clone());
        Ok(rt)
    }

    fn engine_target(&self) -> Target {
        let s = self.settings();
        Target { domain: s.domain, reserve_mb: s.reserve_mb, edge_network: None }
    }

    /// The engine over `rt`, with the numbers of `os.json` `"services"` (the desktop's form of `manager.json` settings)
    /// and the cosign verifier (without it every signed manifest was refused `image-signature`; CM-E2E-1).
    /// CM-BKP-1: with the backup helper of `services.backupImage` / `backupCosignKey` / `keepBackups`, when set (an
    /// update that needs a snapshot is refused `no-snapshot` without one).
    fn engine<'a>(&'a self, rt: &'a dyn ContainerRuntime) -> Result<Engine<'a>, String> {
        let section = self.os_section();
        let settings = battalion_services::EngineSettings::from_settings(&section);
        let engine = Engine::new(rt, &self.state, self.engine_target()).map_err(refusal)?.with_settings(settings).with_verifier(&COSIGN);
        Ok(match battalion_services::BackupConfig::from_settings(&section) {
            Ok(Some(cfg)) => engine.with_backups(cfg),
            Ok(None) => engine,
            Err(why) => {
                eprintln!("services: no backups: {why}");
                engine
            }
        })
    }

    fn check_target(target: &str) -> Result<(), String> {
        if target == THIS_PC {
            Ok(())
        } else if target.is_empty() {
            Err("bad_args: name a target".into())
        } else {
            Err(NOT_YET_SERVERS.into())
        }
    }

    // ---------------------------------------------------------------- reconcile

    /// The start reconcile (section 1.1): settle what a crash left open, record each service's real state, report orphans.
    /// Docker not answering is not an error: there is nothing to reconcile against yet, and the watcher runs it again
    /// when Docker comes up.
    pub fn reconcile(&self) -> Result<Reconciled, String> {
        let rt = self.runtime()?;
        let engine = self.engine(&*rt)?;
        let mut out = Reconciled { recovered: engine.recover().map_err(refusal)?.into_iter().map(|r| (r.subject, r.outcome)).collect(), ..Reconciled::default() };
        let _lock = self.state.lock().map_err(refusal)?;
        let instance = self.state.instance_id().map_err(io_err)?;
        let installed = self.state.installed_all().map_err(io_err)?;
        for (id, mut inst, _) in installed.iter().cloned() {
            let live = inspect_service(&*rt, &id, &inst.container_id);
            let to = live_state(&inst.state, live.as_ref());
            if to != inst.state {
                out.updated.push((id.clone(), state_name(&inst.state), state_name(&to)));
                inst.state = to;
                if let Some(c) = &live {
                    inst.container_id = c.id.clone();
                }
                self.state.write_installed(&id, &inst).map_err(io_err)?;
            }
        }
        let known: Vec<String> = installed.iter().map(|(id, _, _)| names::container(id)).collect();
        let mut labels = battalion_services_api::runtime::Labels::new();
        labels.insert(names::LABEL_MANAGED.into(), "true".into());
        labels.insert(names::LABEL_INSTANCE.into(), instance);
        for c in rt.list(&ListFilter { all: true, labels }).map_err(|e| refusal(e.refusal()))? {
            let name = c.name.trim_start_matches('/').to_string();
            // A container a running transaction renames (`-next`, `-prev`) belongs to its service.
            let base = name.trim_end_matches("-next").trim_end_matches("-prev");
            if !known.iter().any(|k| k == base) {
                out.orphans.push(name);
            }
        }
        if !(out.recovered.is_empty() && out.updated.is_empty()) {
            self.changed();
        }
        Ok(out)
    }

    /// Follow Docker for as long as the process lives: reconcile each time it comes up, say "changed" when it goes or comes
    /// and on each event of this engine's containers. One thread; it waits `watchRetryMs` between tries.
    pub fn spawn_watcher(self: &Arc<Self>) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("services-watch".into()).spawn(move || loop {
            match me.runtime() {
                Ok(rt) => {
                    if me.set_up(true) {
                        if let Err(e) = me.reconcile() {
                            eprintln!("services: reconcile: {e}");
                        }
                        me.changed();
                    }
                    let instance = me.state.instance_id().unwrap_or_default();
                    if let Ok(stream) = rt.events() {
                        for ev in stream {
                            match ev {
                                Ok(ev) if names::owned_by(&ev.labels, &instance) => me.changed(),
                                Ok(_) => {}
                                Err(_) => break,
                            }
                        }
                    }
                    // The stream ended: Docker stopped or the connection dropped. The next turn finds out which.
                    *me.rt.lock().unwrap_or_else(|p| p.into_inner()) = None;
                }
                Err(_) => {
                    if me.set_up(false) {
                        me.changed();
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(me.settings().watch_retry_ms));
        });
    }

    /// Record Docker's reachability; true when it changed.
    fn set_up(&self, up: bool) -> bool {
        let mut slot = self.up.lock().unwrap_or_else(|p| p.into_inner());
        let changed = *slot != Some(up);
        *slot = Some(up);
        changed
    }

    // ---------------------------------------------------------------- targets

    /// This PC (Docker Desktop's state) and the servers of `targets.json` (listed, not connected yet: phase B).
    pub fn targets(&self) -> Value {
        let desktop = self.docker_desktop();
        let mut local = json!({"id": THIS_PC, "label": "This PC", "kind": "local"});
        match self.runtime().and_then(|rt| rt.info().map_err(|e| e.to_string())) {
            Ok(info) => {
                local["reachable"] = json!(true);
                local["runtime"] = json!({
                    "engine": if desktop.is_some() { "Docker Desktop" } else { "Docker Engine" },
                    "version": info.engine_version, "os": info.os, "arch": info.arch, "memoryMb": info.total_memory_mb,
                });
                local["docker"] = json!({"installed": true, "running": true, "canStart": false});
            }
            Err(_) => {
                local["reachable"] = json!(false);
                local["reason"] = json!(if desktop.is_some() { DOCKER_DOWN } else { DOCKER_MISSING });
                local["docker"] = json!({"installed": desktop.is_some(), "running": false, "canStart": desktop.is_some()});
            }
        }
        let mut out = vec![local];
        let saved: Option<Vec<Value>> = battalion_host::store::read_json(&self.home.join("services").join("targets.json")).ok().flatten();
        for t in saved.unwrap_or_default() {
            let kind = t.get("kind").and_then(Value::as_str).unwrap_or("ssh");
            let Some(id) = t.get("id").and_then(Value::as_str).filter(|i| *i != THIS_PC && kind != "local") else { continue };
            let s = |k: &str| t.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            out.push(json!({
                "id": id, "label": t.get("label").and_then(Value::as_str).unwrap_or(id), "kind": kind, "reachable": false,
                "reason": "Servers are connected in a later version of BattalionOS.", "comingSoon": kind == "droplet",
                "server": {"host": s("host"), "port": t.get("port").and_then(Value::as_u64).unwrap_or(22), "user": s("user"),
                           "hostKeyFingerprint": s("hostKeyPin"), "pairing": "unpaired"},
            }));
        }
        Value::Array(out)
    }

    /// "Start Docker Desktop": start its program (it shows its own window and asks the person what it needs), then watch
    /// for it to answer for `dockerStartWaitMs` and say "changed" when it does.
    pub fn docker_start(self: &Arc<Self>) -> Result<Value, String> {
        if self.runtime().is_ok() {
            return Ok(json!({"started": false, "running": true}));
        }
        let exe = self.docker_desktop().ok_or_else(|| format!("not_available: {DOCKER_MISSING}"))?;
        std::process::Command::new(&exe).spawn().map_err(|e| {
            eprintln!("services: start {}: {e}", exe.display());
            "upstream: Docker Desktop did not start; start it from the Start menu".to_string()
        })?;
        let me = self.clone();
        let wait = Duration::from_millis(self.settings().docker_start_wait_ms);
        let poll = Duration::from_millis(self.settings().watch_retry_ms.min(2_000));
        let _ = std::thread::Builder::new().name("services-docker-start".into()).spawn(move || {
            let until = Instant::now() + wait;
            while Instant::now() < until {
                std::thread::sleep(poll);
                if me.runtime().is_ok() {
                    if me.set_up(true) {
                        let _ = me.reconcile();
                    }
                    me.changed();
                    return;
                }
            }
        });
        Ok(json!({"started": true, "running": false}))
    }

    // ---------------------------------------------------------------- reads

    /// `services.list`: each installed service as the page draws it, its state read from its container.
    pub fn list(&self, target: &str) -> Result<Value, String> {
        Self::check_target(target)?;
        let rt = self.runtime()?;
        let bindings = self.state.bindings().map_err(io_err)?;
        let catalog = self.load_catalog().1;
        let mut out = Vec::new();
        for (id, inst, m) in self.state.installed_all().map_err(io_err)? {
            let live = inspect_service(&*rt, &id, &inst.container_id);
            let state = live_state(&inst.state, live.as_ref());
            let (state_text, reason) = page_state(&state, live.as_ref());
            let health = live.as_ref().map_or("none", |c| health_name(c.health));
            let newest = catalog.versions(&m.id).into_iter().map(|v| v.version).filter_map(|v| battalion_app_api::Version::parse(&v).map(|p| (p, v))).max_by(|a, b| a.0.cmp(&b.0));
            let available = newest.filter(|(p, _)| battalion_app_api::Version::parse(&inst.version).is_some_and(|cur| p > &cur)).map(|(_, v)| v);
            let mut s = json!({
                "id": id, "name": m.name, "version": inst.version, "state": state_text, "health": health,
                "memoryMb": 0, "usedBy": bindings.iter().filter(|b| b.provider == id).map(|b| b.dependent.clone()).collect::<Vec<_>>(),
                "depends": bindings.iter().filter(|b| b.dependent == id).map(|b| b.provider.clone()).collect::<Vec<_>>(),
                "image": {"ref": m.image.reference, "digest": inst.image_digest, "signedBy": signed_by(&m)},
                "settings": settings_of(&m),
            });
            let o = s.as_object_mut().expect("object");
            if let Some(p) = &m.publisher {
                o.insert("publisher".into(), json!(p));
            }
            if let Some(r) = reason {
                o.insert("reason".into(), json!(r));
            }
            if let Some(u) = live.as_ref().and_then(|c| web_url(&m, c)) {
                o.insert("url".into(), json!(u));
            }
            if let Some(mb) = m.resources.as_ref().and_then(|r| r.memory_mb) {
                o.insert("memoryLimitMb".into(), json!(mb));
            }
            if let Some(v) = available {
                o.insert("available".into(), json!(v));
            }
            if let Some(p) = &inst.previous {
                o.insert("previous".into(), json!(p.version));
            }
            out.push(s);
        }
        Ok(Value::Array(out))
    }

    /// A service's last log lines (`tail`, bounded by `logTailMax`).
    pub fn logs(&self, target: &str, service: &str, tail: Option<u64>) -> Result<Value, String> {
        Self::check_target(target)?;
        let s = self.settings();
        let rt = self.runtime()?;
        let inst = self.state.installed(service).map_err(io_err)?.ok_or_else(|| refusal(Refusal::UnknownService))?;
        let id = if inst.container_id.is_empty() { names::container(service) } else { inst.container_id };
        let opts = LogOptions { since: None, tail: Some(tail.unwrap_or(s.log_tail_default).min(s.log_tail_max)), follow: false };
        let mut out = Vec::new();
        for l in rt.logs(&id, &opts).map_err(|e| refusal(e.refusal()))? {
            let l = l.map_err(|e| refusal(e.refusal()))?;
            out.push(json!({"at": iso_ms(l.at), "stream": if l.source == LogSource::Stderr { "stderr" } else { "stdout" }, "text": l.text}));
        }
        Ok(Value::Array(out))
    }

    /// The audit log of This PC (both sides: on This PC the device and the engine keep the same log), with its chain check.
    pub fn audit(&self, target: &str) -> Result<Value, String> {
        Self::check_target(target)?;
        let lines = self.state.audit().map_err(io_err)?;
        let chain = match self.state.audit_verify().map_err(io_err)? {
            Ok(()) => json!({"ok": true}),
            Err(seq) => json!({"ok": false, "brokenAt": seq}),
        };
        let entries: Vec<Value> = lines.iter().map(audit_entry).collect();
        Ok(json!({"entries": entries, "chain": chain}))
    }

    /// Containers on This PC this engine does not manage, read-only (adopting them is a later slice).
    pub fn adoptable(&self, target: &str) -> Result<Value, String> {
        Self::check_target(target)?;
        let rt = self.runtime()?;
        let instance = self.state.instance_id().map_err(io_err)?;
        let mut out = Vec::new();
        for c in rt.list(&ListFilter { all: true, labels: Default::default() }).map_err(|e| refusal(e.refusal()))? {
            if names::owned_by(&c.labels, &instance) || c.labels.contains_key(names::LABEL_MANAGED) {
                continue;
            }
            let Ok(i) = rt.inspect(&c.id) else { continue };
            let compose = match (i.labels.get("com.docker.compose.project"), i.labels.get("com.docker.compose.service")) {
                (Some(p), Some(s)) => json!({"project": p, "service": s}),
                _ => Value::Null,
            };
            let mut v = json!({
                "id": i.id, "name": i.name.trim_start_matches('/'), "image": {"ref": i.image, "digest": i.image_digest},
                "state": container_state(i.status), "health": health_name(i.health),
                "ports": i.ports.iter().map(|p| match (p.host_ip.as_deref(), p.host_port) {
                    (ip, Some(h)) => format!("{}:{h}->{}/{}", ip.unwrap_or("0.0.0.0"), p.container, p.protocol),
                    _ => format!("{}/{}", p.container, p.protocol),
                }).collect::<Vec<_>>(),
                "mounts": i.mounts.iter().map(|m| json!({"source": m.source, "target": m.target, "bind": m.kind == "bind"})).collect::<Vec<_>>(),
                "networks": i.networks, "created": "",
                "envNames": i.env.iter().filter_map(|e| e.split('=').next()).collect::<Vec<_>>(),
                "watchOnly": "Adopting containers comes in a later version of BattalionOS.",
            });
            if !compose.is_null() {
                v["compose"] = compose;
            }
            out.push(v);
        }
        Ok(Value::Array(out))
    }

    // ---------------------------------------------------------------- catalog

    /// A text list of `os.json` `"services"` (`sources`, `unsignedSources`).
    fn os_list(&self, key: &str) -> Vec<String> {
        self.os_section().get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
    }

    /// The catalog sources of `os.json` `services.sources`.
    fn sources(&self) -> Vec<String> {
        self.os_list("sources")
    }

    /// The catalog sources of This PC: the trust list under the BattalionOS dir, the last good copies in the state.
    fn catalog_store(&self) -> Result<CatalogStore, String> {
        let trust = TrustList::load(TrustList::default_path(&self.home)).map_err(io_err)?;
        Ok(CatalogStore::new(self.home.join("services").join("local").join("catalog"), trust, Box::new(AutoFetch)))
    }

    /// Change `os.json` `"services"` with `f` and save it.
    fn edit_os_section(&self, f: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
        let path = self.home.join("os.json");
        let mut os: Value = battalion_host::store::read_json(&path).map_err(io_err)?.unwrap_or_else(|| json!({}));
        if !os.is_object() {
            os = json!({});
        }
        let services = os.as_object_mut().expect("object").entry("services").or_insert_with(|| json!({}));
        if !services.is_object() {
            *services = json!({});
        }
        f(services.as_object_mut().expect("object"));
        battalion_host::store::write_json(&path, &os).map_err(io_err)
    }

    /// Every source read: the page's catalog, and the engine's catalog of verified manifests.
    fn load_catalog(&self) -> (Value, MemoryCatalog) {
        let mut sources = Vec::new();
        let mut entries: Vec<Value> = Vec::new();
        let mut rejected = Vec::new();
        let mut engine = MemoryCatalog::new();
        let store = match self.catalog_store() {
            Ok(s) => Some(s),
            Err(e) => {
                rejected.push(json!({"id": "catalogs", "reason": e}));
                None
            }
        };
        let unsigned = self.os_list("unsignedSources");
        for url in store.as_ref().map(|_| self.sources()).unwrap_or_default() {
            let opts = LoadOpts { allow_unsigned_local: unsigned.contains(&url) };
            match store.as_ref().expect("store").load(&url, opts) {
                Ok(l) => {
                    let dir = catalogs::local_path(&url).and_then(|p| p.parent().map(Path::to_path_buf));
                    let mut src = json!({"url": url, "ok": true, "signer": signer_json(&l.signer)});
                    if l.from_cache {
                        src["fromCache"] = json!(true);
                    }
                    if let Some(w) = &l.warning {
                        src["warning"] = json!(w);
                    }
                    sources.push(src);
                    let (cat, skipped) = (l.catalog, l.skipped);
                    for s in skipped {
                        rejected.push(json!({"id": s.id.unwrap_or_else(|| format!("entry {}", s.index + 1)), "reason": s.why}));
                    }
                    for e in cat.services {
                        if entries.iter().any(|x| x["id"] == json!(e.id)) {
                            rejected.push(json!({"id": e.id, "reason": "Listed by an earlier source; the first is kept."}));
                            continue;
                        }
                        let Some(dir) = dir.as_deref() else {
                            rejected.push(json!({"id": e.id, "reason": "The manifests of a hosted catalog are read in a later version of BattalionOS."}));
                            continue;
                        };
                        match verified_versions(&e, dir, &l.signer, &store.as_ref().expect("store").trust) {
                            Ok(ms) if !ms.is_empty() => {
                                entries.push(catalog_entry(&e, &ms));
                                for m in ms {
                                    engine.add(m);
                                }
                            }
                            Ok(_) => rejected.push(json!({"id": e.id, "reason": "No version could be read."})),
                            Err(why) => rejected.push(json!({"id": e.id, "reason": why})),
                        }
                    }
                }
                Err(why) => sources.push(json!({"url": url, "ok": false, "error": catalog_refusal(&why)})),
            }
        }
        (json!({"sources": sources, "entries": entries, "rejected": rejected}), engine)
    }

    pub fn catalog(&self, target: &str) -> Result<Value, String> {
        Self::check_target(target)?;
        Ok(self.load_catalog().0)
    }

    /// `catalog_probe`: read a source and answer who signed it (types.ts `CatalogProbe`). Nothing is saved: no source, no
    /// trust, no last good copy.
    pub fn catalog_probe(&self, url: &str) -> Result<Value, String> {
        let store = self.catalog_store()?;
        Ok(match store.check(url, LoadOpts { allow_unsigned_local: true }) {
            Ok(l) => match &l.signer {
                Signer::UnsignedLocal => json!({"state": "unsigned", "url": url, "fromFile": true, "services": l.catalog.services.len(), "warning": catalogs::UNSIGNED_WARNING}),
                Signer::Trusted { .. } => {
                    let mut v = json!({"state": "trusted", "url": url, "signer": signer_json(&l.signer), "services": l.catalog.services.len(), "skipped": l.skipped.len()});
                    if l.from_cache {
                        v["fromCache"] = json!(true);
                    }
                    v
                }
            },
            Err(CatalogRefusal::UntrustedKey(o)) => {
                let mut v = json!({"state": "untrusted", "url": url, "keyId": o.key_id});
                for (k, x) in [("fingerprint", &o.fingerprint), ("publicKey", &o.public_key), ("name", &o.name)] {
                    if let Some(x) = x {
                        v[k] = json!(x);
                    }
                }
                v
            }
            Err(r) => json!({"state": "refused", "url": url, "code": r.code(), "error": catalog_refusal(&r)}),
        })
    }

    /// `catalog_trust`: the person compared the fingerprint and trusts this signer. `publicKey` must be the key `keyId`
    /// names (the probe answered both); the key is added to the trust list once.
    pub fn catalog_trust(&self, key_id: &str, public_key: &str, label: &str) -> Result<Value, String> {
        let info = catalogs::key_info(public_key).ok_or("bad_args: that is not a minisign public key")?;
        if !info.key_id.eq_ignore_ascii_case(key_id.trim()) {
            return Err(format!("bad_args: the public key is {}, not {key_id}", info.key_id));
        }
        let label = if label.trim().is_empty() { format!("Catalog key {}", info.key_id) } else { label.trim().to_string() };
        let mut store = self.catalog_store()?;
        store.trust.trust(&label, public_key).map_err(|e| format!("internal: {e}"))?;
        self.changed();
        Ok(json!({"keyId": info.key_id, "fingerprint": info.fingerprint, "label": label}))
    }

    /// `catalog_add`: a source (`https:` or `file:`) that loads: signed by a trusted key, or an unsigned local file the
    /// person allowed (`allow_unsigned`, they saw the warning). Its last good copy is kept; a repeat is kept once.
    pub fn catalog_add(&self, url: &str, allow_unsigned: bool) -> Result<Value, String> {
        let store = self.catalog_store()?;
        let l = store.load(url, LoadOpts { allow_unsigned_local: allow_unsigned }).map_err(|r| catalog_refusal(&r))?;
        let unsigned = l.signer == Signer::UnsignedLocal;
        self.edit_os_section(|services| {
            for (key, want) in [("sources", true), ("unsignedSources", unsigned)] {
                let list = services.entry(key).or_insert_with(|| json!([]));
                if !list.is_array() {
                    *list = json!([]);
                }
                let arr = list.as_array_mut().expect("array");
                arr.retain(|v| v.as_str() != Some(url));
                if want {
                    arr.push(json!(url));
                }
            }
        })?;
        self.changed();
        let mut v = json!({"url": url, "signer": signer_json(&l.signer), "services": l.catalog.services.len()});
        if let Some(w) = &l.warning {
            v["warning"] = json!(w);
        }
        Ok(v)
    }

    // ---------------------------------------------------------------- settings

    /// `settings_set`: one `settings.set` key of This PC's engine (`os.json` `"services"`), validated by the same rule
    /// the headless manager uses, and audited. `value: null` takes the default again.
    pub fn settings_set(&self, target: &str, key: &str, value: &Value) -> Result<Value, String> {
        Self::check_target(target)?;
        let v = battalion_services_api::settings::validate(key, value).map_err(|r| format!("bad_args: {key} cannot be set to that value: {}", r.message()))?;
        let _lock = self.state.lock().map_err(refusal)?;
        let r = self.edit_os_section(|services| battalion_services_api::settings::apply(services, key, v.clone()));
        let plan = battalion_services_api::settings::SettingsSetArgs { key: key.to_string(), value: value.clone() }.plan_sha256();
        let _ = self.state.audit_append(AuditLine {
            seq: 0, at: 0, actor: ACTOR.into(), op: battalion_services_api::Op::SettingsSet.name().into(), subject: key.into(), rid: None, plan_sha256: Some(plan),
            outcome: if r.is_ok() { "done".into() } else { "failed".into() }, refusal: r.as_ref().err().map(|_| Refusal::Internal.code().to_string()), prev_hash: String::new(), hash: String::new(),
        });
        r?;
        drop(_lock);
        self.changed();
        Ok(json!({"key": key, "value": v}))
    }

    // ---------------------------------------------------------------- plan and apply

    /// The engine plan of a page request, with the catalog it was made from.
    fn engine_plan(&self, rt: &dyn ContainerRuntime, req: &Value) -> Result<(Plan, Option<ServiceManifest>, MemoryCatalog), String> {
        let op = req.get("op").and_then(Value::as_str).unwrap_or("");
        let service = crate::services_calls::need(req, "service", crate::services_calls::PLAN)?;
        let engine = self.engine(rt)?;
        let catalog = self.load_catalog().1;
        match op {
            "install" => {
                let m = pick_version(&catalog, &service, req.get("version").and_then(Value::as_str))?;
                let asked = asked_of(&m, req);
                let plan = engine.plan_install(&InstallRequest { manifest: &m, manifest_json: None, catalog: &catalog, asked: &asked }).map_err(refusal)?;
                Ok((plan, Some(m), catalog))
            }
            "remove" => Ok((engine.plan_remove(&service, crate::services_calls::flag(req, "deleteData")).map_err(refusal)?, None, catalog)),
            "update" => {
                let m = update_version(&catalog, &self.state, &service, req.get("version").and_then(Value::as_str))?;
                let plan = engine.plan_update(&UpdateRequest { manifest: &m, manifest_json: None, allow: update_allow(req) }).map_err(refusal)?;
                Ok((plan, Some(m), catalog))
            }
            "rollback" => {
                let plan = engine.plan_rollback(&service).map_err(refusal)?;
                let to = self.state.installed(&service).ok().flatten().and_then(|i| i.previous).map(|p| p.version);
                let m = to.and_then(|v| catalog.versions(&service).into_iter().find(|m| m.version == v));
                Ok((plan, m, catalog))
            }
            "" => Err("bad_args: name an op".into()),
            other => Err(format!("not_available: '{other}' comes in a later version of BattalionOS")),
        }
    }

    /// `plan`: what would happen, as the plan sheet draws it, and its `planSha256` (the engine plan's hash).
    pub fn plan(&self, req: &Value) -> Result<Value, String> {
        let target = crate::services_calls::need(req, "target", crate::services_calls::PLAN)?;
        Self::check_target(&target)?;
        let rt = self.runtime()?;
        let (plan, m, _) = self.engine_plan(&*rt, req)?;
        let service = req.get("service").and_then(Value::as_str).unwrap_or("");
        let installed = self.state.installed(service).ok().flatten();
        let name = m.as_ref().map(|m| m.name.clone()).or_else(|| self.state.manifest(service).ok().flatten().map(|m| m.name)).unwrap_or_else(|| service.to_string());
        let mut page = page_plan(&plan, &target, &name);
        if plan.backup {
            let est = self.engine(&*rt).and_then(|e| e.backup_estimate(service).map_err(refusal));
            if let Err(e) = &est {
                eprintln!("services: backup estimate of {service}: {e}");
            }
            with_backup_estimate(&mut page, &plan.op, est.ok().flatten());
        }
        if let Some(i) = installed {
            page["fromVersion"] = json!(i.version);
        }
        if let Some(m) = &m {
            page["toVersion"] = json!(m.version);
        } else if req.get("op").and_then(Value::as_str) == Some("rollback") {
            if let Some(p) = self.state.installed(service).ok().flatten().and_then(|i| i.previous) {
                page["toVersion"] = json!(p.version);
            }
        }
        Ok(json!({"plan": page, "planSha256": plan.sha256()}))
    }

    /// `apply`: the person allowed the plan. Refused at once when the plan changed (`plan-changed`); otherwise the engine
    /// runs on its own thread (it re-plans and checks the hash again inside its lock) and the page hears progress and done.
    pub fn apply(self: &Arc<Self>, req: &Value) -> Result<Value, String> {
        let target = crate::services_calls::need(req, "target", crate::services_calls::APPLY)?;
        Self::check_target(&target)?;
        let signed = crate::services_calls::need(req, "planSha256", crate::services_calls::APPLY)?;
        let rt = self.runtime()?;
        let (plan, _, _) = self.engine_plan(&*rt, req)?;
        if plan.sha256() != signed {
            return Err(refusal(Refusal::PlanChanged));
        }
        let rid = battalion_services::state::new_uuid().map_err(io_err)?;
        let (me, req, op) = (self.clone(), req.clone(), req.get("op").and_then(Value::as_str).unwrap_or("").to_string());
        let service = req.get("service").and_then(Value::as_str).unwrap_or("").to_string();
        let id = rid.clone();
        std::thread::Builder::new()
            .name("services-apply".into())
            .spawn(move || {
                let word = match op.as_str() {
                    "remove" => "Removing…",
                    "update" => "Updating…",
                    "rollback" => "Rolling back…",
                    _ => "Installing…",
                };
                me.emit(crate::services_calls::HOST_PROGRESS, json!({"target": THIS_PC, "service": service, "op": op, "step": "apply", "text": word, "percent": null, "rid": id}));
                let r = me.run_apply(&*rt, &req, &signed);
                let mut done = json!({"target": THIS_PC, "service": service, "op": op, "ok": r.is_ok(), "rid": id});
                match r {
                    Ok(Applied::Done) => {}
                    Ok(Applied::RolledBack(why)) => {
                        done["ok"] = json!(false);
                        done["rolledBack"] = json!(true);
                        done["error"] = json!(why);
                    }
                    Err(e) => done["error"] = json!(e),
                }
                me.emit(crate::services_calls::HOST_DONE, done);
                me.changed();
            })
            .map_err(io_err)?;
        Ok(json!({"rid": rid}))
    }

    fn run_apply(&self, rt: &dyn ContainerRuntime, req: &Value, signed: &str) -> Result<Applied, String> {
        let service = req.get("service").and_then(Value::as_str).unwrap_or("");
        let engine = self.engine(rt)?;
        match req.get("op").and_then(Value::as_str) {
            Some("install") => {
                let catalog = self.load_catalog().1;
                let m = pick_version(&catalog, service, req.get("version").and_then(Value::as_str))?;
                let asked = asked_of(&m, req);
                engine.install(&InstallRequest { manifest: &m, manifest_json: None, catalog: &catalog, asked: &asked }, signed, ACTOR).map(|_| Applied::Done).map_err(refusal)
            }
            Some("remove") => engine.remove(service, crate::services_calls::flag(req, "deleteData"), signed, ACTOR).map(|_| Applied::Done).map_err(refusal),
            Some("update") => {
                let catalog = self.load_catalog().1;
                let m = update_version(&catalog, &self.state, service, req.get("version").and_then(Value::as_str))?;
                let r = engine.update(&UpdateRequest { manifest: &m, manifest_json: None, allow: update_allow(req) }, signed, ACTOR).map_err(refusal)?;
                Ok(match r.outcome {
                    UpdateOutcome::Updated => Applied::Done,
                    other => {
                        let why = r.reason.map(refusal).unwrap_or_else(|| "update-failed: the new version did not settle".into());
                        let step = r.failed_step.map(|s| format!(" (at {s})")).unwrap_or_default();
                        match other {
                            UpdateOutcome::RolledBack | UpdateOutcome::RolledBackRestored => Applied::RolledBack(format!("{why}{step}; the previous version runs again")),
                            _ => return Err(format!("{why}{step}; the previous version could not be started again")),
                        }
                    }
                })
            }
            Some("rollback") => engine.rollback(service, signed, ACTOR).map(|_| Applied::Done).map_err(refusal),
            _ => Err("bad_args: name an op".into()),
        }
    }

    /// `start`, `stop`, `restart` (session level: they change no image, data or trust). Recorded and audited.
    pub fn power(&self, target: &str, service: &str, op: &str) -> Result<Value, String> {
        Self::check_target(target)?;
        let rt = self.runtime()?;
        let _lock = self.state.lock().map_err(refusal)?;
        let mut inst = self.state.installed(service).map_err(io_err)?.ok_or_else(|| refusal(Refusal::UnknownService))?;
        let m = self.state.manifest(service).map_err(io_err)?;
        let id = if inst.container_id.is_empty() { names::container(service) } else { inst.container_id.clone() };
        let stop_ms = m.as_ref().and_then(|m| m.run.as_ref()).and_then(|r| r.stop_timeout_ms).unwrap_or(10_000);
        let r = match op {
            "start" => rt.start(&id),
            "stop" => rt.stop(&id, stop_ms),
            _ => rt.stop(&id, stop_ms).and_then(|()| rt.start(&id)),
        };
        let outcome = if r.is_ok() { "done" } else { "failed" };
        let _ = self.state.audit_append(AuditLine {
            seq: 0, at: 0, actor: ACTOR.into(), op: op.into(), subject: service.into(), rid: None, plan_sha256: None, outcome: outcome.into(),
            refusal: r.as_ref().err().map(|e| e.refusal().code().to_string()), prev_hash: String::new(), hash: String::new(),
        });
        r.map_err(|e| refusal(e.refusal()))?;
        inst.state = if op == "stop" { ServiceState::Stopped } else { ServiceState::Running };
        self.state.write_installed(service, &inst).map_err(io_err)?;
        drop(_lock);
        self.changed();
        if op != "stop" {
            self.emit(crate::services_calls::HOST_DONE, json!({"target": THIS_PC, "service": service, "op": "restart", "ok": true}));
        }
        Ok(Value::Null)
    }
}

/// How an apply ended when it did not fail outright.
enum Applied {
    Done,
    /// An update whose new version failed: the engine put the old one back (`why` says what failed).
    RolledBack(String),
}

// -------------------------------------------------------------------- helpers (pure)

/// A catalog refusal as a page error, `"<code>: <sentence>"`.
fn catalog_refusal(r: &CatalogRefusal) -> String {
    format!("{}: {r}", r.code())
}

/// Who vouched for a catalog, as the page draws it (types.ts `CatalogSigner`, or `{unsigned: true}`).
fn signer_json(s: &Signer) -> Value {
    match s {
        Signer::Trusted { label, key_id, fingerprint } => json!({"label": label, "keyId": key_id, "fingerprint": fingerprint}),
        Signer::UnsignedLocal => json!({"unsigned": true}),
    }
}

/// The catalog version an update goes to: the one named, else the newest newer than the installed one.
fn update_version(cat: &MemoryCatalog, state: &StateStore, service: &str, version: Option<&str>) -> Result<ServiceManifest, String> {
    if !battalion_services_api::ids::valid_service_id(service) {
        return Err(refusal(Refusal::BadRequest));
    }
    if version.is_some_and(|v| !v.is_empty()) {
        return pick_version(cat, service, version);
    }
    let cur = state.installed(service).map_err(io_err)?.ok_or_else(|| refusal(Refusal::NotInstalled))?;
    let cur = battalion_app_api::Version::parse(&cur.version);
    cat.versions(service)
        .into_iter()
        .filter_map(|m| battalion_app_api::Version::parse(&m.version).map(|p| (p, m)))
        .filter(|(p, _)| cur.as_ref().is_none_or(|c| p > c))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, m)| m)
        .ok_or_else(|| "up-to-date: there is no newer version in the catalog".to_string())
}

#[cfg(windows)]
fn docker_desktop_default() -> Option<PathBuf> {
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    Some(pf.join("Docker").join("Docker").join("Docker Desktop.exe"))
}

#[cfg(target_os = "macos")]
fn docker_desktop_default() -> Option<PathBuf> {
    Some(PathBuf::from("/Applications/Docker.app/Contents/MacOS/Docker"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn docker_desktop_default() -> Option<PathBuf> {
    Some(PathBuf::from("/opt/docker-desktop/bin/docker-desktop"))
}

/// The container of service `id`: by its recorded id, else by its name.
fn inspect_service(rt: &dyn ContainerRuntime, id: &str, container_id: &str) -> Option<ContainerInspect> {
    (!container_id.is_empty()).then(|| rt.inspect(container_id).ok()).flatten().or_else(|| rt.inspect(&names::container(id)).ok())
}

/// What a service is, from its container. A transaction's state (installing, updating...) is the journal's business, so a
/// recorded `failed` stays failed until a person acts, and a missing container is failed.
fn live_state(recorded: &ServiceState, live: Option<&ContainerInspect>) -> ServiceState {
    let Some(c) = live else { return ServiceState::Failed };
    match c.status {
        ContainerStatus::Running if c.health == HealthStatus::Unhealthy => ServiceState::Unhealthy,
        ContainerStatus::Running => ServiceState::Running,
        ContainerStatus::Restarting => ServiceState::Starting,
        _ if *recorded == ServiceState::Failed => ServiceState::Failed,
        ContainerStatus::Exited | ContainerStatus::Dead if c.exit_code.is_some_and(|x| x != 0) && *recorded == ServiceState::Running => ServiceState::Failed,
        _ => ServiceState::Stopped,
    }
}

fn state_name(s: &ServiceState) -> String {
    serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// The page's five states, and the fixed sentence of a failed one.
fn page_state(s: &ServiceState, live: Option<&ContainerInspect>) -> (&'static str, Option<&'static str>) {
    match s {
        ServiceState::Running | ServiceState::Unhealthy => ("running", None),
        ServiceState::Starting | ServiceState::Installing => ("starting", None),
        ServiceState::Updating | ServiceState::RollingBack | ServiceState::Removing => ("updating", None),
        ServiceState::Stopped => ("stopped", None),
        ServiceState::Failed if live.is_none() => ("failed", Some("Its container is gone; remove the service and install it again.")),
        ServiceState::Failed => ("failed", Some("It stopped with an error; see its logs.")),
    }
}

fn health_name(h: HealthStatus) -> &'static str {
    match h {
        HealthStatus::Healthy => "healthy",
        HealthStatus::Unhealthy => "unhealthy",
        HealthStatus::Starting => "starting",
        HealthStatus::None => "none",
    }
}

fn container_state(s: ContainerStatus) -> &'static str {
    match s {
        ContainerStatus::Running => "running",
        ContainerStatus::Restarting => "restarting",
        ContainerStatus::Paused => "paused",
        ContainerStatus::Created => "created",
        _ => "exited",
    }
}

pub(crate) fn signed_by(m: &ServiceManifest) -> Value {
    match m.signature.as_ref().and_then(|s| s.cosign.as_ref()) {
        Some(_) => json!(m.publisher.clone().unwrap_or_else(|| "its publisher".into())),
        None => Value::Null,
    }
}

/// A service's settings as the page lists them: plain env values, and `ask` secrets (never their value).
pub(crate) fn settings_of(m: &ServiceManifest) -> Vec<Value> {
    let mut out: Vec<Value> = m.env.iter().filter(|(_, v)| !v.contains("${")).map(|(k, v)| json!({"key": k, "label": k, "value": v})).collect();
    for s in &m.secrets {
        if let Some(a) = &s.ask {
            out.push(json!({"key": s.name, "label": a.label, "value": "", "secret": true, "set": true}));
        }
    }
    out
}

/// This PC's address of a service with a web part: its published loopback port.
fn web_url(m: &ServiceManifest, c: &ContainerInspect) -> Option<String> {
    let web = m.web.as_ref()?;
    let port = match &web.port {
        PortRef::Number(n) => *n,
        PortRef::Name(name) => m.ports.iter().find(|p| &p.name == name)?.container,
    };
    let hp = c.ports.iter().find(|p| p.container == port && p.host_port.is_some())?.host_port?;
    Some(format!("http://127.0.0.1:{hp}{}", web.path))
}

fn audit_entry(l: &AuditLine) -> Value {
    let mut v = json!({
        "seq": l.seq, "at": iso_ms(l.at), "actor": l.actor, "actorName": if l.actor == ACTOR { "This PC".to_string() } else { l.actor.clone() },
        "op": l.op, "subject": l.subject, "rid": l.rid.clone().unwrap_or_default(),
        "outcome": if l.refusal.is_some() { "refused" } else { "accepted" }, "target": THIS_PC, "prevHash": l.prev_hash, "hash": l.hash,
    });
    if let Some(p) = &l.plan_sha256 {
        v["planSha256"] = json!(p);
    }
    if let Some(r) = &l.refusal {
        v["refusal"] = json!(match Refusal::from_code(r) {
            Some(x) => format!("{r}: {}", x.message()),
            None => r.clone(),
        });
    }
    v
}

/// Milliseconds since the epoch as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn iso_ms(ms: u64) -> String {
    let (secs, milli) = (ms / 1000, ms % 1000);
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{milli:03}Z", rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// The path of a `file:` url (`file:///C:/x/catalog.json`, `file:///srv/catalog.json`), percent escapes decoded.
pub fn file_url_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix('/').filter(|r| r.len() > 2 && r.as_bytes()[1] == b':').map(str::to_string).unwrap_or_else(|| rest.to_string());
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let Ok(b) = u8::from_str_radix(&rest[i + 1..i + 3], 16) {
                bytes.push(b);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let s = String::from_utf8(bytes).ok()?;
    (!s.is_empty()).then(|| PathBuf::from(s))
}

/// A manifest or signature location of a catalog entry: a `file:` url, or a path relative to the catalog's folder.
fn entry_path(dir: &Path, loc: &str) -> Result<PathBuf, String> {
    if loc.starts_with("file:") {
        return file_url_path(loc).ok_or_else(|| format!("{loc} is not a file url"));
    }
    if loc.contains("://") {
        return Err("only file: manifests are read in this version of BattalionOS".into());
    }
    if loc.split(['/', '\\']).any(|p| p == "..") || Path::new(loc).is_absolute() {
        return Err(format!("{loc} leaves the catalog's folder"));
    }
    Ok(dir.join(loc))
}

/// Every version of a catalog entry whose `service.json` verifies and parses. CM-SEC4 M4: the check is
/// `battalion_services::catalogs::verify_manifest` (the signed catalog plus the trust list, CM-C4): the entry's
/// `publicKey` is trusted only because a trusted key signed the catalog naming it, never from an unsigned file.
fn verified_versions(e: &battalion_services_api::catalog::ServiceCatalogEntry, dir: &Path, signer: &Signer, trust: &TrustList) -> Result<Vec<ServiceManifest>, String> {
    let mut out = Vec::new();
    for v in &e.versions {
        let text = std::fs::read(entry_path(dir, &v.manifest_url)?).map_err(|_| format!("version {}: service.json cannot be read", v.version))?;
        let sig = std::fs::read_to_string(entry_path(dir, &v.manifest_sig_url)?).map_err(|_| format!("version {}: its signature cannot be read", v.version))?;
        catalogs::verify_manifest(&e.public_key, signer, trust, &text, &sig).map_err(|why| format!("version {}: {why}", v.version))?;
        let m = ServiceManifest::parse(&String::from_utf8_lossy(&text)).map_err(|err| format!("version {}: {err}", v.version))?;
        if m.id != e.id || m.version != v.version {
            return Err(format!("version {}: service.json names {} {}", v.version, m.id, m.version));
        }
        out.push(m);
    }
    Ok(out)
}

/// A catalog entry as the page lists it: its versions newest first.
fn catalog_entry(e: &battalion_services_api::catalog::ServiceCatalogEntry, ms: &[ServiceManifest]) -> Value {
    let mut ms: Vec<&ServiceManifest> = ms.iter().collect();
    ms.sort_by(|a, b| battalion_app_api::Version::parse(&b.version).cmp(&battalion_app_api::Version::parse(&a.version)));
    let newest = ms[0];
    let mut v = json!({
        "id": e.id, "name": e.name, "publisher": e.publisher.clone().or_else(|| newest.publisher.clone()).unwrap_or_default(),
        "summary": e.summary.clone().or_else(|| newest.summary.clone()).unwrap_or_default(),
        "depends": newest.depends.iter().map(|d| d.service.clone()).collect::<Vec<_>>(),
        "versions": ms.iter().map(|m| json!({
            "version": m.version, "image": {"ref": m.image.reference, "digest": m.image.digest, "signedBy": signed_by(m)},
            "memoryMinMb": m.resources.as_ref().and_then(|r| r.memory_min_mb).unwrap_or(0), "summary": m.summary,
        })).collect::<Vec<_>>(),
    });
    if let Some(l) = &newest.license {
        v["license"] = json!(l);
    }
    if let Some(h) = &newest.homepage {
        v["homepage"] = json!(h);
    }
    v
}

/// The catalog version to install: the one named, else the newest.
pub(crate) fn pick_version(cat: &MemoryCatalog, service: &str, version: Option<&str>) -> Result<ServiceManifest, String> {
    let all = cat.versions(service);
    let m = match version.filter(|v| !v.is_empty()) {
        Some(v) => all.into_iter().find(|m| m.version == v),
        None => all.into_iter().filter_map(|m| battalion_app_api::Version::parse(&m.version).map(|p| (p, m))).max_by(|a, b| a.0.cmp(&b.0)).map(|(_, m)| m),
    };
    m.ok_or_else(|| refusal(Refusal::NotInCatalog))
}

/// CM-SEC4 M2, M3: what an update request explicitly accepts (`downgrade`, `acceptKeyChange`). The plan shows both, so
/// the approval covers them; without them the engine refuses `downgrade` and `image-key-changed`.
fn update_allow(req: &Value) -> UpdateAllow {
    UpdateAllow { downgrade: crate::services_calls::flag(req, "downgrade"), key_change: crate::services_calls::flag(req, "acceptKeyChange") }
}

/// The `ask` secrets the person typed on the plan sheet (`settings`), for the service being installed.
pub(crate) fn asked_of(m: &ServiceManifest, req: &Value) -> BTreeMap<(String, String), String> {
    let typed = req.get("settings").and_then(Value::as_object);
    m.secrets
        .iter()
        .filter(|s| s.ask.is_some())
        .filter_map(|s| typed.and_then(|t| t.get(&s.name)).and_then(Value::as_str).map(|v| ((m.id.clone(), s.name.clone()), v.to_string())))
        .collect()
}

/// The engine plan as the plan sheet draws it (types.ts `Plan`). Nothing secret is in either.
/// CM-BKP-1: the plan line of a snapshot, "Backup before update: about 12.3 MB" (the estimate is the data's size before
/// compression; "size unknown" when the helper could not measure it).
pub fn backup_text(op: &str, estimate: Option<u64>) -> String {
    let size = estimate.map_or_else(|| "size unknown".to_string(), |b| format!("about {}", battalion_services::backup::human_size(b)));
    format!("Backup before {op}: {size}")
}

/// Puts the size estimate on the plan sheet's backup line (a plan without one is left as it is).
pub fn with_backup_estimate(page: &mut Value, op: &str, estimate: Option<u64>) {
    if let Some(c) = page["changes"].as_array_mut().and_then(|a| a.iter_mut().find(|c| c["kind"] == "backup")) {
        c["text"] = json!(backup_text(op, estimate));
        c["estimateBytes"] = json!(estimate);
    }
}

pub fn page_plan(p: &Plan, target: &str, name: &str) -> Value {
    let mut changes = Vec::new();
    for i in &p.images {
        changes.push(json!({"kind": "pull", "text": format!("Download {}", i.reference), "detail": i.digest}));
    }
    for n in &p.networks {
        changes.push(json!({"kind": "network", "text": format!("Network {n}")}));
    }
    for v in &p.volumes {
        changes.push(match v.action {
            VolumeAction::Create => json!({"kind": "volume", "text": format!("Create volume {}", v.name)}),
            VolumeAction::Keep => json!({"kind": "volume", "text": format!("Keep volume {}", v.name)}),
            VolumeAction::Delete => json!({"kind": "volume", "text": format!("Delete volume {} and its data", v.name), "destructive": true}),
            VolumeAction::Restore => json!({"kind": "restore", "text": format!("Restore volume {}", v.name), "destructive": true}),
        });
    }
    for s in &p.secrets {
        let text = match s.action {
            SecretAction::Generate => format!("Make a new {} for {}", s.name, s.service),
            SecretAction::Ask => format!("Use the {} you typed for {}", s.name, s.service),
            SecretAction::Keep => format!("Keep {}'s {}", s.service, s.name),
        };
        changes.push(json!({"kind": "secret", "text": text}));
    }
    for b in &p.bindings {
        changes.push(match b.action {
            BindingAction::Provision => json!({"kind": "dependency", "text": format!("{} gets its {} from {}", b.dependent, b.alias, b.provider)}),
            BindingAction::Keep => json!({"kind": "dependency", "text": format!("{} keeps its {} on {}", b.dependent, b.alias, b.provider)}),
            BindingAction::Deprovision => json!({"kind": "dependency", "text": format!("Delete {}'s {} on {}", b.dependent, b.alias, b.provider), "destructive": true}),
        });
    }
    for c in &p.containers {
        let (kind, verb) = match c.action {
            ContainerAction::Create => ("create", "Create"),
            ContainerAction::Recreate => ("replace", "Replace"),
            ContainerAction::Start => ("create", "Start"),
            ContainerAction::Stop => ("remove", "Stop"),
            ContainerAction::Rename => ("replace", "Rename"),
            ContainerAction::Remove => ("remove", "Remove"),
        };
        changes.push(json!({"kind": kind, "text": format!("{verb} {} ({} {})", c.name, c.service, c.version)}));
    }
    for r in &p.routes {
        changes.push(json!({"kind": "route", "text": format!("Route {}{} to {}", r.domain, r.path, r.service)}));
    }
    if p.backup {
        changes.push(json!({"kind": "backup", "text": backup_text(&p.op, None)}));
    }
    let warnings: Vec<Value> = p
        .warnings
        .iter()
        .map(|w| {
            // CM-UI4: the SEC4 warnings (an image key removed or replaced) are dangers, a downgrade a warning; the code
            // goes to the page so the plan sheet can ask for the explicit approval each needs.
            let level = match w.code.as_str() {
                "delete-data" | "signature-removed" | "key-changed" => "danger",
                "unsigned-image" | "low-memory" | "state-schema-up" | "downgrade" => "warn",
                _ => "info",
            };
            json!({"level": level, "code": w.code, "text": w.message})
        })
        .collect();
    let memory = p.fit.as_ref().map_or(json!({"needMb": 0, "freeMb": 0, "fits": true}), |f| json!({"needMb": f.need_mb, "freeMb": f.free_mb, "fits": f.ok}));
    json!({
        "op": p.op, "target": target, "service": p.subject, "serviceName": name, "changes": changes,
        "images": p.images.iter().map(|i| json!({"ref": i.reference, "digest": i.digest, "signedBy": if i.signed { json!(i.service) } else { Value::Null }})).collect::<Vec<_>>(),
        "memory": memory, "warnings": warnings, "downgrade": p.downgrade,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_dates() {
        assert_eq!(iso_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_ms(1_764_633_600_123), "2025-12-02T00:00:00.123Z");
        assert_eq!(iso_ms(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn file_urls() {
        assert_eq!(file_url_path("file:///C:/My%20Files/catalog.json").unwrap(), PathBuf::from("C:/My Files/catalog.json"));
        assert_eq!(file_url_path("file:///srv/catalog.json").unwrap(), PathBuf::from("/srv/catalog.json"));
        assert!(file_url_path("https://example.test/catalog.json").is_none());
        let d = Path::new("cat");
        assert!(entry_path(d, "../x/service.json").is_err());
        assert!(entry_path(d, "https://example.test/service.json").is_err());
        assert_eq!(entry_path(d, "starbase/1.0.0/service.json").unwrap(), d.join("starbase/1.0.0/service.json"));
    }

    #[test]
    fn the_backup_line_shows_the_estimate() {
        assert_eq!(backup_text("update", Some(12_345_678)), "Backup before update: about 12.3 MB");
        assert_eq!(backup_text("rollback", None), "Backup before rollback: size unknown");
        let p = Plan { op: "update".into(), backup: true, ..Default::default() };
        let mut page = page_plan(&p, THIS_PC, "Starbase");
        with_backup_estimate(&mut page, "update", Some(2_000));
        let line = page["changes"].as_array().unwrap().iter().find(|c| c["kind"] == "backup").unwrap().clone();
        assert_eq!((line["text"].as_str(), line["estimateBytes"].as_u64()), (Some("Backup before update: about 2.0 kB"), Some(2_000)));
    }

    #[test]
    fn settings_default_and_read() {
        assert_eq!(HostSettings::from_section(&Map::new()), HostSettings::default());
        let s = serde_json::from_str::<Map<String, Value>>(r#"{"watchRetryMs": 7, "logTailMax": 10, "reserveMb": 0}"#).unwrap();
        let h = HostSettings::from_section(&s);
        assert_eq!((h.watch_retry_ms, h.log_tail_max, h.reserve_mb), (100, 10, 0), "a retry below 100 ms is raised to it");
    }
}
