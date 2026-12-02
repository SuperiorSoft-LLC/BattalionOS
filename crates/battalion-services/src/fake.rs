// SPDX-License-Identifier: MPL-2.0
//! An in-memory [`ContainerRuntime`]: every unit test runs on it, no Docker needed.
//!
//! It keeps images, containers, networks and volumes in maps and behaves like the Docker Engine where the engine
//! relies on it: names are unique (`Conflict`), `remove` never removes volumes, a pull answers the asked digest
//! unless the test registered another one (`DigestMismatch`). A test can make the next call of one method fail
//! ([`FakeRuntime::fail_next`]), script `exec` answers ([`FakeRuntime::on_exec`]) and set health ([`FakeRuntime::set_health`]).
//! Every call is recorded ([`FakeRuntime::calls`]) so a test can check the order of steps.

use battalion_services_api::runtime::{
    ContainerInspect, ContainerRuntime, ContainerSpec, ContainerStatus, ContainerView, Digest, EventStream, ExecResult, HealthStatus, ImageRef,
    Labels, ListFilter, LogLine, LogOptions, LogStream, MountView, PortView, RegistryAuth, Result, RuntimeError, RuntimeErrorKind,
    RuntimeEvent, RuntimeInfo, VolumeCreated,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

/// One container the fake holds.
#[derive(Debug, Clone)]
pub struct FakeContainer {
    pub id: String,
    pub spec: ContainerSpec,
    pub status: ContainerStatus,
    pub health: HealthStatus,
    pub exit_code: Option<i64>,
    /// Archives put into it: (path, bytes).
    pub archives: Vec<(String, Vec<u8>)>,
}

#[derive(Debug, Clone)]
pub struct FakeVolume {
    pub labels: Labels,
}

#[derive(Default)]
struct Inner {
    info: Option<RuntimeInfo>,
    /// `repository@digest` pulled.
    images: BTreeSet<String>,
    /// `repository@digest` → the digest the registry really serves (a mismatch test).
    served: BTreeMap<String, Digest>,
    containers: BTreeMap<String, FakeContainer>,
    networks: BTreeMap<String, bool>,
    volumes: BTreeMap<String, FakeVolume>,
    /// method name → errors to answer on its next calls.
    fail: BTreeMap<String, VecDeque<RuntimeError>>,
    /// argv[0] → answer.
    exec: BTreeMap<String, ExecResult>,
    logs: BTreeMap<String, Vec<LogLine>>,
    events: Vec<RuntimeEvent>,
    calls: Vec<String>,
    next_id: u64,
    /// Healthy right after `start` when the container has a healthcheck (default true).
    healthy_on_start: bool,
    unavailable: bool,
}

pub struct FakeRuntime {
    inner: Mutex<Inner>,
}

impl Default for FakeRuntime {
    fn default() -> Self {
        FakeRuntime::new(RuntimeInfo { os: "linux".into(), arch: "amd64".into(), total_memory_mb: 1024, engine_version: "fake-1".into() })
    }
}

fn err(kind: RuntimeErrorKind, msg: impl Into<String>) -> RuntimeError {
    RuntimeError::new(kind, msg)
}

impl FakeRuntime {
    pub fn new(info: RuntimeInfo) -> FakeRuntime {
        FakeRuntime { inner: Mutex::new(Inner { info: Some(info), healthy_on_start: true, ..Default::default() }) }
    }

    /// A target with this much memory (linux/amd64).
    pub fn with_memory(total_memory_mb: u64) -> FakeRuntime {
        let f = FakeRuntime::default();
        f.lock().info.as_mut().expect("info").total_memory_mb = total_memory_mb;
        f
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The next call of `method` (`pull`, `create`, `start`...) answers `kind`.
    pub fn fail_next(&self, method: &str, kind: RuntimeErrorKind) {
        self.lock().fail.entry(method.into()).or_default().push_back(err(kind, format!("fake: {method} told to fail")));
    }

    /// Docker is down: every call answers `Unavailable` until set back.
    pub fn set_unavailable(&self, down: bool) {
        self.lock().unavailable = down;
    }

    pub fn set_info(&self, info: RuntimeInfo) {
        self.lock().info = Some(info);
    }

    /// The registry serves `served` for `image` (a digest mismatch test).
    pub fn serve_digest(&self, image: &ImageRef, served: &str) {
        self.lock().served.insert(image.pull_ref(), served.into());
    }

    /// `exec` of an argv starting with `program` answers this.
    pub fn on_exec(&self, program: &str, result: ExecResult) {
        self.lock().exec.insert(program.into(), result);
    }

    pub fn set_health(&self, id_or_name: &str, health: HealthStatus) {
        let mut g = self.lock();
        if let Some(c) = find_mut(&mut g.containers, id_or_name) {
            c.health = health;
        }
    }

    /// Whether a started container with a healthcheck reports healthy at once (default) or `starting`.
    pub fn healthy_on_start(&self, yes: bool) {
        self.lock().healthy_on_start = yes;
    }

    pub fn push_log(&self, id: &str, line: LogLine) {
        self.lock().logs.entry(id.into()).or_default().push(line);
    }

    pub fn push_event(&self, e: RuntimeEvent) {
        self.lock().events.push(e);
    }

    /// A container made outside the engine (another manager, or a person): for conflict and adoption tests.
    pub fn add_foreign(&self, name: &str, labels: Labels, status: ContainerStatus) -> String {
        let mut g = self.lock();
        g.next_id += 1;
        let id = format!("fake{:08}", g.next_id);
        let spec = ContainerSpec {
            name: name.into(),
            image: ImageRef { repository: "foreign".into(), digest: format!("sha256:{}", "0".repeat(64)) },
            labels,
            env: Default::default(),
            command: None,
            entrypoint: None,
            user: None,
            ports: vec![],
            volumes: vec![],
            tmpfs: vec![],
            networks: vec![],
            network_alias: None,
            memory_mb: None,
            cpus: None,
            cap_add: vec![],
            read_only_root: false,
            restart: battalion_services_api::runtime::RestartPolicy::No,
            healthcheck: None,
            stop_timeout_ms: None,
        };
        g.containers.insert(id.clone(), FakeContainer { id: id.clone(), spec, status, health: HealthStatus::None, exit_code: None, archives: vec![] });
        id
    }

    /// Every call so far, as `method name-or-id`.
    pub fn calls(&self) -> Vec<String> {
        self.lock().calls.clone()
    }

    pub fn container(&self, id_or_name: &str) -> Option<FakeContainer> {
        let mut g = self.lock();
        find_mut(&mut g.containers, id_or_name).cloned()
    }

    pub fn container_names(&self) -> Vec<String> {
        self.lock().containers.values().map(|c| c.spec.name.clone()).collect()
    }

    pub fn has_image(&self, image: &ImageRef) -> bool {
        self.lock().images.contains(&image.pull_ref())
    }

    pub fn has_network(&self, name: &str) -> bool {
        self.lock().networks.contains_key(name)
    }

    pub fn volume_names(&self) -> Vec<String> {
        self.lock().volumes.keys().cloned().collect()
    }

    /// Record the call, then answer an injected failure if one is queued.
    fn enter(&self, g: &mut Inner, method: &str, what: &str) -> Result<()> {
        g.calls.push(if what.is_empty() { method.to_string() } else { format!("{method} {what}") });
        if g.unavailable {
            return Err(err(RuntimeErrorKind::Unavailable, "fake: docker is down"));
        }
        if let Some(e) = g.fail.get_mut(method).and_then(VecDeque::pop_front) {
            return Err(e);
        }
        Ok(())
    }
}

fn find_mut<'a>(m: &'a mut BTreeMap<String, FakeContainer>, id_or_name: &str) -> Option<&'a mut FakeContainer> {
    let name = id_or_name.trim_start_matches('/');
    if m.contains_key(name) {
        return m.get_mut(name);
    }
    m.values_mut().find(|c| c.spec.name == name)
}

