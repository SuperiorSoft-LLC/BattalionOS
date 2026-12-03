// SPDX-License-Identifier: MPL-2.0
//! Pure conversions between the contract's types and bollard's models. No I/O: unit-tested without Docker.

use battalion_services_api::manifest::Protocol;
use battalion_services_api::runtime::{
    ContainerInspect, ContainerSpec, ContainerStatus, ContainerView, EventKind, HealthStatus, HostView, Labels, MountView,
    PortView, Publish, RestartPolicy, RuntimeEvent,
};
use bollard::models::{
    ContainerCreateBody, ContainerInspectResponse, ContainerStateStatusEnum, ContainerSummary,
    ContainerSummaryStateEnum, EndpointSettings, EventMessage, HealthConfig, HealthStatusEnum, HostConfig, Mount,
    MountType, NetworkingConfig, PortBinding, RestartPolicy as DockerRestart, RestartPolicyNameEnum,
};
use std::collections::HashMap;

const MIB: i64 = 1024 * 1024;
const NS_PER_MS: i64 = 1_000_000;

/// Docker's `HostConfig.SecurityOpt` entry that stops a process from gaining privileges (setuid, file caps).
const NO_NEW_PRIVILEGES: &str = "no-new-privileges:true";

pub fn normalize_arch(a: &str) -> String {
    match a {
        "x86_64" | "amd64" => "amd64".into(),
        "aarch64" | "arm64" => "arm64".into(),
        other => other.to_string(),
    }
}

pub fn ceil_secs(ms: u64) -> i32 {
    ms.div_ceil(1000).min(i32::MAX as u64) as i32
}

/// The digest Docker recorded for `repository`. Answers the asked digest when Docker has it, otherwise the first
/// digest for the repository (the engine compares and refuses a mismatch), or `None` when there is none.
pub fn pulled_digest(repository: &str, asked: &str, repo_digests: &[String]) -> Option<String> {
    let mine: Vec<&str> = repo_digests
        .iter()
        .filter_map(|rd| rd.rsplit_once('@'))
        .filter(|(repo, _)| same_repository(repo, repository))
        .map(|(_, d)| d)
        .collect();
    if mine.contains(&asked) {
        return Some(asked.to_string());
    }
    mine.first().map(|d| d.to_string())
}

/// Docker normalises `docker.io/library/alpine` to `alpine` in `RepoDigests`.
fn same_repository(a: &str, b: &str) -> bool {
    fn norm(s: &str) -> &str {
        let s = s.strip_prefix("docker.io/").or_else(|| s.strip_prefix("index.docker.io/")).unwrap_or(s);
        s.strip_prefix("library/").unwrap_or(s)
    }
    norm(a) == norm(b)
}

/// `label=key=value` (or `label=key` for an empty value), all of which must match.
pub fn label_filters(labels: &Labels) -> HashMap<String, Vec<String>> {
    let mut f = HashMap::new();
    if !labels.is_empty() {
        let v = labels.iter().map(|(k, v)| if v.is_empty() { k.clone() } else { format!("{k}={v}") }).collect();
        f.insert("label".to_string(), v);
    }
    f
}

fn strip_slash(n: &str) -> String {
    n.strip_prefix('/').unwrap_or(n).to_string()
}

pub fn view(c: ContainerSummary) -> ContainerView {
    ContainerView {
        id: c.id.unwrap_or_default(),
        name: c.names.unwrap_or_default().first().map(|n| strip_slash(n)).unwrap_or_default(),
        image: c.image.unwrap_or_default(),
        status: c.state.map(summary_status).unwrap_or(ContainerStatus::Created),
        labels: c.labels.unwrap_or_default().into_iter().collect(),
    }
}

