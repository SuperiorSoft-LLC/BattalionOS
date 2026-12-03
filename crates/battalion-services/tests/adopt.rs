// SPDX-License-Identifier: MPL-2.0
//! CM-B5: adoption of existing containers on the fake runtime. Watch and manage, compose groups, release, and the one
//! rule: a container that is not adopted is never touched.
use battalion_services::adopt::{self, Action};
use battalion_services::planner::{plan_install, PlanInput, Target};
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::StateStore;
use battalion_services::{FakeRuntime, Foreign};
use battalion_services_api::adopt::{AdoptMode, WatchOnlyReason, COMPOSE_PROJECT, COMPOSE_SERVICE};
use battalion_services_api::command::ServiceState;
use battalion_services_api::names::{LABEL_INSTANCE, LABEL_MANAGED, MANAGER_CONTAINER};
use battalion_services_api::plan::AdoptAction;
use battalion_services_api::runtime::{ContainerRuntime, ContainerStatus, HostView, ImageRef, Labels, MountView};
use battalion_services_api::{Refusal, ServiceManifest};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

fn store() -> (tempfile::TempDir, StateStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = StateStore::open(dir.path().join("state")).unwrap();
    (dir, s)
}

fn labels(pairs: &[(&str, &str)]) -> Labels {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A container a person ran from a registry image, with an env secret and a bind mount.
fn registry(repo: &str, d: char) -> Foreign {
    Foreign {
        image: Some(ImageRef { repository: repo.into(), digest: digest(d) }),
        repo_digests: vec![format!("{repo}@{}", digest(d))],
        env: BTreeMap::from([("PASSWORD".to_string(), "hunter2".to_string()), ("MODE".to_string(), "prod".to_string())]),
        ..Default::default()
    }
}

fn compose(project: &str, service: &str) -> Labels {
    labels(&[(COMPOSE_PROJECT, project), (COMPOSE_SERVICE, service)])
}

/// Calls that change something in Docker.
fn writes(rt: &FakeRuntime) -> Vec<String> {
    let reads = ["list", "inspect", "info", "logs", "registry_has"];
    rt.calls().into_iter().filter(|c| !reads.iter().any(|r| c.starts_with(r))).collect()
}

#[test]
fn list_shows_unmanaged_only_with_env_names_not_values_and_groups_compose() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    rt.add_foreign_with("plain-app", registry("example.test/app", 'a'), ContainerStatus::Running);
    rt.add_foreign_with("proj-web-1", Foreign { labels: compose("proj", "web"), ..registry("example.test/web", 'b') }, ContainerStatus::Running);
    rt.add_foreign_with("proj-db-1", Foreign { labels: compose("proj", "db"), ..Default::default() }, ContainerStatus::Exited);
    rt.add_foreign("managed-elsewhere", labels(&[(LABEL_MANAGED, "true"), (LABEL_INSTANCE, "other")]), ContainerStatus::Running);
    rt.add_foreign(MANAGER_CONTAINER, Labels::new(), ContainerStatus::Running);
    rt.add_foreign("released", labels(&[(LABEL_MANAGED, "false")]), ContainerStatus::Running);

    let l = adopt::adoptable_list(&rt, &s).unwrap();
    let names: Vec<&str> = l.containers.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["plain-app", "proj-db-1", "proj-web-1", "released"]);
    let text = serde_json::to_string(&l).unwrap();
    assert!(!text.contains("hunter2"), "env values never listed");
    let app = &l.containers[0];
    assert_eq!(app.env_names, ["MODE", "PASSWORD"]);
    assert!(app.watch_only.is_empty());
    // the db image is local (no RepoDigests): watch only, and so is its group
    assert_eq!(l.containers[1].watch_only, [WatchOnlyReason::NoRegistryDigest]);
    assert_eq!(l.groups.len(), 1);
    assert_eq!(l.groups[0].project, "proj");
    assert_eq!(l.groups[0].containers.len(), 2);
    assert!(!l.groups[0].manageable);
    assert!(writes(&rt).is_empty(), "listing changes nothing");
}