fn labels_match(have: &Labels, want: &Labels) -> bool {
    want.iter().all(|(k, v)| have.get(k).is_some_and(|h| v.is_empty() || h == v))
}

impl ContainerRuntime for FakeRuntime {
    fn info(&self) -> Result<RuntimeInfo> {
        let mut g = self.lock();
        self.enter(&mut g, "info", "")?;
        g.info.clone().ok_or_else(|| err(RuntimeErrorKind::Other, "fake: no info"))
    }

    fn pull(&self, image: &ImageRef, _auth: Option<&RegistryAuth>) -> Result<Digest> {
        let mut g = self.lock();
        let r = image.pull_ref();
        self.enter(&mut g, "pull", &r)?;
        let served = g.served.get(&r).cloned().unwrap_or_else(|| image.digest.clone());
        if served != image.digest {
            return Err(err(RuntimeErrorKind::DigestMismatch, format!("fake: {r} served {served}")));
        }
        g.images.insert(r);
        Ok(served)
    }

    fn list(&self, filter: &ListFilter) -> Result<Vec<ContainerView>> {
        let mut g = self.lock();
        self.enter(&mut g, "list", "")?;
        Ok(g.containers
            .values()
            .filter(|c| filter.all || c.status == ContainerStatus::Running)
            .filter(|c| labels_match(&c.spec.labels, &filter.labels))
            .map(|c| ContainerView { id: c.id.clone(), name: c.spec.name.clone(), image: c.spec.image.pull_ref(), status: c.status, labels: c.spec.labels.clone() })
            .collect())
    }

