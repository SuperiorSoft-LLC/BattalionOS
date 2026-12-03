// SPDX-License-Identifier: MPL-2.0
//! CM-B5: adoption against a real Docker engine (Docker Desktop on Windows, the socket on Linux). Opt-in:
//!
//! ```text
//! BOS_DOCKER_IT=1 cargo test -p battalion-docker --test adopt_docker -- --ignored --nocapture
//! ```
//!
//! It makes only throwaway objects named `bos-test-b5-*` (a plain container, a container from a committed local
//! image, a privileged container, and a compose project named `bos-test-b5`), at most three at a time, binds no host
//! port, and removes all of them at the end, also when an assertion fails. It adopts only those. Every other container on the engine is read (listing is part of
//! `adoptable.list`) and checked to be exactly as it was at the start: same ids, same states.

use battalion_docker::DockerRuntime;
use battalion_services::adopt::{self, Action};
use battalion_services::state::StateStore;
use battalion_services_api::adopt::{AdoptMode, WatchOnlyReason};
use battalion_services_api::command::ServiceState;
use battalion_services_api::runtime::{ContainerRuntime, ContainerStatus, ListFilter, LogOptions};
use battalion_services_api::Refusal;
use bollard::models::{ContainerCreateBody, HostConfig};
use bollard::query_parameters as qp;
use std::collections::BTreeMap;
use std::process::Command;

const PREFIX: &str = "bos-test-b5";
const PROJECT: &str = "bos-test-b5";
const LOCAL_IMAGE: &str = "bos-test-b5-local";
/// busybox 1.37.0 (multi-arch index digest), the A3 test's image.
const IMAGE: &str = "busybox@sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec";
const STOP_MS: u64 = 1_000;

fn ours(name: &str) -> bool {
    name.trim_start_matches('/').starts_with(PREFIX)
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

fn compose_file() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("bos-test-b5-compose");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("compose.yml");
    let body = format!(
        "services:\n  web:\n    image: {IMAGE}\n    command: [\"sh\", \"-c\", \"echo web-b5; sleep 3600\"]\n    environment:\n      WEB_TOKEN: b5-web-secret\n  db:\n    image: {IMAGE}\n    command: [\"sleep\", \"3600\"]\n    volumes:\n      - data:/data\nvolumes:\n  data: {{}}\n"
    );
    std::fs::write(&f, body).unwrap();
    f
}

fn compose(args: &[&str]) -> std::process::Output {
    let f = compose_file();
    let mut all = vec!["compose", "-p", PROJECT, "-f", f.to_str().unwrap()];
    all.extend_from_slice(args);
    Command::new("docker").args(&all).output().expect("docker compose runs")
}

/// Removes every `bos-test-b5*` container, volume, network and the local image, on success and on panic. Names only.
struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = compose(&["down", "-v", "--remove-orphans", "-t", "1"]);
        tokio_rt().block_on(async {
            let d = bollard::Docker::connect_with_local_defaults().unwrap();
            let all = d.list_containers(Some(qp::ListContainersOptions { all: true, ..Default::default() })).await.unwrap_or_default();
            for c in all {
                if c.names.unwrap_or_default().iter().any(|n| ours(n)) {
                    let _ = d.remove_container(&c.id.unwrap_or_default(), Some(qp::RemoveContainerOptions { force: true, ..Default::default() })).await;
                }
            }
            let vols = d.list_volumes(None::<qp::ListVolumesOptions>).await.ok().and_then(|v| v.volumes).unwrap_or_default();
            for v in vols.into_iter().filter(|v| ours(&v.name)) {
                let _ = d.remove_volume(&v.name, None::<qp::RemoveVolumeOptions>).await;
            }
            for net in d.list_networks(None::<qp::ListNetworksOptions>).await.unwrap_or_default() {
                if let Some(name) = net.name.filter(|x| ours(x)) {
                    let _ = d.remove_network(&name).await;
                }
            }
            let _ = d.remove_image(&format!("{LOCAL_IMAGE}:1"), None::<qp::RemoveImageOptions>, None).await;
        });
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("bos-test-b5-compose"));
    }
}