#[test]
fn watch_records_and_touches_nothing() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let id = rt.add_foreign_with("my-redis", registry("redis", 'r'), ContainerStatus::Running);
    let plan = adopt::plan_adopt(&rt, &s, "my-redis", AdoptMode::Watch).unwrap();
    assert_eq!(plan.op, "adopt");
    assert_eq!(plan.adopt.len(), 1);
    assert_eq!(plan.adopt[0].container_id, id);
    assert_eq!(plan.adopt[0].service, "my-redis");
    assert_eq!(plan.adopt[0].action, AdoptAction::Adopt);
    assert!(plan.adopt[0].env.is_empty(), "watch copies no env");
    let done = adopt::apply_adopt(&rt, &s, "my-redis", AdoptMode::Watch, &plan.sha256()).unwrap();
    assert_eq!(done, ["my-redis"]);

    let inst = s.installed("my-redis").unwrap().unwrap();
    let rec = inst.adopted.as_ref().unwrap();
    assert_eq!(rec.container_id, id);
    assert_eq!(rec.mode, AdoptMode::Watch);
    assert_eq!(rec.source, "plain");
    assert_eq!(inst.state, ServiceState::Running);
    assert!(s.adopted_manifest("my-redis").unwrap().is_none());
    assert!(s.secrets("my-redis").unwrap().is_empty());
    assert!(writes(&rt).is_empty(), "adoption changes nothing in Docker: {:?}", writes(&rt));
    // listed as adopted, not installed, and no longer adoptable
    assert_eq!(s.adopted_all().unwrap().len(), 1);
    assert!(s.installed_all().unwrap().is_empty());
    assert!(adopt::adoptable_list(&rt, &s).unwrap().containers.is_empty());
    assert_eq!(adopt::plan_adopt(&rt, &s, "my-redis", AdoptMode::Watch).unwrap_err(), Refusal::NotAdoptable);
}

#[test]
fn watch_offers_start_stop_restart_and_logs_only_on_the_recorded_container() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let mine = rt.add_foreign_with("mine", registry("redis", 'r'), ContainerStatus::Running);
    let other = rt.add_foreign_with("other", registry("redis", 'r'), ContainerStatus::Running);
    let p = adopt::plan_adopt(&rt, &s, &mine, AdoptMode::Watch).unwrap();
    adopt::apply_adopt(&rt, &s, &mine, AdoptMode::Watch, &p.sha256()).unwrap();

    assert_eq!(adopt::act(&rt, &s, "mine", Action::Stop, 1000).unwrap(), ServiceState::Stopped);
    assert_eq!(rt.container(&mine).unwrap().status, ContainerStatus::Exited);
    assert_eq!(adopt::act(&rt, &s, "mine", Action::Start, 1000).unwrap(), ServiceState::Running);
    assert_eq!(adopt::act(&rt, &s, "mine", Action::Restart, 1000).unwrap(), ServiceState::Running);
    let (inst, c) = adopt::status(&rt, &s, "mine").unwrap();
    assert_eq!((inst.state, c.id.as_str()), (ServiceState::Running, mine.as_str()));
    let _logs = adopt::logs(&rt, &s, "mine", &Default::default()).unwrap();

    // the unadopted one: not a service, never touched
    assert_eq!(adopt::act(&rt, &s, "other", Action::Stop, 1000).unwrap_err(), Refusal::UnknownService);
    assert!(writes(&rt).iter().all(|c| c.ends_with(&mine)), "only the adopted container was acted on: {:?}", writes(&rt));
    assert!(!rt.calls().iter().any(|c| c.contains(&other) && !c.starts_with("inspect")));
    assert_eq!(rt.container(&other).unwrap().status, ContainerStatus::Running);
}

#[test]
fn a_recorded_container_that_was_replaced_is_not_acted_on() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let old = rt.add_foreign_with("svc", registry("redis", 'r'), ContainerStatus::Running);
    let p = adopt::plan_adopt(&rt, &s, "svc", AdoptMode::Watch).unwrap();
    adopt::apply_adopt(&rt, &s, "svc", AdoptMode::Watch, &p.sha256()).unwrap();
    // someone recreated it outside the manager: same name, new id
    rt.stop(&old, 0).unwrap();
    rt.remove(&old).unwrap();
    let new = rt.add_foreign_with("svc", registry("redis", 'r'), ContainerStatus::Running);
    let before = writes(&rt).len();
    assert_eq!(adopt::act(&rt, &s, "svc", Action::Stop, 1000).unwrap_err(), Refusal::UnknownContainer);
    assert_eq!(writes(&rt).len(), before);
    assert_eq!(rt.container(&new).unwrap().status, ContainerStatus::Running);
}

