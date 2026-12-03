// SPDX-License-Identifier: MPL-2.0
//! A11 end to end on a real Docker engine: back up a Postgres volume, break the data, restore, the data is back.
//!
//! ```text
//! BOS_DOCKER_IT=1 cargo test -j 2 -p battalion-services --test backup_docker -- --ignored --nocapture
//! ```
//! Touches only `bos-test-a11-*` containers and volumes and removes them, also when an assertion fails.

use battalion_docker::DockerRuntime;
use battalion_services::{backup_list, backup_restore, backup_run, BackupConfig, BackupKind, BackupSubject};
use battalion_services_api::runtime::*;
use bollard::query_parameters as qp;
use std::collections::BTreeMap;

const PREFIX: &str = "bos-test-a11-";
const HELPER: &str = "alpine@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf";
const POSTGRES: &str = "postgres@sha256:f377d590e5474681d4d7838635031a2b50647923b7abfa803ce9b5ff35d5c663";

struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let d = bollard::Docker::connect_with_local_defaults().unwrap();
            let all = d.list_containers(Some(qp::ListContainersOptions { all: true, ..Default::default() })).await.unwrap_or_default();
            for c in all {
                if c.names.unwrap_or_default().iter().any(|n| n.trim_start_matches('/').starts_with(PREFIX)) {
                    let _ = d.remove_container(&c.id.unwrap_or_default(), Some(qp::RemoveContainerOptions { force: true, ..Default::default() })).await;
                }
            }
            let vols = d.list_volumes(None::<qp::ListVolumesOptions>).await.ok().and_then(|v| v.volumes).unwrap_or_default();
            for v in vols.into_iter().filter(|v| v.name.starts_with(PREFIX)) {
                let _ = d.remove_volume(&v.name, None::<qp::RemoveVolumeOptions>).await;
            }
        });
    }
}

fn psql(rt: &DockerRuntime, id: &str, sql: &str) -> ExecResult {
    let cmd: Vec<String> = ["psql", "-U", "postgres", "-tA", "-c", sql].iter().map(|s| s.to_string()).collect();
    rt.exec(id, &cmd, 60_000).unwrap()
}

fn wait_ready(rt: &DockerRuntime, id: &str) {
    // initdb restarts the server once; require two successes in a row.
    let (mut ok, mut tries) = (0, 0);
    while ok < 2 {
        tries += 1;
        assert!(tries < 90, "postgres never ready");
        let r = rt.exec(id, &["pg_isready".into(), "-U".into(), "postgres".into()], 10_000);
        if r.map(|r| r.exit_code == 0).unwrap_or(false) { ok += 1 } else { ok = 0 }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

#[test]
#[ignore = "needs a Docker engine: BOS_DOCKER_IT=1"]
fn backup_break_restore_postgres() {
    if std::env::var("BOS_DOCKER_IT").as_deref() != Ok("1") {
        eprintln!("skipped: set BOS_DOCKER_IT=1");
        return;
    }
    drop(Cleanup);
    let _cleanup = Cleanup;
    let rt = DockerRuntime::connect_local().expect("connect");
    let img = |s: &str| {
        let (r, d) = s.split_once('@').unwrap();
        ImageRef { repository: r.into(), digest: d.into() }
    };
    let pg = img(POSTGRES);
    rt.pull(&pg, None).unwrap();
    let data = format!("{PREFIX}pg-data");
    rt.ensure_volume(&data, &BTreeMap::from([("org.battalionos.managed".to_string(), "true".to_string())])).unwrap();
    let spec = ContainerSpec {
        name: format!("{PREFIX}pg"),
        image: pg.clone(),
        labels: BTreeMap::from([("org.battalionos.managed".to_string(), "true".to_string())]),
        env: BTreeMap::from([("POSTGRES_PASSWORD".into(), "bos-test-only".into()), ("POSTGRES_HOST_AUTH_METHOD".into(), "trust".into())]),
        command: None,
        entrypoint: None,
        user: None,
        ports: vec![],
        volumes: vec![VolumeMount { volume: data.clone(), target: "/var/lib/postgresql/data".into(), read_only: false }],
        tmpfs: vec![],
        networks: vec![],
        network_alias: None,
        memory_mb: Some(512),
        cpus: None,
        cap_add: vec!["CHOWN".into(), "SETUID".into(), "SETGID".into(), "DAC_OVERRIDE".into(), "FOWNER".into()],
        read_only_root: false,
        restart: RestartPolicy::No,
        healthcheck: None,
        stop_timeout_ms: Some(20_000),
    };
    let pgid = rt.create(&spec).unwrap();
    rt.start(&pgid).unwrap();
    wait_ready(&rt, &pgid);
    assert_eq!(psql(&rt, &pgid, "CREATE TABLE t(v int); INSERT INTO t SELECT generate_series(1,1000);").exit_code, 0);

    let mut cfg = BackupConfig::new(img(HELPER));
    cfg.backups_volume = format!("{PREFIX}backups");
    cfg.helper_prefix = format!("{PREFIX}helper");
    cfg.keep = 2;
    let subject = BackupSubject {
        service: "bos-test-a11-postgres".into(),
        version: "16".into(),
        image_digest: pg.digest.clone(),
        state_schema: 16,
        container: pgid.clone(),
        volumes: vec![("data".into(), data.clone())],
        dump: None,
        databases: vec![],
    };
    let b1 = backup_run(&rt, &cfg, &subject, BackupKind::Manual).expect("backup.run");
    println!("PASS backup.run {} {} bytes", b1.id, b1.size_bytes);
    assert!(b1.size_bytes > 0);
    wait_ready(&rt, &pgid); // the quiesced service came back

    // Break the data.
    assert_eq!(psql(&rt, &pgid, "DROP TABLE t;").exit_code, 0);
    assert_ne!(psql(&rt, &pgid, "SELECT count(*) FROM t;").exit_code, 0);

    backup_restore(&rt, &cfg, &subject, &b1.id).expect("backup.restore");
    wait_ready(&rt, &pgid);
    let r = psql(&rt, &pgid, "SELECT count(*) FROM t;");
    assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "1000", "data is back");
    println!("PASS restore: 1000 rows are back");

    // Retention: keep 2 of 3.
    std::thread::sleep(std::time::Duration::from_millis(5));
    backup_run(&rt, &cfg, &subject, BackupKind::PreUpdate).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let b3 = backup_run(&rt, &cfg, &subject, BackupKind::Manual).unwrap();
    let list = backup_list(&rt, &cfg, &subject.service).unwrap();
    assert_eq!(list.len(), 2, "retention keeps the newest 2: {list:?}");
    assert_eq!(list[0].id, b3.id);
    assert!(!list.iter().any(|e| e.id == b1.id));
    println!("PASS retention: {} kept", list.len());
}