/// Every container that is not ours: id → status. The test ends by checking this did not change.
fn others(rt: &DockerRuntime) -> BTreeMap<String, (String, ContainerStatus)> {
    rt.list(&ListFilter { all: true, labels: Default::default() })
        .unwrap()
        .into_iter()
        .filter(|c| !ours(&c.name))
        .map(|c| (c.id, (c.name, c.status)))
        .collect()
}

fn create(d: &bollard::Docker, name: &str, body: ContainerCreateBody) -> String {
    tokio_rt().block_on(async {
        let id = d.create_container(Some(qp::CreateContainerOptions { name: Some(name.into()), ..Default::default() }), body).await.unwrap().id;
        d.start_container(&id, None::<qp::StartContainerOptions>).await.unwrap();
        id
    })
}

trait ImageDigests {
    fn inspect_image_digests(&self, image: &str) -> Vec<String>;
}
impl ImageDigests for DockerRuntime {
    fn inspect_image_digests(&self, image: &str) -> Vec<String> {
        let d = bollard::Docker::connect_with_local_defaults().unwrap();
        tokio_rt().block_on(d.inspect_image(image, None::<qp::InspectImageOptions>)).ok().and_then(|i| i.repo_digests).unwrap_or_default()
    }
}

fn status_of(rt: &DockerRuntime, id: &str) -> ContainerStatus {
    rt.inspect(id).unwrap().status
}