#[test]
fn manage_writes_the_adopted_manifest_and_moves_env_to_secrets() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let mut f = registry("ghcr.io/example/app", 'c');
    f.binds = vec![MountView { kind: "bind".into(), source: "/srv/app".into(), target: "/data".into(), read_only: false }];
    f.host = HostView { restart_policy: "unless-stopped".into(), ..Default::default() };
    f.networks = vec!["appnet".into()];
    let id = rt.add_foreign_with("App_Server", f, ContainerStatus::Running);

    let plan = adopt::plan_adopt(&rt, &s, "App_Server", AdoptMode::Manage).unwrap();
    let a = &plan.adopt[0];
    assert_eq!(a.service, "app-server");
    assert_eq!(a.digest.as_deref(), Some(digest('c').as_str()));
    assert_eq!(a.binds, ["/data"]);
    assert_eq!(a.env, ["MODE", "PASSWORD"]);
    let codes: Vec<&str> = plan.warnings.iter().map(|w| w.code.as_str()).collect();
    assert_eq!(codes, ["bind-mount", "env-to-secrets"]);
    assert!(!serde_json::to_string(&plan).unwrap().contains("hunter2"), "no secret value in a plan");

    adopt::apply_adopt(&rt, &s, "App_Server", AdoptMode::Manage, &plan.sha256()).unwrap();
    let m = s.adopted_manifest("app-server").unwrap().unwrap();
    assert_eq!(m.container_name, "App_Server");
    assert_eq!(m.image.reference, "ghcr.io/example/app");
    assert_eq!(m.image.digest, digest('c'));
    assert_eq!(m.binds().count(), 1);
    assert_eq!(m.restart, "unless-stopped");
    assert_eq!(m.networks, ["appnet"]);
    assert_eq!(m.env, ["MODE", "PASSWORD"]);
    let manifest_text = std::fs::read_to_string(s.root().join("services/app-server/adopted.json")).unwrap();
    assert!(!manifest_text.contains("hunter2"));
    assert_eq!(s.secrets("app-server").unwrap().get("PASSWORD").map(String::as_str), Some("hunter2"));
    let inst = s.installed("app-server").unwrap().unwrap();
    assert_eq!(inst.image_digest, digest('c'));
    assert!(!inst.manifest_sha256.is_empty());
    assert_eq!(inst.adopted.unwrap().container_id, id);
    assert!(writes(&rt).is_empty());
}

#[test]
fn manage_is_refused_for_privileged_socket_host_network_and_local_images() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let cases: Vec<(&str, Foreign, WatchOnlyReason)> = vec![
        ("priv", Foreign { host: HostView { privileged: true, ..Default::default() }, ..registry("x/a", 'a') }, WatchOnlyReason::Privileged),
        (
            "sock",
            Foreign { binds: vec![MountView { kind: "bind".into(), source: "/var/run/docker.sock".into(), target: "/var/run/docker.sock".into(), read_only: true }], ..registry("x/b", 'b') },
            WatchOnlyReason::DockerSocket,
        ),
        ("hostnet", Foreign { host: HostView { network_mode: "host".into(), ..Default::default() }, ..registry("x/c", 'c') }, WatchOnlyReason::HostNetwork),
        ("local", Foreign::default(), WatchOnlyReason::NoRegistryDigest),
    ];
    for (name, f, why) in cases {
        rt.add_foreign_with(name, f, ContainerStatus::Running);
        let l = adopt::adoptable_list(&rt, &s).unwrap();
        assert!(l.containers.iter().find(|c| c.name == name).unwrap().watch_only.contains(&why), "{name}");
        assert_eq!(adopt::plan_adopt(&rt, &s, name, AdoptMode::Manage).unwrap_err(), Refusal::WatchOnly, "{name}");
        // watch is always allowed
        let p = adopt::plan_adopt(&rt, &s, name, AdoptMode::Watch).unwrap();
        adopt::apply_adopt(&rt, &s, name, AdoptMode::Watch, &p.sha256()).unwrap();
    }
    assert!(writes(&rt).is_empty());
}

