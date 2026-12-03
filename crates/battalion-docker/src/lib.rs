// SPDX-License-Identifier: MPL-2.0
//! `battalion-docker`: the Cloud Manager's [`ContainerRuntime`] over the Docker Engine API, built on `bollard`
//! (design `CLOUD-MANAGER.md` sections 1.2 and 7.1). It talks to the local engine over the Windows named pipe or the
//! unix socket; nothing else in the engine knows Docker exists.
//!
//! The trait is blocking. [`DockerRuntime`] owns a small tokio runtime and drives every call on it, so a caller needs
//! no async context. Do not call it from inside a tokio task: `block_on` there panics (use `spawn_blocking`).
//!
//! Safety rails on top of the trait contract (section 7.1, "foreign: refused, never touched"):
//! - [`ContainerRuntime::create`] refuses a spec without `org.battalionos.managed=true`; every container drops ALL
//!   capabilities, gets `no-new-privileges`, never runs privileged and never gets a bind mount (the spec cannot say one).
//! - [`ContainerRuntime::start`], [`ContainerRuntime::stop`], [`ContainerRuntime::remove`], [`ContainerRuntime::rename`],
//!   [`ContainerRuntime::exec`] and [`ContainerRuntime::put_archive`] refuse a container without the managed label
//!   (`Conflict`), and `remove` never removes volumes with a container. A `watch` adoption (section 6: start, stop and
//!   restart, never recreate) goes through [`ContainerRuntime::start_watched`] / [`ContainerRuntime::stop_watched`],
//!   which the engine calls only for a container recorded as a `watch` adoption; nothing else reaches a foreign one.
//! - [`ContainerRuntime::remove_volume`] refuses a volume without the managed label.
//! - [`ContainerRuntime::ensure_volume`] answers `Conflict` for an existing volume whose `instance` label differs.
//! - Networks the runtime creates carry the managed label.

mod convert;
mod time;

use battalion_services_api::names::{LABEL_INSTANCE, LABEL_MANAGED};
use battalion_services_api::runtime::{
    ContainerInspect, ContainerRuntime, ContainerSpec, ContainerView, Digest, EventStream, ExecResult, ImageRef, Labels, ListFilter, LogLine, LogOptions, LogSource, LogStream, RegistryAuth, Result,
    RuntimeError, RuntimeErrorKind, RuntimeEvent, RuntimeInfo, VolumeCreated,
};
use bollard::auth::DockerCredentials;
use bollard::container::LogOutput;
use bollard::errors::Error as BollardError;
use bollard::exec::{StartExecOptions, StartExecResults};
use bollard::models::{ExecConfig, NetworkConnectRequest, NetworkCreateRequest, VolumeCreateRequest};
use bollard::query_parameters as qp;
use bollard::Docker;
use futures_util::{Stream, StreamExt};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// How the runtime reaches the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// The platform default: `//./pipe/docker_engine` on Windows, `/var/run/docker.sock` on unix.
    Local,
    /// An explicit pipe (`npipe:////./pipe/<name>` or `//./pipe/<name>`) on Windows, socket path on unix.
    Path(String),
}

/// Connection settings. The defaults are the cheapest choice that works with Docker Desktop and a stock Linux engine.
#[derive(Debug, Clone)]
pub struct DockerConfig {
    pub endpoint: Endpoint,
    /// Per-request timeout for non-streaming calls, in seconds (bollard's own unit).
    pub request_timeout_secs: u64,
    /// Worker threads of the runtime's private tokio runtime.
    pub worker_threads: usize,
}

impl Default for DockerConfig {
    fn default() -> Self {
        DockerConfig { endpoint: Endpoint::Local, request_timeout_secs: 120, worker_threads: 1 }
    }
}

/// [`ContainerRuntime`] over the Docker Engine API.
pub struct DockerRuntime {
    docker: Docker,
    rt: Arc<tokio::runtime::Runtime>,
}

impl DockerRuntime {
    /// Connect to the local engine with the default settings. Connecting does not touch the engine; [`Self::ping`]
    /// or the first call does.
    pub fn connect_local() -> Result<DockerRuntime> {
        DockerRuntime::connect(&DockerConfig::default())
    }