    fn inspect(&self, id: &str) -> Result<ContainerInspect> {
        let mut g = self.lock();
        self.enter(&mut g, "inspect", id)?;
        let c = find_mut(&mut g.containers, id).ok_or_else(|| err(RuntimeErrorKind::NotFound, format!("fake: no container {id}")))?;
        Ok(ContainerInspect {
            id: c.id.clone(),
            name: c.spec.name.clone(),
            image: c.spec.image.pull_ref(),
            image_digest: Some(c.spec.image.digest.clone()),
            status: c.status,
            health: c.health,
            exit_code: c.exit_code,
            labels: c.spec.labels.clone(),
            env: c.spec.env.iter().map(|(k, v)| format!("{k}={v}")).collect(),
            mounts: c.spec.volumes.iter().map(|v| MountView { kind: "volume".into(), source: v.volume.clone(), target: v.target.clone(), read_only: v.read_only }).collect(),
            ports: c
                .spec
                .ports
                .iter()
                .map(|p| PortView {
                    container: p.container,
                    protocol: format!("{:?}", p.protocol).to_lowercase(),
                    host_ip: p.publish.map(|x| match x {
                        battalion_services_api::runtime::Publish::Loopback => "127.0.0.1".to_string(),
                        battalion_services_api::runtime::Publish::All => "0.0.0.0".to_string(),
                    }),
                    host_port: p.publish.map(|_| p.host_port),
                })
                .collect(),
            networks: c.spec.networks.clone(),
            restart_count: 0,
        })
    }

    fn create(&self, spec: &ContainerSpec) -> Result<String> {
        let mut g = self.lock();
        self.enter(&mut g, "create", &spec.name)?;
        if g.containers.values().any(|c| c.spec.name == spec.name) {
            return Err(err(RuntimeErrorKind::Conflict, format!("fake: name {} is taken", spec.name)));
        }
        if !g.images.contains(&spec.image.pull_ref()) {
            return Err(err(RuntimeErrorKind::NotFound, format!("fake: image {} not pulled", spec.image.pull_ref())));
        }
        if let Some(n) = spec.networks.iter().find(|n| !g.networks.contains_key(*n)) {
            return Err(err(RuntimeErrorKind::NotFound, format!("fake: no network {n}")));
        }
        if let Some(v) = spec.volumes.iter().find(|v| !g.volumes.contains_key(&v.volume)) {
            return Err(err(RuntimeErrorKind::NotFound, format!("fake: no volume {}", v.volume)));
        }
        g.next_id += 1;
        let id = format!("fake{:08}", g.next_id);
        g.containers.insert(
            id.clone(),
            FakeContainer { id: id.clone(), spec: spec.clone(), status: ContainerStatus::Created, health: HealthStatus::None, exit_code: None, archives: vec![] },
        );
        Ok(id)
    }

    fn start(&self, id: &str) -> Result<()> {
        let mut g = self.lock();
        self.enter(&mut g, "start", id)?;
        let healthy = g.healthy_on_start;
        let c = find_mut(&mut g.containers, id).ok_or_else(|| err(RuntimeErrorKind::NotFound, format!("fake: no container {id}")))?;
        c.status = ContainerStatus::Running;
        c.exit_code = None;
        c.health = match (&c.spec.healthcheck, healthy) {
            (None, _) => HealthStatus::None,
            (Some(_), true) => HealthStatus::Healthy,
            (Some(_), false) => HealthStatus::Starting,
        };
        Ok(())
    }

    fn stop(&self, id: &str, _timeout_ms: u64) -> Result<()> {
        let mut g = self.lock();
        self.enter(&mut g, "stop", id)?;
        let c = find_mut(&mut g.containers, id).ok_or_else(|| err(RuntimeErrorKind::NotFound, format!("fake: no container {id}")))?;
        if c.status == ContainerStatus::Running {
            c.status = ContainerStatus::Exited;
            c.exit_code = Some(0);
        }
        c.health = HealthStatus::None;
        Ok(())
    }

