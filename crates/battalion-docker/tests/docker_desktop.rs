// SPDX-License-Identifier: MPL-2.0
//! Opt-in integration test against a real Docker engine (Docker Desktop on Windows, the socket on Linux).
//!
//! ```text
//! BOS_DOCKER_IT=1 cargo test -p battalion-docker --test docker_desktop -- --ignored --nocapture
//! ```
//!
//! It touches only objects named `bos-test-a3-*`, binds no fixed host port (a loopback auto port only), and removes
//! everything it made, also when an assertion fails. `BOS_TEST_IMAGE=<repo>@<digest>` overrides the tiny image.

use battalion_docker::DockerRuntime;
use battalion_services_api::manifest::Protocol;
use battalion_services_api::names::{LABEL_INSTANCE, LABEL_MANAGED};
use battalion_services_api::runtime::*;
use bollard::query_parameters as qp;
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PREFIX: &str = "bos-test-a3-";
const INSTANCE: &str = "bos-test-a3-instance";
/// busybox 1.37.0 (multi-arch index digest).
const DEFAULT_IMAGE: &str = "busybox@sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec";

fn n(s: &str) -> String {
    format!("{PREFIX}{s}")
}

fn labels(instance: &str) -> Labels {
    BTreeMap::from([(LABEL_MANAGED.to_string(), "true".to_string()), (LABEL_INSTANCE.to_string(), instance.to_string())])
}

/// Removes every `bos-test-a3-*` container, volume and network, on success and on panic. Name-prefix only.
struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let d = bollard::Docker::connect_with_local_defaults().unwrap();
            let all = d.list_containers(Some(qp::ListContainersOptions { all: true, ..Default::default() })).await.unwrap_or_default();
            for c in all {
                let ours = c.names.unwrap_or_default().iter().any(|n| n.trim_start_matches('/').starts_with(PREFIX));
                if ours {
                    let id = c.id.unwrap_or_default();
                    let _ = d.remove_container(&id, Some(qp::RemoveContainerOptions { force: true, ..Default::default() })).await;
                }
            }
            let vols = d.list_volumes(None::<qp::ListVolumesOptions>).await.ok().and_then(|v| v.volumes).unwrap_or_default();
            for v in vols.into_iter().filter(|v| v.name.starts_with(PREFIX)) {
                let _ = d.remove_volume(&v.name, None::<qp::RemoveVolumeOptions>).await;
            }
            let nets = d.list_networks(None::<qp::ListNetworksOptions>).await.unwrap_or_default();
            for net in nets {
                if let Some(name) = net.name.filter(|x| x.starts_with(PREFIX)) {
                    let _ = d.remove_network(&name).await;
                }
            }
        });
    }
}

/// A one-file ustar archive.
fn tar_one(name: &str, body: &[u8]) -> Vec<u8> {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..107].copy_from_slice(b"0000644");
    h[108..115].copy_from_slice(b"0000000");
    h[116..123].copy_from_slice(b"0000000");
    h[124..135].copy_from_slice(format!("{:011o}", body.len()).as_bytes());
    h[136..147].copy_from_slice(b"00000000000");
    h[156] = b'0';
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|b| *b as u32).sum();
    h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    let mut out = h.to_vec();
    out.extend_from_slice(body);
    out.resize(out.len().div_ceil(512) * 512, 0);
    out.extend_from_slice(&[0u8; 1024]);
    out
}

fn wait_event(rx: &mpsc::Receiver<RuntimeEvent>, id: &str, want: impl Fn(&RuntimeEvent) -> bool, secs: u64) -> RuntimeEvent {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let ev = rx.recv_timeout(left).unwrap_or_else(|_| panic!("no matching event for {id} in {secs}s"));
        if ev.container_id == id && want(&ev) {
            return ev;
        }
    }
}