    pub fn connect(config: &DockerConfig) -> Result<DockerRuntime> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(config.worker_threads.max(1))
            .thread_name("battalion-docker")
            .enable_all()
            .build()
            .map_err(|e| RuntimeError::new(RuntimeErrorKind::Other, format!("tokio runtime: {e}")))?;
        // bollard's connectors register with the reactor of the current runtime.
        let _guard = rt.enter();
        let docker = match &config.endpoint {
            Endpoint::Local => Docker::connect_with_local_defaults(),
            Endpoint::Path(p) => Docker::connect_with_local(p, config.request_timeout_secs, bollard::API_DEFAULT_VERSION),
        }
        .map_err(map_err)?
        .with_timeout(Duration::from_secs(config.request_timeout_secs));
        Ok(DockerRuntime { docker, rt: Arc::new(rt) })
    }

    /// Whether the engine answers.
    pub fn ping(&self) -> Result<()> {
        self.block(self.docker.ping()).map(|_| ())
    }

    /// CM-B4: the content id (`sha256:...`) of a local image (a tag or an id). `NotFound` when there is none.
    pub fn image_id(&self, reference: &str) -> Result<String> {
        let i = self.block(self.docker.inspect_image(reference, None::<qp::InspectImageOptions>))?;
        i.id.ok_or_else(|| RuntimeError::new(RuntimeErrorKind::NotFound, format!("{reference}: no image id")))
    }

    /// CM-B4: a local image as the tar `docker save` writes (what `docker load` reads), at most `max_bytes`. Used to put
    /// an image on a server without a registry ("Add server" installs the manager this way).
    pub fn save_image(&self, reference: &str, max_bytes: usize) -> Result<Vec<u8>> {
        self.rt.block_on(async {
            let mut out = Vec::new();
            let mut s = Box::pin(self.docker.export_image(reference, None::<qp::ExportImageOptions>));
            while let Some(chunk) = s.next().await {
                let chunk = chunk.map_err(map_err)?;
                if out.len() + chunk.len() > max_bytes {
                    return Err(RuntimeError::new(RuntimeErrorKind::Other, format!("{reference}: the image is larger than {max_bytes} bytes")));
                }
                out.extend_from_slice(&chunk);
            }
            Ok(out)
        })
    }

    fn block<T>(&self, f: impl std::future::Future<Output = std::result::Result<T, BollardError>>) -> Result<T> {
        self.rt.block_on(f).map_err(map_err)
    }

    /// Refuses (`Conflict`) a container without `org.battalionos.managed=true`. One inspect before the action.
    fn require_managed(&self, id: &str) -> Result<()> {
        let c = self.block(self.docker.inspect_container(id, None))?;
        let labels = c.config.and_then(|c| c.labels).unwrap_or_default();
        if !convert::is_managed(&labels) {
            return Err(RuntimeError::new(RuntimeErrorKind::Conflict, format!("{id}: refused, not a managed container")));
        }
        Ok(())
    }

    fn start_any(&self, id: &str) -> Result<()> {
        match self.rt.block_on(self.docker.start_container(id, None)) {
            Ok(_) => Ok(()),
            Err(e) if status(&e) == Some(304) => Ok(()), // already running
            Err(e) => Err(map_err(e)),
        }
    }

    fn stop_any(&self, id: &str, timeout_ms: u64) -> Result<()> {
        let opts = qp::StopContainerOptions { t: Some(convert::ceil_secs(timeout_ms)), signal: None };
        match self.rt.block_on(self.docker.stop_container(id, Some(opts))) {
            Ok(_) => Ok(()),
            Err(e) if status(&e) == Some(304) => Ok(()), // already stopped
            Err(e) => Err(map_err(e)),
        }
    }

    fn volume_labels(&self, name: &str) -> Result<Option<Labels>> {
        match self.rt.block_on(self.docker.inspect_volume(name)) {
            Ok(v) => Ok(Some(v.labels.into_iter().collect())),
            Err(e) if status(&e) == Some(404) => Ok(None),
            Err(e) => Err(map_err(e)),
        }
    }
}

impl ContainerRuntime for DockerRuntime {
    fn info(&self) -> Result<RuntimeInfo> {
        let info = self.block(self.docker.info())?;
        Ok(RuntimeInfo {
            os: info.os_type.unwrap_or_else(|| "linux".into()),
            arch: convert::normalize_arch(info.architecture.as_deref().unwrap_or("")),
            total_memory_mb: info.mem_total.unwrap_or(0).max(0) as u64 / (1024 * 1024),
            engine_version: info.server_version.unwrap_or_default(),
        })
    }