#[test]
fn a_local_image_with_repo_digests_but_no_registry_is_watch_only() {
    // The containerd image store gives a committed or built image `RepoDigests` under its own name.
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    rt.add_foreign_with("built", registry("built-here", 'e'), ContainerStatus::Running);
    rt.unregister(&format!("built-here@{}", digest('e')));
    let l = adopt::adoptable_list(&rt, &s).unwrap();
    assert!(l.containers[0].watch_only.is_empty(), "the listing is the cheap pre-check; the registry is asked at plan time");
    assert_eq!(adopt::plan_adopt(&rt, &s, "built", AdoptMode::Manage).unwrap_err(), Refusal::WatchOnly);
    assert!(rt.calls().iter().any(|c| c.starts_with("registry_has built-here@")));
    adopt::plan_adopt(&rt, &s, "built", AdoptMode::Watch).unwrap();
    // one of several RepoDigests served is enough: the one the registry serves is pinned
    let mut f = registry("built-here", 'e');
    f.repo_digests.push(format!("docker.io/x/mirror@{}", digest('f')));
    rt.add_foreign_with("mirrored", f, ContainerStatus::Running);
    let p = adopt::plan_adopt(&rt, &s, "mirrored", AdoptMode::Manage).unwrap();
    assert_eq!(p.adopt[0].digest.as_deref(), Some(digest('f').as_str()));
    assert!(writes(&rt).is_empty());
}

#[test]
fn compose_project_adopts_as_one_group_with_the_fight_warning() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let web = rt.add_foreign_with("proj-web-1", Foreign { labels: compose("proj", "web"), ..registry("x/web", 'a') }, ContainerStatus::Running);
    let db = rt.add_foreign_with("proj-db-1", Foreign { labels: compose("proj", "db"), ..registry("x/db", 'b') }, ContainerStatus::Running);
    let other = rt.add_foreign_with("else-web-1", Foreign { labels: compose("else", "web"), ..registry("x/web", 'a') }, ContainerStatus::Running);

    let plan = adopt::plan_adopt(&rt, &s, "compose:proj", AdoptMode::Manage).unwrap();
    let got: BTreeSet<(String, String, String)> = plan.adopt.iter().map(|a| (a.container_id.clone(), a.service.clone(), a.source.clone())).collect();
    let want: BTreeSet<(String, String, String)> = [
        (web.clone(), "proj-web".to_string(), "compose:proj/web".to_string()),
        (db.clone(), "proj-db".to_string(), "compose:proj/db".to_string()),
    ]
    .into();
    assert_eq!(got, want);
    assert!(plan.warnings.iter().any(|w| w.code == "compose-fight"));
    adopt::apply_adopt(&rt, &s, "compose:proj", AdoptMode::Manage, &plan.sha256()).unwrap();
    assert_eq!(s.adopted_all().unwrap().len(), 2);
    // the other project is still adoptable and untouched
    let l = adopt::adoptable_list(&rt, &s).unwrap();
    assert_eq!(l.containers.iter().map(|c| c.id.clone()).collect::<Vec<_>>(), [other]);
    assert_eq!(adopt::plan_adopt(&rt, &s, "compose:nope", AdoptMode::Watch).unwrap_err(), Refusal::UnknownContainer);
    assert!(writes(&rt).is_empty());

    // release the whole group at once
    let rp = adopt::plan_release(&s, "compose:proj").unwrap();
    assert_eq!(rp.adopt.len(), 2);
    assert!(rp.adopt.iter().all(|a| a.action == AdoptAction::Release));
    adopt::apply_release(&s, "compose:proj", &rp.sha256()).unwrap();
    assert!(s.adopted_all().unwrap().is_empty());
}