fn summary_status(s: ContainerSummaryStateEnum) -> ContainerStatus {
    use ContainerSummaryStateEnum as S;
    match s {
        S::RUNNING => ContainerStatus::Running,
        S::PAUSED => ContainerStatus::Paused,
        S::RESTARTING => ContainerStatus::Restarting,
        S::EXITED => ContainerStatus::Exited,
        S::DEAD => ContainerStatus::Dead,
        S::REMOVING => ContainerStatus::Removing,
        _ => ContainerStatus::Created,
    }
}

fn state_status(s: ContainerStateStatusEnum) -> ContainerStatus {
    use ContainerStateStatusEnum as S;
    match s {
        S::RUNNING => ContainerStatus::Running,
        S::PAUSED => ContainerStatus::Paused,
        S::RESTARTING => ContainerStatus::Restarting,
        S::EXITED | S::STOPPED | S::STOPPING => ContainerStatus::Exited,
        S::DEAD => ContainerStatus::Dead,
        S::REMOVING => ContainerStatus::Removing,
        _ => ContainerStatus::Created,
    }
}

fn health(s: Option<HealthStatusEnum>) -> HealthStatus {
    match s {
        Some(HealthStatusEnum::STARTING) => HealthStatus::Starting,
        Some(HealthStatusEnum::HEALTHY) => HealthStatus::Healthy,
        Some(HealthStatusEnum::UNHEALTHY) => HealthStatus::Unhealthy,
        _ => HealthStatus::None,
    }
}

/// `80/tcp` → (80, "tcp").
fn split_port(key: &str) -> Option<(u16, String)> {
    let (p, proto) = key.split_once('/').unwrap_or((key, "tcp"));
    Some((p.parse().ok()?, proto.to_string()))
}

/// The container as the engine sees it. `repo_digests` comes from the image (a second call), so the caller passes it.
pub fn inspect(c: ContainerInspectResponse, repo_digests: Vec<String>) -> ContainerInspect {
    let config = c.config.unwrap_or_default();
    let hc = c.host_config.unwrap_or_default();
    let host = HostView {
        privileged: hc.privileged.unwrap_or(false),
        network_mode: hc.network_mode.unwrap_or_default(),
        pid_mode: hc.pid_mode.unwrap_or_default(),
        ipc_mode: hc.ipc_mode.unwrap_or_default(),
        devices: hc.devices.is_some_and(|d| !d.is_empty()) || hc.device_requests.is_some_and(|d| !d.is_empty()),
        cap_add: hc.cap_add.unwrap_or_default(),
        restart_policy: hc.restart_policy.and_then(|r| r.name).map(|n| n.to_string()).unwrap_or_default(),
    };
    let state = c.state.unwrap_or_default();
    let net = c.network_settings.unwrap_or_default();
    let image_ref = config.image.clone().unwrap_or_default();
    let mut ports = Vec::new();
    for (key, bindings) in net.ports.unwrap_or_default() {
        let Some((container, protocol)) = split_port(&key) else { continue };
        match bindings.filter(|b| !b.is_empty()) {
            None => ports.push(PortView { container, protocol, host_ip: None, host_port: None }),
            Some(bs) => {
                for b in bs {
                    ports.push(PortView {
                        container,
                        protocol: protocol.clone(),
                        host_ip: b.host_ip.filter(|s| !s.is_empty()),
                        host_port: b.host_port.and_then(|p| p.parse().ok()),
                    });
                }
            }
        }
    }
    ports.sort_by(|a, b| (a.container, &a.protocol, a.host_port).cmp(&(b.container, &b.protocol, b.host_port)));
    let mut networks: Vec<String> = net.networks.unwrap_or_default().into_keys().collect();
    networks.sort();
    let exited = matches!(state.status, Some(ContainerStateStatusEnum::EXITED) | Some(ContainerStateStatusEnum::DEAD));
    ContainerInspect {
        id: c.id.unwrap_or_default(),
        name: strip_slash(&c.name.unwrap_or_default()),
        image: image_ref.clone(),
        image_digest: image_ref.rsplit_once('@').map(|(_, d)| d.to_string()),
        status: state.status.map(state_status).unwrap_or(ContainerStatus::Created),
        health: health(state.health.and_then(|h| h.status)),
        exit_code: if exited { state.exit_code } else { None },
        labels: config.labels.unwrap_or_default().into_iter().collect(),
        env: config.env.unwrap_or_default(),
        mounts: c
            .mounts
            .unwrap_or_default()
            .into_iter()
            .map(|m| MountView {
                kind: m.typ.map(|t| t.to_string()).unwrap_or_default(),
                source: m.name.filter(|n| !n.is_empty()).or(m.source).unwrap_or_default(),
                target: m.destination.unwrap_or_default(),
                read_only: !m.rw.unwrap_or(true),
            })
            .collect(),
        ports,
        networks,
        restart_count: c.restart_count.unwrap_or(0).max(0) as u64,
        repo_digests,
        created: c.created.map(|d| d.to_string()).unwrap_or_default(),
        host,
        command: config.cmd.filter(|v| !v.is_empty()),
        entrypoint: config.entrypoint.filter(|v| !v.is_empty()),
        user: config.user.filter(|u| !u.is_empty()),
    }
}