    fn pull(&self, image: &ImageRef, auth: Option<&RegistryAuth>) -> Result<Digest> {
        let reference = image.pull_ref();
        let opts = qp::CreateImageOptions { from_image: Some(reference.clone()), ..Default::default() };
        let creds = auth.map(|a| DockerCredentials {
            username: Some(a.username.clone()),
            password: Some(a.password.clone()),
            serveraddress: Some(a.server.clone()),
            ..Default::default()
        });
        self.rt.block_on(async {
            let mut s = self.docker.create_image(Some(opts), None, creds);
            while let Some(item) = s.next().await {
                item.map_err(|e| registry_err(e, &reference))?;
            }
            Ok::<_, RuntimeError>(())
        })?;
        let inspected = self.block(self.docker.inspect_image(&reference, None::<qp::InspectImageOptions>))?;
        let digests = inspected.repo_digests.unwrap_or_default();
        convert::pulled_digest(&image.repository, &image.digest, &digests).ok_or_else(|| {
            RuntimeError::new(RuntimeErrorKind::DigestMismatch, format!("{reference}: no repo digest for the repository"))
        })
    }

    fn list(&self, filter: &ListFilter) -> Result<Vec<ContainerView>> {
        let opts = qp::ListContainersOptions {
            all: filter.all,
            filters: Some(convert::label_filters(&filter.labels)),
            ..Default::default()
        };
        let list = self.block(self.docker.list_containers(Some(opts)))?;
        Ok(list.into_iter().map(convert::view).collect())
    }

    fn registry_has(&self, image: &ImageRef, auth: Option<&RegistryAuth>) -> Result<bool> {
        let creds = auth.map(|a| DockerCredentials {
            username: Some(a.username.clone()),
            password: Some(a.password.clone()),
            serveraddress: Some(a.server.clone()),
            ..Default::default()
        });
        match self.rt.block_on(self.docker.inspect_registry_image(&image.pull_ref(), creds)) {
            Ok(d) => Ok(d.descriptor.digest.as_deref().is_none_or(|x| x == image.digest)),
            // The engine answered for the registry: unknown, denied, or not reachable from the engine. Not served.
            Err(BollardError::DockerResponseServerError { .. }) => Ok(false),
            Err(e) => Err(map_err(e)),
        }
    }