#[test]
fn a_container_changed_between_plan_and_apply_answers_plan_changed() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let old = rt.add_foreign_with("app", registry("x/app", 'a'), ContainerStatus::Running);
    let plan = adopt::plan_adopt(&rt, &s, "app", AdoptMode::Watch).unwrap();
    rt.stop(&old, 0).unwrap();
    rt.remove(&old).unwrap();
    rt.add_foreign_with("app", registry("x/app", 'a'), ContainerStatus::Running);
    assert_eq!(adopt::apply_adopt(&rt, &s, "app", AdoptMode::Watch, &plan.sha256()).unwrap_err(), Refusal::PlanChanged);
    assert!(s.adopted_all().unwrap().is_empty());
    // a mode switch is a different plan too
    let plan = adopt::plan_adopt(&rt, &s, "app", AdoptMode::Watch).unwrap();
    assert_eq!(adopt::apply_adopt(&rt, &s, "app", AdoptMode::Manage, &plan.sha256()).unwrap_err(), Refusal::PlanChanged);
}

#[test]
fn subjects_unknown_managed_and_bad_are_refused() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let id = rt.add_foreign_with("app", registry("x/app", 'a'), ContainerStatus::Running);
    rt.add_foreign("ours", labels(&[(LABEL_MANAGED, "true"), (LABEL_INSTANCE, "x")]), ContainerStatus::Running);
    assert_eq!(adopt::plan_adopt(&rt, &s, "nope", AdoptMode::Watch).unwrap_err(), Refusal::UnknownContainer);
    assert_eq!(adopt::plan_adopt(&rt, &s, "ours", AdoptMode::Watch).unwrap_err(), Refusal::NotAdoptable);
    assert_eq!(adopt::plan_adopt(&rt, &s, "a b", AdoptMode::Watch).unwrap_err(), Refusal::BadRequest);
    // by id, exact
    assert_eq!(adopt::plan_adopt(&rt, &s, &id, AdoptMode::Watch).unwrap().adopt[0].container_id, id);
}

#[test]
fn release_forgets_the_record_and_leaves_the_container_running() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let id = rt.add_foreign_with("app", registry("x/app", 'a'), ContainerStatus::Running);
    let p = adopt::plan_adopt(&rt, &s, "app", AdoptMode::Manage).unwrap();
    adopt::apply_adopt(&rt, &s, "app", AdoptMode::Manage, &p.sha256()).unwrap();
    assert!(!s.secrets("app").unwrap().is_empty());

    let rp = adopt::plan_release(&s, "app").unwrap();
    assert_eq!(rp.adopt[0].container_id, id);
    assert_eq!(adopt::apply_release(&s, "app", "0".repeat(64).as_str()).unwrap_err(), Refusal::PlanChanged);
    assert_eq!(adopt::apply_release(&s, "app", &rp.sha256()).unwrap(), ["app"]);
    assert!(s.installed("app").unwrap().is_none());
    assert!(s.secrets("app").unwrap().is_empty());
    assert_eq!(rt.container(&id).unwrap().status, ContainerStatus::Running);
    assert!(writes(&rt).is_empty());
    assert_eq!(adopt::adoptable_list(&rt, &s).unwrap().containers.len(), 1, "adoptable again");
    assert_eq!(adopt::plan_release(&s, "app").unwrap_err(), Refusal::UnknownService);
}

#[test]
fn release_of_an_installed_service_is_refused_and_an_install_cannot_take_an_adopted_id() {
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    rt.add_foreign_with("web", registry("x/web", 'a'), ContainerStatus::Running);
    let p = adopt::plan_adopt(&rt, &s, "web", AdoptMode::Watch).unwrap();
    adopt::apply_adopt(&rt, &s, "web", AdoptMode::Watch, &p.sha256()).unwrap();

    let m = ServiceManifest::from_value(json!({
        "schema": 1, "id": "web", "name": "web", "version": "1.0.0",
        "image": { "ref": "example.test/web", "digest": digest('b'), "platforms": ["linux/amd64"] },
        "health": { "tcp": { "port": 80 } }
    }))
    .unwrap();
    let catalog = MemoryCatalog::default();
    let target = Target { domain: None, reserve_mb: 0, edge_network: None };
    let r = plan_install(&rt, &s, &PlanInput { manifest: &m, catalog: &catalog, target: &target, asked: &Default::default() });
    assert_eq!(r.unwrap_err(), Refusal::AlreadyInstalled);

    // a second adoption whose name collides gets a suffix
    rt.add_foreign_with("Web", registry("x/web", 'a'), ContainerStatus::Running);
    assert_eq!(adopt::plan_adopt(&rt, &s, "Web", AdoptMode::Watch).unwrap().adopt[0].service, "web-2");
}