    fn remove(&self, id: &str) -> Result<()> {
        let mut g = self.lock();
        self.enter(&mut g, "remove", id)?;
        let key = find_mut(&mut g.containers, id).map(|c| c.id.clone()).ok_or_else(|| err(RuntimeErrorKind::NotFound, format!("fake: no container {id}")))?;
        if g.containers[&key].status == ContainerStatus::Running {
            return Err(err(RuntimeErrorKind::Conflict, format!("fake: {id} is running")));
        }
        g.containers.remove(&key);
        Ok(())
    }

    fn rename(&self, id: &str, name: &str) -> Result<()> {
        let mut g = self.lock();
        self.enter(&mut g, "rename", &format!("{id} {name}"))?;
        if g.containers.values().any(|c| c.spec.name == name) {
            return Err(err(RuntimeErrorKind::Conflict, format!("fake: name {name} is taken")));
        }
        let c = find_mut(&mut g.containers, id).ok_or_else(|| err(RuntimeErrorKind::NotFound, format!("fake: no container {id}")))?;
        c.spec.name = name.into();
        Ok(())
    }

    fn exec(&self, id: &str, cmd: &[String], _timeout_ms: u64) -> Result<ExecResult> {
        let mut g = self.lock();
        self.enter(&mut g, "exec", &format!("{id} {}", cmd.join(" ")))?;
        let running = find_mut(&mut g.containers, id).ok_or_else(|| err(RuntimeErrorKind::NotFound, format!("fake: no container {id}")))?.status
            == ContainerStatus::Running;
        if !running {
            return Err(err(RuntimeErrorKind::Conflict, format!("fake: {id} is not running")));
        }
        Ok(cmd.first().and_then(|p| g.exec.get(p).cloned()).unwrap_or(ExecResult { exit_code: 0, stdout: vec![], stderr: vec![] }))
    }

    fn put_archive(&self, id: &str, path: &str, tar: &[u8]) -> Result<()> {
        let mut g = self.lock();
        self.enter(&mut g, "put_archive", &format!("{id} {path}"))?;
        let c = find_mut(&mut g.containers, id).ok_or_else(|| err(RuntimeErrorKind::NotFound, format!("fake: no container {id}")))?;
        c.archives.push((path.into(), tar.to_vec()));
        Ok(())
    }

    fn logs(&self, id: &str, opts: &LogOptions) -> Result<LogStream> {
        let mut g = self.lock();
        self.enter(&mut g, "logs", id)?;
        let key = find_mut(&mut g.containers, id).map(|c| c.id.clone()).ok_or_else(|| err(RuntimeErrorKind::NotFound, format!("fake: no container {id}")))?;
        let mut lines: Vec<LogLine> = g.logs.get(&key).cloned().unwrap_or_default().into_iter().filter(|l| opts.since.is_none_or(|s| l.at >= s)).collect();
        if let Some(t) = opts.tail {
            let skip = lines.len().saturating_sub(t as usize);
            lines.drain(..skip);
        }
        Ok(Box::new(lines.into_iter().map(Ok)))
    }

    fn events(&self) -> Result<EventStream> {
        let mut g = self.lock();
        self.enter(&mut g, "events", "")?;
        let ev: Vec<RuntimeEvent> = std::mem::take(&mut g.events);
        Ok(Box::new(ev.into_iter().map(Ok)))
    }

    fn ensure_network(&self, name: &str, internal: bool) -> Result<()> {
        let mut g = self.lock();
        self.enter(&mut g, "ensure_network", name)?;
        g.networks.entry(name.into()).or_insert(internal);
        Ok(())
    }

    fn ensure_volume(&self, name: &str, labels: &Labels) -> Result<VolumeCreated> {
        let mut g = self.lock();
        self.enter(&mut g, "ensure_volume", name)?;
        if g.volumes.contains_key(name) {
            return Ok(VolumeCreated { created: false });
        }
        g.volumes.insert(name.into(), FakeVolume { labels: labels.clone() });
        Ok(VolumeCreated { created: true })
    }

    fn remove_volume(&self, name: &str) -> Result<()> {
        let mut g = self.lock();
        self.enter(&mut g, "remove_volume", name)?;
        if g.containers.values().any(|c| c.spec.volumes.iter().any(|v| v.volume == name)) {
            return Err(err(RuntimeErrorKind::Conflict, format!("fake: volume {name} is in use")));
        }
        g.volumes.remove(name).map(|_| ()).ok_or_else(|| err(RuntimeErrorKind::NotFound, format!("fake: no volume {name}")))
    }
}