pub fn endpoint(alias: Option<&str>) -> EndpointSettings {
    EndpointSettings { aliases: alias.map(|a| vec![a.to_string()]), ..Default::default() }
}

/// Whether an engine label map carries `org.battalionos.managed=true` (exactly; `True`, `1` or `false` do not count).
pub fn is_managed(labels: &HashMap<String, String>) -> bool {
    labels.get(battalion_services_api::names::LABEL_MANAGED).map(String::as_str) == Some("true")
}

/// The create body. Hardening is not optional: ALL capabilities dropped (only `cap_add` comes back),
/// `no-new-privileges`, never privileged, named volumes and tmpfs only.
/// CM-SEC1: the runtime's own last check of a spec (the manifest checks come first; this holds even when a spec is built
/// some other way). `Some(reason)` refuses it:
/// - a network that shares a namespace (`host`, `container:<id>`): `network_mode` takes the first network as is;
/// - a capability outside the manifest allow list ([`battalion_services_api::manifest::CAP_ALLOW`]);
/// - a volume whose source is not a plain volume name (a path, a drive letter) or whose target is not a clean
///   absolute container path.
pub fn refused_spec(spec: &ContainerSpec) -> Option<String> {
    for n in &spec.networks {
        let l = n.to_ascii_lowercase();
        if l == "host" || l.starts_with("container:") || l.starts_with("service:") {
            return Some(format!("network '{n}' shares a namespace"));
        }
    }
    for c in &spec.cap_add {
        let bare = c.to_ascii_uppercase();
        let bare = bare.strip_prefix("CAP_").unwrap_or(&bare);
        if !battalion_services_api::manifest::CAP_ALLOW.contains(&bare) {
            return Some(format!("capability '{c}' is not on the allow list"));
        }
    }
    for v in &spec.volumes {
        let b = v.volume.as_bytes();
        let plain = !b.is_empty() && b.len() <= 255 && b[0].is_ascii_alphanumeric() && b.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'));
        if !plain {
            return Some(format!("volume source '{}' is not a volume name", v.volume));
        }
        if !battalion_services_api::ids::valid_container_path(&v.target) {
            return Some(format!("volume target '{}' is not a clean container path", v.target));
        }
    }
    None
}

