// SPDX-License-Identifier: MPL-2.0
//! CM-SEC1: the CLOUD-MANAGER 4.9 rows the Docker runtime's own rails enforce, without a Docker engine: every check here
//! refuses BEFORE any call reaches the engine, so the runtime points at a pipe/socket that does not exist and a refusal
//! that tried the engine would show up as `Unavailable` instead.
//!
//! - T5 (registry or network attacker on the pull): a container is always created from `repository@digest`.
//! - T6 (malicious manifest), defence in depth under the manifest checks: no shared network namespace, no capability
//!   off the allow list, no path as a volume source (CM-SEC1 added these rails to `create`).
//! - T7 (foreign containers): `create` refuses a spec without the managed label. Removing an unmanaged container or
//!   volume needs an engine: `tests/docker_desktop.rs` (BOS_DOCKER_IT=1) covers it.

use battalion_docker::{DockerConfig, DockerRuntime, Endpoint};
use battalion_services_api::manifest::Protocol;
use battalion_services_api::runtime::{ContainerRuntime, ContainerSpec, ImageRef, PortSpec, Publish, RestartPolicy, RuntimeErrorKind, VolumeMount};
use std::collections::BTreeMap;

fn nowhere() -> DockerRuntime {
    let path = if cfg!(windows) { "npipe:////./pipe/cm-sec1-no-such-engine".to_string() } else { "/nonexistent/cm-sec1/docker.sock".to_string() };
    DockerRuntime::connect(&DockerConfig { endpoint: Endpoint::Path(path), request_timeout_secs: 2, worker_threads: 1 }).unwrap()
}

fn spec() -> ContainerSpec {
    ContainerSpec {
        name: "bos-web".into(),
        image: ImageRef { repository: "ghcr.io/x/web".into(), digest: format!("sha256:{}", "ab".repeat(32)) },
        labels: BTreeMap::from([("org.battalionos.managed".into(), "true".into())]),
        env: BTreeMap::new(),
        command: None,
        entrypoint: None,
        user: None,
        ports: vec![PortSpec { container: 80, protocol: Protocol::Tcp, publish: Some(Publish::Loopback), host_port: 0 }],
        volumes: vec![VolumeMount { volume: "bos-web-data".into(), target: "/data".into(), read_only: false }],
        tmpfs: vec![],
        networks: vec!["bos-edge".into()],
        network_alias: Some("web".into()),
        memory_mb: Some(64),
        cpus: None,
        cap_add: vec!["NET_BIND_SERVICE".into()],
        read_only_root: true,
        restart: RestartPolicy::UnlessStopped,
        healthcheck: None,
        stop_timeout_ms: None,
    }
}

fn refused(edit: impl FnOnce(&mut ContainerSpec)) -> String {
    let mut s = spec();
    edit(&mut s);
    let e = nowhere().create(&s).unwrap_err();
    assert_eq!(e.kind, RuntimeErrorKind::Other, "refused before the engine, not '{}'", e.message);
    assert!(e.message.contains("refused"), "{}", e.message);
    e.message
}

#[test]
fn baseline_a_good_spec_reaches_the_engine() {
    // The control: with nothing to refuse, the call goes to the (absent) engine.
    let e = nowhere().create(&spec()).unwrap_err();
    assert_ne!(e.kind, RuntimeErrorKind::Other, "{}", e.message);
}

#[test]
fn t7_a_spec_without_the_managed_label_is_refused() {
    refused(|s| {
        s.labels.clear();
    });
    refused(|s| {
        s.labels.insert("org.battalionos.managed".into(), "TRUE".into());
    });
}

#[test]
fn t6_no_shared_network_namespace() {
    for n in ["host", "HOST", "container:bos-cloud-manager", "Container:abc", "service:x"] {
        let m = refused(|s| s.networks = vec![n.into()]);
        assert!(m.contains("namespace"), "{m}");
    }
    // Also as a second network.
    refused(|s| s.networks.push("host".into()));
}

#[test]
fn t6_no_capability_off_the_allow_list() {
    for c in ["SYS_ADMIN", "CAP_SYS_ADMIN", "NET_ADMIN", "SYS_PTRACE", "ALL", "sys_module"] {
        let m = refused(|s| s.cap_add = vec![c.into()]);
        assert!(m.contains("capability"), "{m}");
    }
}

#[test]
fn t6_no_path_as_a_volume_source() {
    for src in ["/", "/var/run/docker.sock", "C:\\Users", "c:/x", "../x", ".hidden", "", "a/b", "\\\\.\\pipe\\docker_engine"] {
        let m = refused(|s| s.volumes = vec![VolumeMount { volume: src.into(), target: "/data".into(), read_only: false }]);
        assert!(m.contains("volume"), "{m}");
    }
    for t in ["/", "data", "/a/../etc", "/a//b", "C:\\x"] {
        refused(|s| s.volumes = vec![VolumeMount { volume: "bos-web-data".into(), target: t.into(), read_only: false }]);
    }
}

#[test]
fn t5_a_container_is_always_created_from_its_digest() {
    let s = spec();
    let r = s.image.pull_ref();
    assert_eq!(r, format!("ghcr.io/x/web@sha256:{}", "ab".repeat(32)));
    assert!(!r.contains(":latest") && r.contains('@'));
}