#[test]
#[ignore = "needs a Docker engine: BOS_DOCKER_IT=1 cargo test -p battalion-docker --test adopt_docker -- --ignored"]
fn adoption_end_to_end() {
    if std::env::var("BOS_DOCKER_IT").as_deref() != Ok("1") {
        eprintln!("skipped: set BOS_DOCKER_IT=1 to run against Docker");
        return;
    }
    let _cleanup = Cleanup;
    drop(Cleanup); // start clean if an earlier run was killed

    let rt = DockerRuntime::connect_local().expect("connect");
    rt.ping().expect("engine answers");
    let d = bollard::Docker::connect_with_local_defaults().unwrap();
    let before = others(&rt);
    println!("other containers on this engine (read only, never adopted): {}", before.len());

    let dir = tempfile::tempdir().unwrap();
    let state = StateStore::open(dir.path().join("state")).unwrap();

    // ---- a plain container (made by "a person"): watch ----
    let (repo, digest) = IMAGE.split_once('@').unwrap();
    tokio_rt().block_on(async {
        use futures_util::StreamExt;
        let mut s = d.create_image(Some(qp::CreateImageOptions { from_image: Some(IMAGE.into()), ..Default::default() }), None, None);
        while let Some(r) = s.next().await {
            r.unwrap();
        }
    });
    let plain_name = format!("{PREFIX}-plain");
    let plain = create(
        &d,
        &plain_name,
        ContainerCreateBody {
            image: Some(IMAGE.into()),
            cmd: Some(vec!["sh".into(), "-c".into(), "echo hello-b5; sleep 3600".into()]),
            env: Some(vec!["PLAIN_TOKEN=b5-plain-secret".into()]),
            ..Default::default()
        },
    );

    let list = adopt::adoptable_list(&rt, &state).unwrap();
    let p = list.containers.iter().find(|c| c.id == plain).expect("plain container listed");
    assert_eq!(p.env_names.iter().filter(|n| *n == "PLAIN_TOKEN").count(), 1);
    assert!(!serde_json::to_string(&list).unwrap().contains("b5-plain-secret"), "env values never listed");
    assert!(p.watch_only.is_empty(), "registry image, nothing host-level: manageable ({:?})", p.watch_only);
    assert!(p.repo_digests.iter().any(|r| r.ends_with(digest)), "RepoDigests read from the image: {:?}", p.repo_digests);
    println!("PASS adoptable.list: plain container listed, env names only, RepoDigests {:?}", p.repo_digests);

    let plan = adopt::plan_adopt(&rt, &state, &plain_name, AdoptMode::Watch).unwrap();
    let ids = adopt::apply_adopt(&rt, &state, &plain_name, AdoptMode::Watch, &plan.sha256()).unwrap();
    assert_eq!(ids, ["bos-test-b5-plain"]);
    let svc = ids[0].as_str();
    assert_eq!(state.installed(svc).unwrap().unwrap().adopted.unwrap().container_id, plain);
    assert_eq!(rt.inspect(&plain).unwrap().labels.get("org.battalionos.managed"), None, "adoption adds no label");
    assert_eq!(status_of(&rt, &plain), ContainerStatus::Running, "adoption changes nothing");
    println!("PASS adopt watch: recorded, container untouched");

    assert_eq!(adopt::act(&rt, &state, svc, Action::Stop, STOP_MS).unwrap(), ServiceState::Stopped);
    assert_eq!(status_of(&rt, &plain), ContainerStatus::Exited);
    assert_eq!(adopt::act(&rt, &state, svc, Action::Start, STOP_MS).unwrap(), ServiceState::Running);
    assert_eq!(adopt::act(&rt, &state, svc, Action::Restart, STOP_MS).unwrap(), ServiceState::Running);
    assert_eq!(status_of(&rt, &plain), ContainerStatus::Running);
    let lines: Vec<String> = adopt::logs(&rt, &state, svc, &LogOptions { tail: Some(20), ..Default::default() }).unwrap().filter_map(|l| l.ok()).map(|l| l.text).collect();
    assert!(lines.iter().any(|l| l.contains("hello-b5")), "logs: {lines:?}");
    println!("PASS watch: stop, start, restart, logs ({} lines)", lines.len());

    let rp = adopt::plan_release(&state, svc).unwrap();
    adopt::apply_release(&state, svc, &rp.sha256()).unwrap();
    assert!(state.installed(svc).unwrap().is_none());
    assert_eq!(status_of(&rt, &plain), ContainerStatus::Running, "release leaves it running");
    assert!(adopt::adoptable_list(&rt, &state).unwrap().containers.iter().any(|c| c.id == plain), "adoptable again");
    println!("PASS release: record gone, container still running and adoptable again");

    // ---- a privileged container from a local image: watch only ----
    tokio_rt().block_on(async {
        d.commit_container(qp::CommitContainerOptions { container: Some(plain.clone()), repo: Some(LOCAL_IMAGE.into()), tag: Some("1".into()), pause: false, ..Default::default() }, bollard::models::ContainerConfig::default())
            .await
            .unwrap();
        d.remove_container(&plain, Some(qp::RemoveContainerOptions { force: true, ..Default::default() })).await.unwrap();
    });
    // a local image: RepoDigests exist under the containerd store, but no registry serves them
    let local_digest = rt.inspect_image_digests(&format!("{LOCAL_IMAGE}:1"));
    println!("local image RepoDigests (containerd store gives them): {local_digest:?}");
    assert!(rt.registry_has(&battalion_services_api::runtime::ImageRef { repository: repo.into(), digest: digest.into() }, None).unwrap(), "busybox digest is on Docker Hub");
    let local_name = format!("{PREFIX}-local");
    let local = create(&d, &local_name, ContainerCreateBody { image: Some(format!("{LOCAL_IMAGE}:1")), cmd: Some(vec!["sleep".into(), "3600".into()]), ..Default::default() });
    assert_eq!(adopt::plan_adopt(&rt, &state, &local_name, AdoptMode::Manage).unwrap_err(), Refusal::WatchOnly);
    let plan = adopt::plan_adopt(&rt, &state, &local_name, AdoptMode::Watch).unwrap();
    adopt::apply_adopt(&rt, &state, &local_name, AdoptMode::Watch, &plan.sha256()).unwrap();
    println!("PASS local image: manage refused (no registry serves its digest), adopted as watch");
    tokio_rt().block_on(async {
        d.remove_container(&local, Some(qp::RemoveContainerOptions { force: true, ..Default::default() })).await.unwrap();
    });
    // the record's container is gone: refused, nothing acted on; it can still be released
    assert_eq!(adopt::act(&rt, &state, "bos-test-b5-local", Action::Stop, STOP_MS).unwrap_err(), Refusal::UnknownContainer);
    let rp = adopt::plan_release(&state, "bos-test-b5-local").unwrap();
    adopt::apply_release(&state, "bos-test-b5-local", &rp.sha256()).unwrap();
    println!("PASS a vanished adopted container is refused, and can still be released");

    // privileged, from a registry image: watch only
    let priv_name = format!("{PREFIX}-priv");
    let privd = create(
        &d,
        &priv_name,
        ContainerCreateBody {
            image: Some(IMAGE.into()),
            cmd: Some(vec!["sleep".into(), "3600".into()]),
            host_config: Some(HostConfig { privileged: Some(true), ..Default::default() }),
            ..Default::default()
        },
    );
    let list = adopt::adoptable_list(&rt, &state).unwrap();
    let p = list.containers.iter().find(|c| c.id == privd).unwrap();
    assert_eq!(p.watch_only, [WatchOnlyReason::Privileged]);
    assert_eq!(adopt::plan_adopt(&rt, &state, &priv_name, AdoptMode::Manage).unwrap_err(), Refusal::WatchOnly);
    println!("PASS privileged: listed watch only {:?}, manage refused", p.watch_only);
    tokio_rt().block_on(async {
        d.remove_container(&privd, Some(qp::RemoveContainerOptions { force: true, ..Default::default() })).await.unwrap();
    });

    // ---- a compose project: manage as a group ----
    let up = compose(&["up", "-d"]);
    assert!(up.status.success(), "compose up: {}", String::from_utf8_lossy(&up.stderr));
    let list = adopt::adoptable_list(&rt, &state).unwrap();
    let g = list.groups.iter().find(|g| g.project == PROJECT).expect("compose group listed");
    assert_eq!(g.containers.len(), 2);
    assert!(g.manageable);
    let subject = format!("compose:{PROJECT}");
    let plan = adopt::plan_adopt(&rt, &state, &subject, AdoptMode::Manage).unwrap();
    assert!(plan.warnings.iter().any(|w| w.code == "compose-fight"));
    assert!(!serde_json::to_string(&plan).unwrap().contains("b5-web-secret"));
    let mut ids = adopt::apply_adopt(&rt, &state, &subject, AdoptMode::Manage, &plan.sha256()).unwrap();
    ids.sort();
    assert_eq!(ids, ["bos-test-b5-db", "bos-test-b5-web"]);
    for id in &ids {
        let m = state.adopted_manifest(id).unwrap().expect("adopted manifest");
        assert_eq!(m.image.digest, digest, "{id} pinned by the registry digest");
        assert!(m.image.reference.ends_with(repo), "{}", m.image.reference);
        let rec = state.installed(id).unwrap().unwrap().adopted.unwrap();
        assert_eq!(rec.mode, AdoptMode::Manage);
        assert!(rec.source.starts_with("compose:bos-test-b5/"));
    }
    let web = state.adopted_manifest("bos-test-b5-web").unwrap().unwrap();
    assert!(web.env.iter().any(|e| e == "WEB_TOKEN"));
    assert!(!serde_json::to_string(&web).unwrap().contains("b5-web-secret"));
    assert_eq!(state.secrets("bos-test-b5-web").unwrap().get("WEB_TOKEN").map(String::as_str), Some("b5-web-secret"));
    let db = state.adopted_manifest("bos-test-b5-db").unwrap().unwrap();
    assert!(db.mounts.iter().any(|m| m.kind == "volume" && m.target == "/data"), "{:?}", db.mounts);
    println!("PASS adopt manage compose group: {ids:?}, digests pinned, env moved to secrets, volume kept");

    assert_eq!(adopt::act(&rt, &state, "bos-test-b5-db", Action::Restart, STOP_MS).unwrap(), ServiceState::Running);
    println!("PASS manage: restart of a compose member");

    let rp = adopt::plan_release(&state, &subject).unwrap();
    assert_eq!(rp.adopt.len(), 2);
    adopt::apply_release(&state, &subject, &rp.sha256()).unwrap();
    assert!(state.adopted_all().unwrap().is_empty());
    assert!(state.secrets("bos-test-b5-web").unwrap().is_empty());
    let still = rt.list(&ListFilter { all: false, labels: [("com.docker.compose.project".to_string(), PROJECT.to_string())].into() }).unwrap();
    assert_eq!(still.len(), 2, "release leaves the project running");
    println!("PASS release compose group: both records gone, both containers running");

    // ---- nothing else was touched ----
    let after = others(&rt);
    assert_eq!(before, after, "every other container is exactly as it was");
    println!("PASS {} other containers unchanged (ids, names, states)", after.len());
}
