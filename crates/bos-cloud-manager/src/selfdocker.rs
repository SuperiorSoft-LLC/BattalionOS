// SPDX-License-Identifier: MPL-2.0
//! [`SelfRuntime`] over the Docker Engine API (bollard): the takeover's view of the manager's OWN containers.
//!
//! Kept apart from `battalion-docker`'s `ContainerRuntime` on purpose: that runtime's rails say no container it makes
//! ever gets a bind mount or the managed label is missing, and the manager's own container has both the Docker socket
//! bind and no managed label (cloud-init made it). This runtime instead clones the manager's container exactly (its
//! `Config` and `HostConfig` as Docker reports them) and it refuses to create, rename, change or remove any container
//! whose name is not one of the manager's four ([`is_own_name`]).

use crate::takeover::{is_own_name, CView, CloneSpec, SelfRuntime};
use bollard::errors::Error as BollardError;
use bollard::models::{ContainerCreateBody, ContainerUpdateBody};
use bollard::query_parameters as qp;
use bollard::Docker;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub struct SelfDocker {
    docker: Docker,
    rt: Arc<tokio::runtime::Runtime>,
    /// The manager's container name: the base of the four names this runtime may touch.
    base: String,
}

fn status(e: &BollardError) -> Option<u16> {
    match e {
        BollardError::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

fn msg(e: BollardError) -> String {
    match e {
        BollardError::DockerResponseServerError { status_code, message } => format!("docker {status_code}: {message}"),
        other => other.to_string(),
    }
}

impl SelfDocker {
    /// `socket`: an explicit socket path, or the platform default.
    pub fn connect(socket: Option<&str>, base: &str, request_timeout_secs: u64) -> Result<SelfDocker, String> {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("bos-self-docker").enable_all().build().map_err(|e| format!("tokio runtime: {e}"))?;
        let _guard = rt.enter();
        let docker = match socket {
            Some(p) => Docker::connect_with_local(p, request_timeout_secs, bollard::API_DEFAULT_VERSION),
            None => Docker::connect_with_local_defaults(),
        }
        .map_err(msg)?
        .with_timeout(Duration::from_secs(request_timeout_secs));
        Ok(SelfDocker { docker, rt: Arc::new(rt), base: base.to_string() })
    }

    fn block<T>(&self, f: impl std::future::Future<Output = Result<T, BollardError>>) -> Result<T, String> {
        self.rt.block_on(f).map_err(msg)
    }

    fn raw(&self, id: &str) -> Result<Option<Value>, String> {
        match self.rt.block_on(self.docker.inspect_container(id, None)) {
            Ok(c) => serde_json::to_value(c).map(Some).map_err(|e| e.to_string()),
            Err(e) if status(&e) == Some(404) => Ok(None),
            Err(e) => Err(msg(e)),
        }
    }

    /// The container behind `id`, which must carry one of the manager's names.
    fn own(&self, id: &str) -> Result<CView, String> {
        let c = self.inspect(id)?.ok_or_else(|| format!("no container {id}"))?;
        if !is_own_name(&self.base, &c.name) {
            return Err(format!("refused: {} is not a manager container", c.name));
        }
        Ok(c)
    }

    fn image_env(&self, image: &str) -> Vec<String> {
        self.rt
            .block_on(self.docker.inspect_image(image, None::<qp::InspectImageOptions>))
            .ok()
            .and_then(|i| serde_json::to_value(i).ok())
            .and_then(|v| v["Config"]["Env"].as_array().cloned())
            .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    }

    fn image_id(&self, reference: &str) -> Result<Option<String>, String> {
        match self.rt.block_on(self.docker.inspect_image(reference, None::<qp::InspectImageOptions>)) {
            Ok(i) => Ok(i.id),
            Err(e) if status(&e) == Some(404) => Ok(None),
            Err(e) => Err(msg(e)),
        }
    }
}

fn view(v: &Value) -> CView {
    let s = |p: &Value| p.as_str().unwrap_or_default().to_string();
    CView {
        id: s(&v["Id"]),
        name: s(&v["Name"]).trim_start_matches('/').to_string(),
        image: s(&v["Image"]),
        running: v["State"]["Running"].as_bool().unwrap_or(false),
        status: s(&v["State"]["Status"]),
        restart: v["HostConfig"]["RestartPolicy"]["Name"].as_str().filter(|n| !n.is_empty()).unwrap_or("no").to_string(),
        cmd: v["Config"]["Cmd"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
    }
}

/// The user's environment of a container: its env minus what its image set, minus the stripped keys.
pub fn user_env(container_env: &[String], image_env: &[String], strip: &[String]) -> Vec<String> {
    container_env
        .iter()
        .filter(|e| !image_env.contains(e))
        .filter(|e| !strip.iter().any(|k| e.split_once('=').map(|(name, _)| name) == Some(k.as_str())))
        .cloned()
        .collect()
}

/// The create body of a clone: the source's `Config` and `HostConfig` as inspected, with the spec's image, command,
/// environment and restart policy. The entrypoint comes from the new image; with host networking Docker refuses a
/// hostname, so none is copied.
pub fn clone_body(src: &Value, spec: &CloneSpec, env: Vec<String>) -> Value {
    let mut cfg = src["Config"].clone();
    let mut host = src["HostConfig"].clone();
    if let Some(o) = cfg.as_object_mut() {
        for k in ["Hostname", "Domainname", "Entrypoint", "Image", "Cmd", "Env"] {
            o.remove(k);
        }
        o.insert("Image".into(), json!(spec.image));
        o.insert("Cmd".into(), json!(spec.cmd));
        o.insert("Env".into(), json!(env));
        if spec.no_healthcheck {
            o.insert("Healthcheck".into(), json!({"Test": ["NONE"]}));
        }
    }
    if let Some(h) = host.as_object_mut() {
        h.insert("RestartPolicy".into(), json!({"Name": spec.restart, "MaximumRetryCount": 0}));
    }
    if let Some(o) = cfg.as_object_mut() {
        o.insert("HostConfig".into(), host);
    }
    cfg
}

impl SelfRuntime for SelfDocker {
    fn inspect(&self, name_or_id: &str) -> Result<Option<CView>, String> {
        Ok(self.raw(name_or_id)?.as_ref().map(view))
    }

    fn resolve_image(&self, reference: &str, digest: &str) -> Result<String, String> {
        // A locally built image: its id is the digest.
        if let Some(id) = self.image_id(digest)? {
            if id == digest {
                return Ok(id);
            }
        }
        // A registry image already pulled, or pulled now; Docker checks the content against the digest.
        let pinned = format!("{reference}@{digest}");
        if let Some(id) = self.image_id(&pinned)? {
            return Ok(id);
        }
        self.rt.block_on(async {
            let opts = qp::CreateImageOptions { from_image: Some(pinned.clone()), ..Default::default() };
            let mut s = self.docker.create_image(Some(opts), None, None);
            while let Some(item) = s.next().await {
                item.map_err(msg)?;
            }
            Ok::<_, String>(())
        })?;
        self.image_id(&pinned)?.ok_or_else(|| format!("{pinned} is not present after the pull"))
    }

    fn clone_container(&self, src_id: &str, spec: &CloneSpec) -> Result<String, String> {
        if !is_own_name(&self.base, &spec.name) {
            return Err(format!("refused: {} is not a manager container name", spec.name));
        }
        self.own(src_id)?;
        let src = self.raw(src_id)?.ok_or_else(|| format!("no container {src_id}"))?;
        let container_env: Vec<String> = src["Config"]["Env"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let image_env = self.image_env(src["Image"].as_str().unwrap_or_default());
        let body = clone_body(&src, spec, user_env(&container_env, &image_env, &spec.strip_env));
        let body: ContainerCreateBody = serde_json::from_value(body).map_err(|e| format!("clone body: {e}"))?;
        let opts = qp::CreateContainerOptions { name: Some(spec.name.clone()), ..Default::default() };
        Ok(self.block(self.docker.create_container(Some(opts), body))?.id)
    }

    fn start(&self, id: &str) -> Result<(), String> {
        let c = self.own(id)?;
        match self.rt.block_on(self.docker.start_container(&c.id, None)) {
            Ok(_) => Ok(()),
            Err(e) if status(&e) == Some(304) => Ok(()),
            Err(e) => Err(msg(e)),
        }
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        let c = match self.inspect(id)? {
            None => return Ok(()),
            Some(c) => c,
        };
        if !is_own_name(&self.base, &c.name) {
            return Err(format!("refused: {} is not a manager container", c.name));
        }
        let opts = qp::RemoveContainerOptions { force: true, v: false, link: false };
        match self.rt.block_on(self.docker.remove_container(&c.id, Some(opts))) {
            Ok(()) => Ok(()),
            Err(e) if matches!(status(&e), Some(404) | Some(409)) => Ok(()), // gone, or already being removed
            Err(e) => Err(msg(e)),
        }
    }

    fn rename(&self, id: &str, name: &str) -> Result<(), String> {
        if !is_own_name(&self.base, name) {
            return Err(format!("refused: {name} is not a manager container name"));
        }
        let c = self.own(id)?;
        if c.name == name {
            return Ok(());
        }
        self.block(self.docker.rename_container(&c.id, qp::RenameContainerOptions { name: name.to_string() }))
    }

    fn set_restart(&self, id: &str, policy: &str) -> Result<(), String> {
        let c = self.own(id)?;
        let body: ContainerUpdateBody = serde_json::from_value(json!({"RestartPolicy": {"Name": policy, "MaximumRetryCount": 0}})).map_err(|e| e.to_string())?;
        self.block(self.docker.update_container(&c.id, body))
    }

    fn ping(&self) -> Result<(), String> {
        self.block(self.docker.ping()).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clone_keeps_mounts_and_network_and_replaces_image_cmd_env_restart() {
        let src = json!({
            "Image": "sha256:old",
            "Config": {"Hostname": "docker-desktop", "Image": "bos:v1", "Cmd": ["serve", "--config", "/c"], "Entrypoint": ["/bos-cloud-manager"],
                       "Env": ["PATH=/bin", "X=1"], "Labels": {"a": "b"}},
            "HostConfig": {"Binds": ["/var/run/docker.sock:/var/run/docker.sock", "vol:/state"], "NetworkMode": "host",
                           "RestartPolicy": {"Name": "unless-stopped", "MaximumRetryCount": 0}}
        });
        let spec = CloneSpec { name: "m-next".into(), image: "sha256:new".into(), cmd: vec!["serve".into(), "--takeover-tx".into(), "t".into()], strip_env: vec![], restart: "no".into(), no_healthcheck: false };
        let b = clone_body(&src, &spec, vec!["X=1".into()]);
        assert_eq!(b["Image"], "sha256:new");
        assert_eq!(b["Cmd"][1], "--takeover-tx");
        assert!(b.get("Entrypoint").is_none() && b.get("Hostname").is_none());
        assert_eq!(b["Env"], json!(["X=1"]));
        assert_eq!(b["Labels"]["a"], "b");
        assert_eq!(b["HostConfig"]["Binds"][0], "/var/run/docker.sock:/var/run/docker.sock");
        assert_eq!(b["HostConfig"]["NetworkMode"], "host");
        assert_eq!(b["HostConfig"]["RestartPolicy"]["Name"], "no");
        let parsed: ContainerCreateBody = serde_json::from_value(b).unwrap();
        assert_eq!(parsed.image.as_deref(), Some("sha256:new"));
        assert!(parsed.host_config.unwrap().binds.unwrap().len() == 2);
    }

    #[test]
    fn user_env_drops_image_env_and_crash_controls() {
        let c = ["PATH=/bin".to_string(), "A=1".into(), "BATTALION_KILL_AT=old.x".into()];
        let i = ["PATH=/bin".to_string()];
        assert_eq!(user_env(&c, &i, &["BATTALION_KILL_AT".into()]), vec!["A=1".to_string()]);
        assert_eq!(user_env(&c, &i, &[]).len(), 2);
    }
}