pub fn create_body(spec: &ContainerSpec) -> ContainerCreateBody {
    let mut exposed = Vec::new();
    let mut bindings: HashMap<String, Option<Vec<PortBinding>>> = HashMap::new();
    for p in &spec.ports {
        let key = format!("{}/{}", p.container, protocol(p.protocol));
        exposed.push(key.clone());
        if let Some(publish) = p.publish {
            let host_ip = match publish {
                Publish::Loopback => "127.0.0.1",
                Publish::All => "",
            };
            let host_port = if p.host_port == 0 { String::new() } else { p.host_port.to_string() };
            bindings.entry(key).or_insert_with(|| Some(Vec::new())).get_or_insert_with(Vec::new).push(PortBinding {
                host_ip: Some(host_ip.into()),
                host_port: Some(host_port),
            });
        }
    }
    let mounts = spec
        .volumes
        .iter()
        .map(|v| Mount {
            target: Some(v.target.clone()),
            source: Some(v.volume.clone()),
            typ: Some(MountType::VOLUME),
            read_only: Some(v.read_only),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let tmpfs = (!spec.tmpfs.is_empty()).then(|| spec.tmpfs.iter().map(|t| (t.clone(), String::new())).collect());
    let host = HostConfig {
        memory: spec.memory_mb.map(|mb| mb as i64 * MIB),
        nano_cpus: spec.cpus.map(|c| (c * 1e9) as i64),
        port_bindings: (!bindings.is_empty()).then_some(bindings),
        mounts: (!mounts.is_empty()).then_some(mounts),
        tmpfs,
        cap_drop: Some(vec!["ALL".into()]),
        cap_add: (!spec.cap_add.is_empty()).then(|| spec.cap_add.clone()),
        privileged: Some(false),
        readonly_rootfs: Some(spec.read_only_root),
        security_opt: Some(vec![NO_NEW_PRIVILEGES.into()]),
        restart_policy: Some(DockerRestart {
            name: Some(match spec.restart {
                RestartPolicy::No => RestartPolicyNameEnum::NO,
                RestartPolicy::UnlessStopped => RestartPolicyNameEnum::UNLESS_STOPPED,
            }),
            maximum_retry_count: None,
        }),
        network_mode: spec.networks.first().cloned(),
        ..Default::default()
    };
    let networking_config = spec.networks.first().map(|n| NetworkingConfig {
        endpoints_config: Some(HashMap::from([(n.clone(), endpoint(spec.network_alias.as_deref()))])),
    });
    ContainerCreateBody {
        image: Some(spec.image.pull_ref()),
        user: spec.user.clone(),
        env: Some(spec.env.iter().map(|(k, v)| format!("{k}={v}")).collect()),
        cmd: spec.command.clone(),
        entrypoint: spec.entrypoint.clone(),
        labels: Some(spec.labels.clone().into_iter().collect()),
        exposed_ports: (!exposed.is_empty()).then_some(exposed),
        healthcheck: spec.healthcheck.as_ref().map(|h| HealthConfig {
            test: Some(h.test.clone()),
            interval: Some(h.interval_ms as i64 * NS_PER_MS),
            timeout: Some(h.timeout_ms as i64 * NS_PER_MS),
            retries: Some(h.retries as i64),
            start_period: Some(h.start_period_ms as i64 * NS_PER_MS),
            start_interval: None,
        }),
        stop_timeout: spec.stop_timeout_ms.map(|ms| ceil_secs(ms) as i64),
        host_config: Some(host),
        networking_config,
        ..Default::default()
    }
}

fn protocol(p: Protocol) -> &'static str {
    match p {
        Protocol::Tcp => "tcp",
        Protocol::Udp => "udp",
    }
}

/// Attributes Docker adds to a container event that are not labels.
const EVENT_ATTRS: &[&str] = &["image", "name", "exitCode", "execDuration", "signal"];

pub fn event(m: EventMessage) -> Option<RuntimeEvent> {
    let action = m.action?;
    let (kind, health_status) = if action == "die" {
        (EventKind::Die, None)
    } else if action == "oom" {
        (EventKind::Oom, None)
    } else {
        // Anything else (start, stop, ...) is not an event the engine watches.
        let h = action.strip_prefix("health_status")?.trim_start_matches(':').trim();
        let hs = match h {
            "healthy" => HealthStatus::Healthy,
            "unhealthy" => HealthStatus::Unhealthy,
            "starting" => HealthStatus::Starting,
            _ => HealthStatus::None,
        };
        (EventKind::HealthStatus, Some(hs))
    };
    let actor = m.actor.unwrap_or_default();
    let attrs = actor.attributes.unwrap_or_default();
    let exit_code = attrs.get("exitCode").and_then(|c| c.parse().ok());
    let labels = attrs.into_iter().filter(|(k, _)| !EVENT_ATTRS.contains(&k.as_str())).collect();
    let at = m
        .time_nano
        .map(|ns| ns / NS_PER_MS)
        .or(m.time.map(|s| s * 1000))
        .unwrap_or(0)
        .max(0) as u64;
    Some(RuntimeEvent { kind, container_id: actor.id.unwrap_or_default(), labels, health: health_status, exit_code, at })
}

#[cfg(test)]
mod tests {
    use super::*;
    use battalion_services_api::runtime::{HealthcheckSpec, ImageRef, PortSpec, VolumeMount};
    use bollard::models::EventActor;
    use std::collections::BTreeMap;

    fn spec() -> ContainerSpec {
        ContainerSpec {
            name: "bos-web".into(),
            image: ImageRef { repository: "ghcr.io/x/web".into(), digest: "sha256:ab".into() },
            labels: BTreeMap::from([("org.battalionos.managed".into(), "true".into())]),
            env: BTreeMap::from([("A".into(), "1".into())]),
            command: None,
            entrypoint: None,
            user: Some("1000".into()),
            ports: vec![
                PortSpec { container: 80, protocol: Protocol::Tcp, publish: Some(Publish::Loopback), host_port: 0 },
                PortSpec { container: 53, protocol: Protocol::Udp, publish: Some(Publish::All), host_port: 5353 },
                PortSpec { container: 9000, protocol: Protocol::Tcp, publish: None, host_port: 0 },
            ],
            volumes: vec![VolumeMount { volume: "bos-web-data".into(), target: "/data".into(), read_only: false }],
            tmpfs: vec!["/tmp".into()],
            networks: vec!["bos-edge".into(), "bos-postgres".into()],
            network_alias: Some("web".into()),
            memory_mb: Some(64),
            cpus: Some(0.5),
            cap_add: vec!["NET_BIND_SERVICE".into()],
            read_only_root: true,
            restart: RestartPolicy::UnlessStopped,
            healthcheck: Some(HealthcheckSpec {
                test: vec!["CMD".into(), "true".into()],
                interval_ms: 1000,
                timeout_ms: 500,
                retries: 3,
                start_period_ms: 2000,
            }),
            stop_timeout_ms: Some(1500),
        }
    }

    #[test]
    fn managed_label_must_be_exactly_true() {
        let m = |v: &str| HashMap::from([(battalion_services_api::names::LABEL_MANAGED.to_string(), v.to_string())]);
        assert!(is_managed(&m("true")));
        for v in ["false", "True", "1", "", "true "] {
            assert!(!is_managed(&m(v)), "{v:?}");
        }
        assert!(!is_managed(&HashMap::new()));
    }

    #[test]
    fn create_body_is_hardened_and_complete() {
        let b = create_body(&spec());
        let h = b.host_config.as_ref().unwrap();
        assert_eq!(h.cap_drop.as_deref(), Some(&["ALL".to_string()][..]));
        assert_eq!(h.cap_add.as_deref(), Some(&["NET_BIND_SERVICE".to_string()][..]));
        assert_eq!(h.privileged, Some(false));
        assert_eq!(h.security_opt.as_deref(), Some(&[NO_NEW_PRIVILEGES.to_string()][..]));
        assert!(h.binds.is_none());
        assert_eq!(h.readonly_rootfs, Some(true));
        assert_eq!(h.memory, Some(64 * MIB));
        assert_eq!(h.nano_cpus, Some(500_000_000));
        let pb = h.port_bindings.as_ref().unwrap();
        let web = pb["80/tcp"].as_ref().unwrap();
        assert_eq!(web[0].host_ip.as_deref(), Some("127.0.0.1"));
        assert_eq!(web[0].host_port.as_deref(), Some(""));
        let dns = pb["53/udp"].as_ref().unwrap();
        assert_eq!(dns[0].host_ip.as_deref(), Some(""));
        assert_eq!(dns[0].host_port.as_deref(), Some("5353"));
        assert!(!pb.contains_key("9000/tcp"), "an unpublished port is not bound");
        assert!(b.exposed_ports.as_ref().unwrap().contains(&"9000/tcp".to_string()));
        let m = &h.mounts.as_ref().unwrap()[0];
        assert_eq!(m.typ, Some(MountType::VOLUME));
        assert_eq!(m.source.as_deref(), Some("bos-web-data"));
        assert_eq!(h.network_mode.as_deref(), Some("bos-edge"));
        let eps = b.networking_config.as_ref().unwrap().endpoints_config.as_ref().unwrap();
        assert_eq!(eps.len(), 1, "only the first network is joined at create");
        assert_eq!(eps["bos-edge"].aliases.as_deref(), Some(&["web".to_string()][..]));
        assert_eq!(b.image.as_deref(), Some("ghcr.io/x/web@sha256:ab"));
        assert_eq!(b.env.as_deref(), Some(&["A=1".to_string()][..]));
        assert_eq!(b.stop_timeout, Some(2));
        let hc = b.healthcheck.unwrap();
        assert_eq!(hc.interval, Some(1_000_000_000));
        assert_eq!(hc.start_period, Some(2_000_000_000));
    }

    #[test]
    fn digest_matching() {
        let rd = vec!["alpine@sha256:aa".to_string(), "ghcr.io/x/y@sha256:bb".to_string()];
        assert_eq!(pulled_digest("docker.io/library/alpine", "sha256:aa", &rd).as_deref(), Some("sha256:aa"));
        assert_eq!(pulled_digest("ghcr.io/x/y", "sha256:zz", &rd).as_deref(), Some("sha256:bb"));
        assert_eq!(pulled_digest("ghcr.io/other", "sha256:aa", &rd), None);
    }

    #[test]
    fn label_filter_forms() {
        let l = BTreeMap::from([("a".to_string(), "1".to_string()), ("b".to_string(), String::new())]);
        let f = label_filters(&l);
        assert_eq!(f["label"], vec!["a=1".to_string(), "b".to_string()]);
        assert!(label_filters(&BTreeMap::new()).is_empty());
    }

    #[test]
    fn events_map() {
        let mk = |action: &str, attrs: &[(&str, &str)]| EventMessage {
            action: Some(action.into()),
            actor: Some(EventActor {
                id: Some("c1".into()),
                attributes: Some(attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()),
            }),
            time_nano: Some(5_000_000_000),
            ..Default::default()
        };
        let die = event(mk("die", &[("exitCode", "3"), ("name", "bos-x"), ("org.battalionos.managed", "true")])).unwrap();
        assert_eq!(die.kind, EventKind::Die);
        assert_eq!(die.exit_code, Some(3));
        assert_eq!(die.at, 5000);
        assert_eq!(die.labels.len(), 1);
        let hs = event(mk("health_status: unhealthy", &[])).unwrap();
        assert_eq!((hs.kind, hs.health), (EventKind::HealthStatus, Some(HealthStatus::Unhealthy)));
        assert_eq!(event(mk("oom", &[])).unwrap().kind, EventKind::Oom);
        assert!(event(mk("start", &[])).is_none());
    }

    #[test]
    fn arch_and_secs() {
        assert_eq!(normalize_arch("x86_64"), "amd64");
        assert_eq!(normalize_arch("aarch64"), "arm64");
        assert_eq!(ceil_secs(1), 1);
        assert_eq!(ceil_secs(0), 0);
        assert_eq!(ceil_secs(10_000), 10);
    }
}
