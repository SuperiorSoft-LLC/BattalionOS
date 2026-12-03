// SPDX-License-Identifier: MPL-2.0
//! CM-B4: the manager's runtime, with every failure written to the manager's log. A refusal on the wire carries only its
//! code (`internal` for most Docker errors, design section 3.1); the reason has to be readable on the server with
//! `docker logs battalion-cloud-manager`. Docker's error texts name images, containers and paths, never env values.

use battalion_services_api::runtime::*;
use battalion_services_api::ContainerRuntime;

pub struct Logged(pub Box<dyn ContainerRuntime>);

fn seen<T>(what: &str, r: Result<T>) -> Result<T> {
    if let Err(e) = &r {
        crate::log(&format!("docker {what}: {e}"));
    }
    r
}

impl ContainerRuntime for Logged {
    fn info(&self) -> Result<RuntimeInfo> {
        seen("info", self.0.info())
    }
    fn pull(&self, image: &ImageRef, auth: Option<&RegistryAuth>) -> Result<Digest> {
        seen(&format!("pull {}", image.pull_ref()), self.0.pull(image, auth))
    }
    fn registry_has(&self, image: &ImageRef, auth: Option<&RegistryAuth>) -> Result<bool> {
        seen(&format!("registry_has {}", image.pull_ref()), self.0.registry_has(image, auth))
    }
    fn list(&self, filter: &ListFilter) -> Result<Vec<ContainerView>> {
        seen("list", self.0.list(filter))
    }
    fn inspect(&self, id: &str) -> Result<ContainerInspect> {
        // "No such container" is a normal answer (the list and the planner ask for names that may not exist yet).
        self.0.inspect(id)
    }
    fn create(&self, spec: &ContainerSpec) -> Result<String> {
        seen("create", self.0.create(spec))
    }
    fn start(&self, id: &str) -> Result<()> {
        seen(&format!("start {id}"), self.0.start(id))
    }
    fn stop(&self, id: &str, timeout_ms: u64) -> Result<()> {
        seen(&format!("stop {id}"), self.0.stop(id, timeout_ms))
    }
    fn start_watched(&self, id: &str) -> Result<()> {
        seen(&format!("start {id}"), self.0.start_watched(id))
    }
    fn stop_watched(&self, id: &str, timeout_ms: u64) -> Result<()> {
        seen(&format!("stop {id}"), self.0.stop_watched(id, timeout_ms))
    }
    fn remove(&self, id: &str) -> Result<()> {
        seen(&format!("remove {id}"), self.0.remove(id))
    }
    fn rename(&self, id: &str, name: &str) -> Result<()> {
        seen(&format!("rename {id}"), self.0.rename(id, name))
    }
    fn exec(&self, id: &str, cmd: &[String], timeout_ms: u64) -> Result<ExecResult> {
        seen(&format!("exec in {id}"), self.0.exec(id, cmd, timeout_ms))
    }
    fn put_archive(&self, id: &str, path: &str, tar: &[u8]) -> Result<()> {
        seen(&format!("put_archive {id}"), self.0.put_archive(id, path, tar))
    }
    fn logs(&self, id: &str, opts: &LogOptions) -> Result<LogStream> {
        seen(&format!("logs {id}"), self.0.logs(id, opts))
    }
    fn events(&self) -> Result<EventStream> {
        seen("events", self.0.events())
    }
    fn ensure_network(&self, name: &str, internal: bool) -> Result<()> {
        seen(&format!("network {name}"), self.0.ensure_network(name, internal))
    }
    fn ensure_volume(&self, name: &str, labels: &Labels) -> Result<VolumeCreated> {
        seen(&format!("volume {name}"), self.0.ensure_volume(name, labels))
    }
    fn remove_volume(&self, name: &str) -> Result<()> {
        seen(&format!("remove volume {name}"), self.0.remove_volume(name))
    }
}