#[test]
#[ignore = "needs a Docker engine: BOS_DOCKER_IT=1 cargo test -p battalion-docker --test docker_desktop -- --ignored"]
fn docker_runtime_end_to_end() {
    if std::env::var("BOS_DOCKER_IT").as_deref() != Ok("1") {
        eprintln!("skipped: set BOS_DOCKER_IT=1 to run against Docker");
        return;
    }
    let _cleanup = Cleanup;
    drop(Cleanup); // start from a clean slate if an earlier run was killed

    let rt = DockerRuntime::connect_local().expect("connect");
    rt.ping().expect("engine answers");

    // info
    let info = rt.info().unwrap();
    assert_eq!(info.os, "linux");
    assert!(["amd64", "arm64"].contains(&info.arch.as_str()), "arch {}", info.arch);
    assert!(info.total_memory_mb > 0 && !info.engine_version.is_empty());
    println!("PASS info: {} {} MB, engine {}", info.platform(), info.total_memory_mb, info.engine_version);

    // pull by digest
    let image_s = std::env::var("BOS_TEST_IMAGE").unwrap_or_else(|_| DEFAULT_IMAGE.to_string());
    let (repo, digest) = image_s.split_once('@').expect("image is repo@digest");
    let image = ImageRef { repository: repo.into(), digest: digest.into() };
    assert_eq!(rt.pull(&image, None).unwrap(), image.digest);
    println!("PASS pull by digest: {}", image.pull_ref());

    // events: a reader thread from now on
    let events = rt.events().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for ev in events {
            match ev {
                Ok(e) => {
                    if tx.send(e).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    eprintln!("event stream error: {e}");
                    break;
                }
            }
        }
    });

    // networks
    rt.ensure_network(&n("edge"), false).unwrap();
    rt.ensure_network(&n("edge"), false).unwrap();
    rt.ensure_network(&n("back"), true).unwrap();
    println!("PASS ensure_network: idempotent, internal network");

    // volumes
    let vol = n("data");
    assert!(rt.ensure_volume(&vol, &labels(INSTANCE)).unwrap().created);
    assert!(!rt.ensure_volume(&vol, &labels(INSTANCE)).unwrap().created);
    let conflict = rt.ensure_volume(&vol, &labels("another-instance")).unwrap_err();
    assert_eq!(conflict.kind, RuntimeErrorKind::Conflict);
    let foreign = n("foreign");
    rt.ensure_volume(&foreign, &BTreeMap::new()).unwrap();
    assert_eq!(rt.remove_volume(&foreign).unwrap_err().kind, RuntimeErrorKind::Conflict);
    println!("PASS ensure_volume: created/exists, other instance = Conflict, unlabelled volume never removed");

    // create
    let spec = ContainerSpec {
        name: n("c1"),
        image: image.clone(),
        labels: labels(INSTANCE),
        env: BTreeMap::from([("BOS_TEST".to_string(), "a3".to_string())]),
        command: Some(vec!["sh".into(), "-c".into(), "echo hello-out; echo hello-err >&2; exec sleep 300".into()]),
        entrypoint: None,
        user: None,
        ports: vec![PortSpec { container: 7000, protocol: Protocol::Tcp, publish: Some(Publish::Loopback), host_port: 0 }],
        volumes: vec![VolumeMount { volume: vol.clone(), target: "/data".into(), read_only: false }],
        tmpfs: vec!["/scratch".into()],
        networks: vec![n("edge"), n("back")],
        network_alias: Some("c1".into()),
        memory_mb: Some(32),
        cpus: Some(0.25),
        cap_add: vec![],
        read_only_root: true,
        restart: RestartPolicy::No,
        healthcheck: Some(HealthcheckSpec {
            test: vec!["CMD".into(), "true".into()],
            interval_ms: 1000,
            timeout_ms: 1000,
            retries: 3,
            start_period_ms: 0,
        }),
        stop_timeout_ms: Some(1000),
    };
    let mut unmanaged = spec.clone();
    unmanaged.name = n("unmanaged");
    unmanaged.labels.clear();
    assert!(rt.create(&unmanaged).is_err(), "a spec without the managed label is refused");
    let id = rt.create(&spec).unwrap();
    assert_eq!(rt.create(&spec).unwrap_err().kind, RuntimeErrorKind::Conflict, "name taken");
    println!("PASS create: unmanaged refused, name taken = Conflict");

    // start + health event
    rt.start(&id).unwrap();
    rt.start(&id).unwrap(); // already running is fine
    let healthy = wait_event(&rx, &id, |e| e.kind == EventKind::HealthStatus && e.health == Some(HealthStatus::Healthy), 60);
    assert_eq!(healthy.labels.get(LABEL_INSTANCE).map(String::as_str), Some(INSTANCE));
    println!("PASS events: health_status healthy with labels");

    // inspect
    let ins = rt.inspect(&spec.name).unwrap();
    assert_eq!(ins.id, id);
    assert_eq!(ins.name, spec.name);
    assert_eq!(ins.status, ContainerStatus::Running);
    assert_eq!(ins.health, HealthStatus::Healthy);
    assert_eq!(ins.image_digest.as_deref(), Some(image.digest.as_str()));
    assert!(ins.env.contains(&"BOS_TEST=a3".to_string()));
    assert_eq!(ins.networks, vec![n("back"), n("edge")]);
    assert!(ins.mounts.iter().any(|m| m.kind == "volume" && m.source == vol && m.target == "/data" && !m.read_only));
    let port = ins.ports.iter().find(|p| p.container == 7000).expect("port 7000");
    assert_eq!(port.host_ip.as_deref(), Some("127.0.0.1"));
    let hp = port.host_port.expect("auto host port");
    assert!(![8787, 8788, 18990, 8797, 8798, 9222].contains(&hp));
    println!("PASS inspect: running, healthy, digest, env, 2 networks, volume, loopback port {hp}");

    // exec: hardening is real
    let caps = rt.exec(&id, &["sh".into(), "-c".into(), "grep CapEff /proc/self/status".into()], 10_000).unwrap();
    assert_eq!(caps.exit_code, 0);
    assert!(String::from_utf8_lossy(&caps.stdout).contains("0000000000000000"), "caps: {:?}", String::from_utf8_lossy(&caps.stdout));
    let ro = rt.exec(&id, &["touch".into(), "/rootfs-write".into()], 10_000).unwrap();
    assert_ne!(ro.exit_code, 0, "read-only root");
    let e7 = rt.exec(&id, &["sh".into(), "-c".into(), "echo out; echo err >&2; exit 7".into()], 10_000).unwrap();
    assert_eq!((e7.exit_code, e7.stdout.as_slice(), e7.stderr.as_slice()), (7, &b"out\n"[..], &b"err\n"[..]));
    let slow = rt.exec(&id, &["sleep".into(), "5".into()], 500).unwrap_err();
    assert_eq!(slow.kind, RuntimeErrorKind::Timeout);
    println!("PASS exec: CapEff 0, read-only root, exit code + split streams, timeout");

    // put_archive into the volume
    rt.put_archive(&id, "/data", &tar_one("hello.txt", b"from put_archive\n")).unwrap();
    let cat = rt.exec(&id, &["cat".into(), "/data/hello.txt".into()], 10_000).unwrap();
    assert_eq!(cat.stdout, b"from put_archive\n");
    println!("PASS put_archive: file readable in the volume");

    // logs
    let lines: Vec<LogLine> = rt.logs(&id, &LogOptions::default()).unwrap().map(|l| l.unwrap()).collect();
    assert!(lines.iter().any(|l| l.source == LogSource::Stdout && l.text == "hello-out" && l.at > 0), "{lines:?}");
    assert!(lines.iter().any(|l| l.source == LogSource::Stderr && l.text == "hello-err"), "{lines:?}");
    let tail: Vec<_> = rt.logs(&id, &LogOptions { tail: Some(1), ..Default::default() }).unwrap().collect();
    assert_eq!(tail.len(), 1);
    println!("PASS logs: stdout/stderr split, timestamps, tail");

    // list by label
    let filter = ListFilter { all: true, labels: BTreeMap::from([(LABEL_INSTANCE.to_string(), INSTANCE.to_string())]) };
    let listed = rt.list(&filter).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].id.as_str(), listed[0].name.as_str(), listed[0].status), (id.as_str(), spec.name.as_str(), ContainerStatus::Running));
    println!("PASS list: by instance label");

    // stop + die event, rename, remove
    rt.stop(&id, 1000).unwrap();
    rt.stop(&id, 1000).unwrap(); // already stopped is fine
    let die = wait_event(&rx, &id, |e| e.kind == EventKind::Die, 30);
    assert!(die.exit_code.is_some());
    assert_eq!(rt.inspect(&id).unwrap().status, ContainerStatus::Exited);
    let prev = n("c1-prev");
    rt.rename(&id, &prev).unwrap();
    assert_eq!(rt.inspect(&id).unwrap().name, prev);
    rt.remove(&id).unwrap();
    assert_eq!(rt.inspect(&id).unwrap_err().kind, RuntimeErrorKind::NotFound);
    println!("PASS stop/die event (exit {:?}), rename, remove", die.exit_code);

    // the volume survived the container; then remove it
    assert!(!rt.ensure_volume(&vol, &labels(INSTANCE)).unwrap().created, "remove never takes volumes");
    rt.remove_volume(&vol).unwrap();
    assert_eq!(rt.remove_volume(&vol).unwrap_err().kind, RuntimeErrorKind::NotFound);
    println!("PASS remove_volume: volume kept by remove, removed on request");

    // T7 / CM-SEC2: a foreign container (no managed label, made by "another tool") is never acted on, except the
    // start/stop a `watch` adoption gets (CLOUD-MANAGER section 6).
    let foreign_id = create_foreign(&n("foreign"), &image);
    for (what, kind) in [
        ("start", rt.start(&foreign_id).map(|_| ())),
        ("stop", rt.stop(&foreign_id, 1000)),
        ("rename", rt.rename(&foreign_id, &n("foreign-renamed"))),
        ("exec", rt.exec(&foreign_id, &["true".into()], 5000).map(|_| ())),
        ("put_archive", rt.put_archive(&foreign_id, "/tmp", &tar_one("x.txt", b"x"))),
        ("remove", rt.remove(&foreign_id)),
    ]
    .map(|(w, r)| (w, r.map_err(|e| e.kind)))
    {
        assert_eq!(kind, Err(RuntimeErrorKind::Conflict), "{what} on a foreign container is refused");
    }
    assert_eq!(rt.inspect(&foreign_id).unwrap().name, n("foreign"), "rename did not happen");
    assert_eq!(rt.inspect(&foreign_id).unwrap().status, ContainerStatus::Created, "start did not happen");
    rt.start_watched(&foreign_id).unwrap();
    assert_eq!(rt.inspect(&foreign_id).unwrap().status, ContainerStatus::Running);
    rt.stop_watched(&foreign_id, 1000).unwrap();
    assert_eq!(rt.inspect(&foreign_id).unwrap().status, ContainerStatus::Exited);
    println!("PASS foreign: start/stop/rename/exec/put_archive/remove refused; watch start/stop allowed");

    println!("PASS all");
}

/// Makes a container the way another tool would: straight through the engine, no managed label.
fn create_foreign(name: &str, image: &ImageRef) -> String {
    {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let d = bollard::Docker::connect_with_local_defaults().unwrap();
            let body = bollard::models::ContainerCreateBody {
                image: Some(image.pull_ref()),
                cmd: Some(vec!["sleep".into(), "300".into()]),
                ..Default::default()
            };
            let opts = qp::CreateContainerOptions { name: Some(name.to_string()), ..Default::default() };
            d.create_container(Some(opts), body).await.unwrap().id
        })
    }
}