    fn inspect(&self, id: &str) -> Result<ContainerInspect> {
        let c = self.block(self.docker.inspect_container(id, None))?;
        // RepoDigests live on the image. An image removed since (or never pulled from a registry) has none.
        let repo_digests = match c.image.as_deref() {
            Some(img) if !img.is_empty() => self
                .rt
                .block_on(self.docker.inspect_image(img, None::<qp::InspectImageOptions>))
                .ok()
                .and_then(|i| i.repo_digests)
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        Ok(convert::inspect(c, repo_digests))
    }

    fn create(&self, spec: &ContainerSpec) -> Result<String> {
        if spec.labels.get(LABEL_MANAGED).map(String::as_str) != Some("true") {
            return Err(RuntimeError::new(RuntimeErrorKind::Other, format!("{}: refused, no {LABEL_MANAGED} label", spec.name)));
        }
        if let Some(why) = convert::refused_spec(spec) {
            return Err(RuntimeError::new(RuntimeErrorKind::Other, format!("{}: refused, {why}", spec.name)));
        }
        let body = convert::create_body(spec);
        let opts = qp::CreateContainerOptions { name: Some(spec.name.clone()), ..Default::default() };
        let created = self.block(self.docker.create_container(Some(opts), body))?;
        // The first network was joined at create; the rest now, with the same alias.
        for net in spec.networks.iter().skip(1) {
            let req = NetworkConnectRequest {
                container: created.id.clone(),
                endpoint_config: Some(convert::endpoint(spec.network_alias.as_deref())),
            };
            if let Err(e) = self.block(self.docker.connect_network(net, req)) {
                // Leave nothing half-made behind: the transaction sees one failed create.
                let _ = self.block(self.docker.remove_container(&created.id, None));
                return Err(e);
            }
        }
        Ok(created.id)
    }

    fn start(&self, id: &str) -> Result<()> {
        self.require_managed(id)?;
        self.start_any(id)
    }

    fn stop(&self, id: &str, timeout_ms: u64) -> Result<()> {
        self.require_managed(id)?;
        self.stop_any(id, timeout_ms)
    }

    fn start_watched(&self, id: &str) -> Result<()> {
        self.start_any(id)
    }

    fn stop_watched(&self, id: &str, timeout_ms: u64) -> Result<()> {
        self.stop_any(id, timeout_ms)
    }

    fn remove(&self, id: &str) -> Result<()> {
        self.require_managed(id)?;
        let opts = qp::RemoveContainerOptions { v: false, force: false, link: false };
        self.block(self.docker.remove_container(id, Some(opts)))
    }

    fn rename(&self, id: &str, name: &str) -> Result<()> {
        self.require_managed(id)?;
        self.block(self.docker.rename_container(id, qp::RenameContainerOptions { name: name.to_string() }))
    }

    fn exec(&self, id: &str, cmd: &[String], timeout_ms: u64) -> Result<ExecResult> {
        self.require_managed(id)?;
        let config = ExecConfig {
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            cmd: Some(cmd.to_vec()),
            ..Default::default()
        };
        let exec = self.block(self.docker.create_exec(id, config))?;
        let run = async {
            let started = self.docker.start_exec(&exec.id, Some(StartExecOptions { detach: false, ..Default::default() })).await?;
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            if let StartExecResults::Attached { mut output, .. } = started {
                while let Some(chunk) = output.next().await {
                    match chunk? {
                        LogOutput::StdErr { message } => stderr.extend_from_slice(&message),
                        other => stdout.extend_from_slice(&other.into_bytes()),
                    }
                }
            }
            let inspected = self.docker.inspect_exec(&exec.id).await?;
            Ok::<_, BollardError>(ExecResult { exit_code: inspected.exit_code.unwrap_or(-1), stdout, stderr })
        };
        // The timer must be created inside the runtime (it needs its time driver).
        match self.rt.block_on(async { tokio::time::timeout(Duration::from_millis(timeout_ms), run).await }) {
            Ok(r) => r.map_err(map_err),
            // The engine API cannot kill an exec; the process keeps running in the container.
            Err(_) => Err(RuntimeError::new(RuntimeErrorKind::Timeout, format!("exec in {id} took over {timeout_ms} ms"))),
        }
    }

    fn put_archive(&self, id: &str, path: &str, tar: &[u8]) -> Result<()> {
        self.require_managed(id)?;
        let opts = qp::UploadToContainerOptions { path: path.to_string(), ..Default::default() };
        let body = bollard::body_full(tar.to_vec().into());
        self.block(self.docker.upload_to_container(id, Some(opts), body))
    }

    fn logs(&self, id: &str, opts: &LogOptions) -> Result<LogStream> {
        // Resolve the container first so a missing one fails here, not on the first line.
        self.block(self.docker.inspect_container(id, None))?;
        let q = qp::LogsOptions {
            follow: opts.follow,
            stdout: true,
            stderr: true,
            since: opts.since.map(|ms| (ms / 1000).min(i32::MAX as u64) as i32).unwrap_or(0),
            until: 0,
            timestamps: true,
            tail: opts.tail.map(|n| n.to_string()).unwrap_or_else(|| "all".into()),
        };
        let stream = self.docker.logs(id, Some(q));
        Ok(Box::new(LogIter { rt: self.rt.clone(), stream: Box::pin(stream), pending: Default::default() }))
    }

    fn events(&self) -> Result<EventStream> {
        let mut filters = HashMap::new();
        filters.insert("type".to_string(), vec!["container".to_string()]);
        filters.insert("event".to_string(), vec!["die".into(), "health_status".into(), "oom".into()]);
        filters.insert("label".to_string(), vec![format!("{LABEL_MANAGED}=true")]);
        let opts = qp::EventsOptions { since: None, until: None, filters: Some(filters) };
        let stream = self.docker.events(Some(opts));
        Ok(Box::new(EventIter { rt: self.rt.clone(), stream: Box::pin(stream) }))
    }

    fn ensure_network(&self, name: &str, internal: bool) -> Result<()> {
        match self.rt.block_on(self.docker.inspect_network(name, None::<qp::InspectNetworkOptions>)) {
            Ok(_) => return Ok(()),
            Err(e) if status(&e) == Some(404) => {}
            Err(e) => return Err(map_err(e)),
        }
        let req = NetworkCreateRequest {
            name: name.to_string(),
            driver: Some("bridge".into()),
            internal: Some(internal),
            labels: Some(HashMap::from([(LABEL_MANAGED.to_string(), "true".to_string())])),
            ..Default::default()
        };
        match self.rt.block_on(self.docker.create_network(req)) {
            Ok(_) => Ok(()),
            Err(e) if status(&e) == Some(409) => Ok(()), // made by a concurrent caller
            Err(e) => Err(map_err(e)),
        }
    }

    fn ensure_volume(&self, name: &str, labels: &Labels) -> Result<VolumeCreated> {
        if let Some(existing) = self.volume_labels(name)? {
            return match labels.get(LABEL_INSTANCE) {
                Some(want) if existing.get(LABEL_INSTANCE) != Some(want) => Err(RuntimeError::new(
                    RuntimeErrorKind::Conflict,
                    format!("volume {name}: exists with another or no {LABEL_INSTANCE} label"),
                )),
                _ => Ok(VolumeCreated { created: false }),
            };
        }
        let req = VolumeCreateRequest {
            name: Some(name.to_string()),
            labels: Some(labels.clone().into_iter().collect()),
            ..Default::default()
        };
        self.block(self.docker.create_volume(req))?;
        Ok(VolumeCreated { created: true })
    }

    fn remove_volume(&self, name: &str) -> Result<()> {
        let labels = self
            .volume_labels(name)?
            .ok_or_else(|| RuntimeError::new(RuntimeErrorKind::NotFound, format!("volume {name}: not found")))?;
        if labels.get(LABEL_MANAGED).map(String::as_str) != Some("true") {
            return Err(RuntimeError::new(RuntimeErrorKind::Conflict, format!("volume {name}: refused, not a managed volume")));
        }
        self.block(self.docker.remove_volume(name, Some(qp::RemoveVolumeOptions { force: false })))
    }
}

/// A blocking iterator over the log stream. Docker frames are usually one line; a frame with several lines is split.
struct LogIter {
    rt: Arc<tokio::runtime::Runtime>,
    stream: Pin<Box<dyn Stream<Item = std::result::Result<LogOutput, BollardError>> + Send>>,
    pending: std::collections::VecDeque<LogLine>,
}

impl Iterator for LogIter {
    type Item = Result<LogLine>;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(line) = self.pending.pop_front() {
                return Some(Ok(line));
            }
            let frame = match self.rt.block_on(self.stream.next())? {
                Ok(f) => f,
                Err(e) => return Some(Err(map_err(e))),
            };
            let (source, bytes) = match frame {
                LogOutput::StdErr { message } => (LogSource::Stderr, message),
                other => (LogSource::Stdout, other.into_bytes()),
            };
            let text = String::from_utf8_lossy(&bytes);
            for raw in text.split_terminator('\n') {
                let (at, rest) = time::split_timestamp(raw.trim_end_matches('\r'));
                self.pending.push_back(LogLine { at, source, text: rest.to_string() });
            }
        }
    }
}

struct EventIter {
    rt: Arc<tokio::runtime::Runtime>,
    stream: Pin<Box<dyn Stream<Item = std::result::Result<bollard::models::EventMessage, BollardError>> + Send>>,
}

impl Iterator for EventIter {
    type Item = Result<RuntimeEvent>;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let msg = match self.rt.block_on(self.stream.next())? {
                Ok(m) => m,
                Err(e) => return Some(Err(map_err(e))),
            };
            if let Some(ev) = convert::event(msg) {
                return Some(Ok(ev));
            }
        }
    }
}

fn status(e: &BollardError) -> Option<u16> {
    match e {
        BollardError::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

fn map_err(e: BollardError) -> RuntimeError {
    let kind = match &e {
        BollardError::DockerResponseServerError { status_code: 404, .. } => RuntimeErrorKind::NotFound,
        BollardError::DockerResponseServerError { status_code: 409, .. } => RuntimeErrorKind::Conflict,
        BollardError::RequestTimeoutError => RuntimeErrorKind::Timeout,
        BollardError::IOError { .. }
        | BollardError::HyperLegacyError { .. }
        | BollardError::HttpClientError { .. }
        | BollardError::SocketNotFoundError(_) => RuntimeErrorKind::Unavailable,
        _ => RuntimeErrorKind::Other,
    };
    RuntimeError::new(kind, e.to_string())
}

/// Errors while pulling are the registry's (auth, rate limit, missing image), unless the engine is gone.
fn registry_err(e: BollardError, reference: &str) -> RuntimeError {
    let mapped = map_err(e);
    match mapped.kind {
        RuntimeErrorKind::Unavailable | RuntimeErrorKind::Timeout => mapped,
        _ => RuntimeError::new(RuntimeErrorKind::Registry, format!("pull {reference}: {}", mapped.message)),
    }
}

