// SPDX-License-Identifier: Apache-2.0
use battalion_services_api::canonical::{canonical_json, chain_hash, plan_sha256, plan_sha256_of_text, sha256_hex};
use battalion_services_api::catalog::ServiceCatalog;
use battalion_services_api::command::{AuditLine, Auth, CommandRequest, CommandResult, Op, Proof, Role};
use battalion_services_api::manifest::{refused_field, RefusedField};
use battalion_services_api::message::{self, check_window, normalize_pair_code, valid_pair_code, SignedFields};
use battalion_services_api::placeholder::{fill, scan, Context, Placeholder, PlaceholderError};
use battalion_services_api::plan::{Plan, PlanImage, PlanSecret, SecretAction};
use battalion_services_api::{names, schemas, ManifestError, Refusal, ServiceManifest, VersionRange};
use battalion_app_api::Version;
use serde_json::{json, Value};

fn fixture(name: &str) -> Value {
    let (_, text) = schemas::fixtures::ALL.iter().find(|(n, _)| *n == name).unwrap();
    serde_json::from_str(text).unwrap()
}

fn refuse(base: &str, edit: impl FnOnce(&mut Value)) -> ManifestError {
    let mut v = fixture(base);
    edit(&mut v);
    ServiceManifest::parse(&v.to_string()).expect_err("must be refused")
}

fn refused(base: &str, edit: impl FnOnce(&mut Value)) -> RefusedField {
    match refuse(base, edit) {
        ManifestError::Refused(r) => r,
        other => panic!("expected a refused field, got {other:?}"),
    }
}

// ---- examples ----

#[test]
fn every_example_passes() {
    for (name, text) in schemas::fixtures::ALL {
        let m = ServiceManifest::parse(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(&m.id, name);
    }
}

#[test]
fn example_details_read_as_the_design_says() {
    let pg = ServiceManifest::parse(schemas::fixtures::POSTGRES).unwrap();
    assert_eq!(pg.state_schema, 17);
    assert!(pg.update_backup() && pg.image_signed() && pg.supports("linux/arm64"));
    assert_eq!(pg.provides["database"].provision.len(), 2);
    let sb = ServiceManifest::parse(schemas::fixtures::STARBASE).unwrap();
    assert_eq!(sb.depends[0].alias, "db");
    assert!(sb.depends[0].shared, "shared defaults to true");
    assert!(!sb.supports("linux/arm64"));
    assert_eq!(sb.settle_ms(), 120_000);
    assert!(sb.pull_ref().starts_with("ghcr.io/superiorsoft-llc/starbase@sha256:"));
    let caddy = ServiceManifest::parse(schemas::fixtures::CADDY).unwrap();
    assert!(caddy.is_edge());
    assert!(!caddy.update_backup(), "update.backup false wins over a backup volume");
    assert_eq!(caddy.state_schema, 1, "stateSchema defaults to 1");
}

#[test]
fn unknown_fields_are_ignored() {
    let mut v = fixture("starbase");
    v["futureThing"] = json!({"x": 1});
    v["run"]["newKnob"] = json!(true);
    v["health"]["grace"] = json!(3);
    assert!(ServiceManifest::parse(&v.to_string()).is_ok());
}

#[test]
fn a_manifest_round_trips() {
    for (_, text) in schemas::fixtures::ALL {
        let m = ServiceManifest::parse(text).unwrap();
        let again = ServiceManifest::parse(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(m, again);
    }
}

// ---- refused fields ----

#[test]
fn privileged_is_refused_at_the_top_and_in_run() {
    assert_eq!(refused("starbase", |v| v["privileged"] = json!(true)), RefusedField::Privileged);
    assert_eq!(refused("starbase", |v| v["run"]["privileged"] = json!(true)), RefusedField::Privileged);
    // asking for false is not asking
    let mut v = fixture("starbase");
    v["privileged"] = json!(false);
    assert!(ServiceManifest::parse(&v.to_string()).is_ok());
}

#[test]
fn host_namespaces_are_refused() {
    for k in ["networkMode", "network_mode", "network", "net"] {
        assert_eq!(refused("starbase", |v| v["run"][k] = json!("host")), RefusedField::HostNetwork, "{k}");
    }
    assert_eq!(refused("starbase", |v| v["hostNetwork"] = json!(true)), RefusedField::HostNetwork);
    for k in ["pid", "pidMode"] {
        assert_eq!(refused("starbase", |v| v["run"][k] = json!("host")), RefusedField::HostPid, "{k}");
    }
    assert_eq!(refused("starbase", |v| v["hostPid"] = json!(true)), RefusedField::HostPid);
    for k in ["ipc", "ipcMode"] {
        assert_eq!(refused("starbase", |v| v[k] = json!("HOST")), RefusedField::HostIpc, "{k}");
    }
    assert_eq!(refused("starbase", |v| v["run"]["hostIpc"] = json!(true)), RefusedField::HostIpc);
}

#[test]
fn devices_are_refused() {
    assert_eq!(refused("starbase", |v| v["devices"] = json!(["/dev/kvm"])), RefusedField::Devices);
    assert_eq!(refused("starbase", |v| v["run"]["devices"] = json!([{"path": "/dev/fuse"}])), RefusedField::Devices);
    assert_eq!(refused("starbase", |v| v["run"]["deviceRequests"] = json!([{"driver": "nvidia"}])), RefusedField::Devices);
}

#[test]
fn the_docker_socket_is_refused_anywhere() {
    assert_eq!(refused("starbase", |v| v["volumes"][0]["mount"] = json!("/var/run/docker.sock")), RefusedField::DockerSocket);
    assert_eq!(refused("starbase", |v| v["env"]["DOCKER_HOST"] = json!("unix:///var/run/docker.sock")), RefusedField::DockerSocket);
    assert_eq!(refused("starbase", |v| v["env"]["DOCKER_HOST"] = json!("npipe:////./pipe/docker_engine")), RefusedField::DockerSocket);
    assert_eq!(refused("starbase", |v| v["run"]["command"] = json!(["socat", "/run/Docker.sock"])), RefusedField::DockerSocket);
}

#[test]
fn bind_mounts_are_refused() {
    assert_eq!(refused("starbase", |v| v["volumes"][0]["source"] = json!("/home/me")), RefusedField::BindMount);
    assert_eq!(refused("starbase", |v| v["volumes"][0]["hostPath"] = json!("C:\\data")), RefusedField::BindMount);
    assert_eq!(refused("starbase", |v| v["volumes"][0]["type"] = json!("bind")), RefusedField::BindMount);
    assert_eq!(refused("starbase", |v| v["binds"] = json!(["/etc:/host-etc"])), RefusedField::BindMount);
    assert_eq!(refused("starbase", |v| v["run"]["mounts"] = json!([{"type": "volume"}])), RefusedField::BindMount);
}

#[test]
fn capabilities_outside_the_allow_list_are_refused() {
    assert_eq!(refused("caddy", |v| v["run"]["capAdd"] = json!(["NET_BIND_SERVICE", "SYS_ADMIN"])), RefusedField::Capability("SYS_ADMIN".into()));
    assert_eq!(refused("caddy", |v| v["run"]["capAdd"] = json!(["ALL"])), RefusedField::Capability("ALL".into()));
    assert_eq!(refused("starbase", |v| v["run"]["cap_add"] = json!(["NET_ADMIN"])), RefusedField::Capability("NET_ADMIN".into()));
    for c in battalion_services_api::manifest::CAP_ALLOW {
        let mut v = fixture("caddy");
        v["run"]["capAdd"] = json!([c]);
        assert!(ServiceManifest::parse(&v.to_string()).is_ok(), "{c} is allowed");
    }
}

#[test]
fn only_the_edge_publishes_host_ports_and_only_80_443() {
    assert_eq!(refused("starbase", |v| v["ports"][0]["expose"] = json!("host")), RefusedField::HostPort("http".into()));
    assert_eq!(refused("caddy", |v| { v.as_object_mut().unwrap().remove("role"); }), RefusedField::HostPort("http".into()));
    assert_eq!(refused("caddy", |v| v["ports"][0]["container"] = json!(8080)), RefusedField::HostPort("http".into()));
}

#[test]
fn every_refused_field_has_a_code_and_a_sentence() {
    let all = [
        RefusedField::Privileged,
        RefusedField::HostNetwork,
        RefusedField::HostPid,
        RefusedField::HostIpc,
        RefusedField::Devices,
        RefusedField::DockerSocket,
        RefusedField::BindMount,
        RefusedField::Capability("X".into()),
        RefusedField::HostPort("p".into()),
    ];
    for r in all {
        assert!(!r.code().is_empty());
        assert!(!ManifestError::Refused(r).to_string().is_empty());
    }
    assert_eq!(refused_field(&json!({"id": "x"})), None);
}

// ---- id rules and other checks ----

#[test]
fn id_rules() {
    for bad in ["a", "-ab", "Ab", "a_b", "a.b", &"a".repeat(64)] {
        assert!(matches!(refuse("starbase", |v| v["id"] = json!(bad)), ManifestError::Invalid { ref field, .. } if field == "id"), "{bad}");
    }
    for good in ["ab", "0a", "my-service-2", &"a".repeat(63)] {
        let mut v = fixture("starbase");
        v["id"] = json!(good);
        assert!(ServiceManifest::parse(&v.to_string()).is_ok(), "{good}");
    }
}

#[test]
fn field_rules() {
    let field = |e: ManifestError| match e {
        ManifestError::Invalid { field, .. } | ManifestError::Placeholder { field, .. } => field,
        other => panic!("{other:?}"),
    };
    assert!(matches!(refuse("starbase", |v| v["schema"] = json!(2)), ManifestError::Schema(2)));
    assert_eq!(field(refuse("starbase", |v| v["version"] = json!("1.0"))), "version");
    assert_eq!(field(refuse("starbase", |v| v["image"]["digest"] = json!("sha256:abc"))), "image.digest");
    assert_eq!(field(refuse("starbase", |v| v["image"]["ref"] = json!("x@sha256:00"))), "image.ref");
    assert_eq!(field(refuse("starbase", |v| v["image"]["platforms"] = json!(["windows/amd64"]))), "image.platforms");
    assert_eq!(field(refuse("starbase", |v| v["image"]["platforms"] = json!([]))), "image.platforms");
    assert_eq!(field(refuse("starbase", |v| v["role"] = json!("admin"))), "role");
    assert_eq!(field(refuse("starbase", |v| v["volumes"][0]["mount"] = json!("/app/../etc"))), "volumes[0].mount");
    assert_eq!(field(refuse("starbase", |v| v["secrets"][0]["as"] = json!("file:/etc/passwd"))), "secrets[0].as");
    assert_eq!(field(refuse("starbase", |v| v["secrets"][0]["generate"]["bytes"] = json!(4))), "secrets[0].generate.bytes");
    assert_eq!(field(refuse("starbase", |v| v["secrets"][0]["ask"] = json!({"label": "x"}))), "secrets[0]");
    assert_eq!(field(refuse("starbase", |v| v["health"]["tcp"] = json!({"port": "http"}))), "health");
    assert_eq!(field(refuse("starbase", |v| v["health"]["http"]["port"] = json!("nope"))), "health.http.port");
    assert_eq!(field(refuse("starbase", |v| v["depends"][0]["version"] = json!(">>16"))), "depends[0].version");
    assert_eq!(field(refuse("starbase", |v| v["depends"][0]["params"]["user"] = json!("x'; DROP"))), "depends[0].params.user");
    assert_eq!(field(refuse("starbase", |v| v["depends"][0]["service"] = json!("starbase"))), "depends[0].service");
    assert_eq!(field(refuse("starbase", |v| v["ports"][0]["expose"] = json!("internal"))), "web.port");
    assert_eq!(field(refuse("starbase", |v| v["discover"]["credentials"] = json!(["nope"]))), "discover.credentials");
    assert_eq!(field(refuse("starbase", |v| v["resources"]["memoryMinMb"] = json!(999))), "resources.memoryMinMb");
    assert_eq!(field(refuse("starbase", |v| v["env"]["BAD-NAME"] = json!("x"))), "env.BAD-NAME");
    assert!(matches!(refuse("starbase", |v| { v.as_object_mut().unwrap().remove("health"); }), ManifestError::NotJson(_)));
}

// ---- placeholders ----

#[test]
fn placeholders_are_checked_in_the_manifest() {
    let ph = |e: ManifestError| match e {
        ManifestError::Placeholder { field, error } => (field, error),
        other => panic!("{other:?}"),
    };
    assert_eq!(ph(refuse("starbase", |v| v["env"]["X"] = json!("${secret.nope}"))), ("env.X".into(), PlaceholderError::Unknown("secret.nope".into())));
    assert_eq!(ph(refuse("starbase", |v| v["env"]["X"] = json!("${dep.other.url}"))).1, PlaceholderError::Unknown("dep.other.url".into()));
    assert_eq!(ph(refuse("starbase", |v| v["env"]["X"] = json!("${whatever}"))).1, PlaceholderError::Unknown("whatever".into()));
    assert_eq!(ph(refuse("starbase", |v| v["env"]["X"] = json!("${proxy.url"))).1, PlaceholderError::Unclosed);
    // a provider-only placeholder in a service value
    assert_eq!(ph(refuse("starbase", |v| v["env"]["X"] = json!("${params.user}"))).1, PlaceholderError::Unknown("params.user".into()));
    // a service-only placeholder in a provider template
    assert_eq!(ph(refuse("postgres", |v| v["provides"]["database"]["outputs"]["x"] = json!("${secret.superuser_password}"))).0, "provides.database.outputs.x");
    let mut v = fixture("starbase");
    v["env"]["OK"] = json!("${secret.admin_api_key}-${self.id}-${target.domain}-$HOME");
    assert!(ServiceManifest::parse(&v.to_string()).is_ok());
}

#[test]
fn fill_never_makes_an_empty_string_for_an_unknown_value() {
    let r = |p: &Placeholder| match p {
        Placeholder::Dep { alias, key } if alias == "db" && key == "url" => Some("postgres://x".to_string()),
        Placeholder::ProxyUrl => Some("https://s.example.com".to_string()),
        _ => None,
    };
    assert_eq!(fill("a ${dep.db.url} b ${proxy.url}", Context::Service, &r).unwrap(), "a postgres://x b https://s.example.com");
    assert_eq!(fill("${dep.db.user}", Context::Service, &r), Err(PlaceholderError::Unresolved("dep.db.user".into())));
    assert_eq!(fill("${nope.x}", Context::Service, &r), Err(PlaceholderError::Unknown("nope.x".into())));
    assert_eq!(fill("no placeholders, $5", Context::Service, &r).unwrap(), "no placeholders, $5");
    assert_eq!(scan("${params.user}:${binding.password}", Context::Provider).unwrap().len(), 2);
}

// ---- version ranges ----

#[test]
fn version_ranges() {
    let r = VersionRange::parse(">=16 <18").unwrap();
    let v = |s: &str| Version::parse(s).unwrap();
    assert!(r.matches(&v("17.2.0")) && r.matches(&v("16.0.0")));
    assert!(!r.matches(&v("18.0.0")) && !r.matches(&v("15.9.9")));
    assert!(VersionRange::parse("1.2.3").unwrap().matches(&v("1.2.3")));
    assert!(VersionRange::parse("").is_none() && VersionRange::parse(">=x").is_none() && VersionRange::parse("~1").is_none());
}

// ---- canonical JSON and planSha256 ----

#[test]
fn canonical_hash_is_stable_across_key_order_and_whitespace() {
    let a = r#"{"b":1,"a":{"y":[1,2,{"q":true,"p":null}],"x":"s"},"c":"é\n"}"#;
    let b = "{\n  \"c\": \"é\\n\",\n  \"a\": { \"x\": \"s\", \"y\": [1, 2, {\"p\": null, \"q\": true}] },\n  \"b\": 1\n}";
    assert_eq!(plan_sha256_of_text(a), plan_sha256_of_text(b));
    let va: Value = serde_json::from_str(a).unwrap();
    assert_eq!(canonical_json(&va), r#"{"a":{"x":"s","y":[1,2,{"p":null,"q":true}]},"b":1,"c":"é\n"}"#);
    // array order matters
    assert_ne!(plan_sha256_of_text("[1,2]"), plan_sha256_of_text("[2,1]"));
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

#[test]
fn keys_sort_by_utf16_code_units() {
    // U+FB01 (one UTF-16 unit, 0xFB01) sorts before U+1F600 (surrogates 0xD83D..): byte order would say the opposite
    let v = json!({"\u{1F600}": 1, "\u{FB01}": 2, "a": 3});
    let c = canonical_json(&v);
    assert!(c.find('a').unwrap() < c.find('\u{1F600}').unwrap());
    assert!(c.find('\u{1F600}').unwrap() < c.find('\u{FB01}').unwrap());
}

fn sample_plan() -> Plan {
    Plan {
        op: "install".into(),
        instance_id: "3f0c".into(),
        subject: "starbase".into(),
        images: vec![PlanImage { service: "starbase".into(), reference: "ghcr.io/superiorsoft-llc/starbase".into(), digest: format!("sha256:{}", "a".repeat(64)), signed: true }],
        secrets: vec![PlanSecret { service: "starbase".into(), name: "smtp".into(), action: SecretAction::Ask, value_sha256: Some(sha256_hex(b"typed")) }],
        ..Default::default()
    }
}

#[test]
fn plan_hash_matches_its_json_in_any_key_order() {
    let p = sample_plan();
    let h = p.sha256();
    assert_eq!(h, plan_sha256(&p));
    // the device receives JSON; re-ordering it does not change the hash
    let v = serde_json::to_value(&p).unwrap();
    let mut obj: Vec<(String, Value)> = v.as_object().unwrap().clone().into_iter().collect();
    obj.reverse();
    let reordered = format!("{{{}}}", obj.iter().map(|(k, v)| format!("{}:{}", Value::String(k.clone()), v)).collect::<Vec<_>>().join(","));
    assert_eq!(plan_sha256_of_text(&reordered).unwrap(), h);
    // any change in content changes it
    let mut q = p.clone();
    q.secrets[0].value_sha256 = Some(sha256_hex(b"swapped"));
    assert_ne!(q.sha256(), h);
    assert_eq!(h.len(), 64);
}

#[test]
fn audit_chain_links() {
    let mut l = AuditLine { seq: 1, at: 5, actor: "phone".into(), op: "install".into(), subject: "starbase".into(), rid: Some("r1".into()), plan_sha256: None, outcome: "installed".into(), refusal: None, prev_hash: String::new(), hash: String::new() };
    l.hash = l.compute_hash();
    let mut v = serde_json::to_value(&l).unwrap();
    v.as_object_mut().unwrap().remove("hash");
    assert_eq!(l.hash, chain_hash("", &v));
    let mut edited = l.clone();
    edited.outcome = "refused".into();
    assert_ne!(edited.compute_hash(), l.hash);
}

// ---- signed messages ----

fn fields() -> SignedFields {
    SignedFields {
        instance_id: "9b1c2d3e-0000-4000-8000-000000000001".into(),
        device_id: "phone-1".into(),
        rid: "r-42".into(),
        op: Op::Install,
        subject: "starbase".into(),
        plan_sha256: "0".repeat(64),
        at: 1_764_000_000_000,
        nonce: "abcdefghijklmnop".into(),
    }
}

#[test]
fn signed_message_has_the_fixed_lines_and_parses_back() {
    let f = fields();
    let m = f.message().unwrap();
    assert_eq!(m, format!("battalionos-services-v1\n9b1c2d3e-0000-4000-8000-000000000001\nphone-1\nr-42\ninstall\nstarbase\n{}\n1764000000000\nabcdefghijklmnop\n", "0".repeat(64)));
    assert_eq!(SignedFields::parse(&m).unwrap(), f);
}

#[test]
fn signed_message_refuses_ambiguous_fields() {
    let bad = |edit: fn(&mut SignedFields)| {
        let mut f = fields();
        edit(&mut f);
        f.message().expect_err("must refuse")
    };
    assert_eq!(bad(|f| f.subject = "a\nb".into()), message::MessageError::Field("subject"));
    assert_eq!(bad(|f| f.device_id = String::new()), message::MessageError::Field("deviceId"));
    assert_eq!(bad(|f| f.plan_sha256 = "A".repeat(64)), message::MessageError::Field("planSha256"));
    assert_eq!(bad(|f| f.nonce = "short".into()), message::MessageError::Field("nonce"));
    assert_eq!(bad(|f| f.op = Op::Start), message::MessageError::Field("op"));
    let m = fields().message().unwrap();
    assert_eq!(SignedFields::parse(&m.replace("services-v1", "services-v2")), Err(message::MessageError::Domain));
    assert_eq!(SignedFields::parse(m.trim_end()), Err(message::MessageError::Shape));
    assert_eq!(SignedFields::parse(&format!("{m}extra\n")), Err(message::MessageError::Shape));
    assert_eq!(SignedFields::parse(&m.replace("1764000000000", "01764")), Err(message::MessageError::Field("at")));
}

#[test]
fn signed_fields_from_a_request() {
    let f = fields();
    let req = CommandRequest {
        op: "install".into(),
        subject: "starbase".into(),
        args: json!({}),
        plan_sha256: Some(f.plan_sha256.clone()),
        proof: Proof::Signed { device_id: f.device_id.clone(), rid: f.rid.clone(), at: f.at, nonce: f.nonce.clone(), signature: "sig".into() },
    };
    assert_eq!(SignedFields::from_request(&f.instance_id, &req).unwrap(), f);
    let wire = serde_json::to_string(&req).unwrap();
    assert!(wire.contains(r#""kind":"signed""#) && wire.contains(r#""planSha256""#));
    let mut no_proof = req.clone();
    no_proof.proof = Proof::None;
    assert_eq!(SignedFields::from_request(&f.instance_id, &no_proof), Err(Refusal::SignatureRequired));
    let mut unknown = req.clone();
    unknown.op = "format.disk".into();
    assert_eq!(SignedFields::from_request(&f.instance_id, &unknown), Err(Refusal::UnknownOp));
}

#[test]
fn other_messages() {
    let id = "inst-1";
    assert_eq!(message::pair_message(id, "ABCD-EFGH-JKMN-PQRS", "pc", 7, "abcdefghijklmnop").unwrap(), "battalionos-services-pair-v1\ninst-1\nABCD-EFGH-JKMN-PQRS\npc\n7\nabcdefghijklmnop\n");
    assert_eq!(message::session_message(id, "pc", 7, "abcdefghijklmnop").unwrap(), "battalionos-services-session-v1\ninst-1\npc\n7\nabcdefghijklmnop\n");
    assert_eq!(message::rotate_message(id, "pc", "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3", 7).unwrap(), "battalionos-services-rotate-v1\ninst-1\npc\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n7\n");
    assert_eq!(message::api_message(id, "r1", Op::ApiSuspend, "all", 7, "abcdefghijklmnop").unwrap(), "battalionos-services-api-v1\ninst-1\nr1\napi.suspend\nall\n7\nabcdefghijklmnop\n");
    assert!(message::api_message(id, "r1", Op::Install, "all", 7, "abcdefghijklmnop").is_err(), "the API may only do api.*");
    assert!(message::pair_message(id, "ABCD-EFGH-IJKL-MNOP", "pc", 7, "abcdefghijklmnop").is_err(), "I, L, O are not in the alphabet");
}

#[test]
fn pair_codes() {
    assert!(valid_pair_code("0123-4567-89AB-CDEF"));
    assert!(!valid_pair_code("0123456789ABCDEF"));
    assert_eq!(normalize_pair_code("o123 4567 89ab cdef").as_deref(), Some("0123-4567-89AB-CDEF"));
    assert_eq!(normalize_pair_code("iL23-4567-89AB-CDEF").as_deref(), Some("1123-4567-89AB-CDEF"));
    assert_eq!(normalize_pair_code("0123-4567"), None);
}

#[test]
fn window_check() {
    assert!(check_window(1000, 1000 + 3_600_000, 3_600_000).is_ok());
    assert_eq!(check_window(1000, 1001 + 3_600_000, 3_600_000), Err(Refusal::Expired));
    assert_eq!(check_window(5_000_000, 1000, 3_600_000), Err(Refusal::Expired), "from the future");
}

// ---- ops, roles, refusals, results ----

#[test]
fn ops_round_trip_and_the_signed_list_matches_the_design() {
    for op in Op::ALL {
        assert_eq!(Op::parse(op.name()), Some(*op));
        assert_eq!(serde_json::to_value(op).unwrap(), json!(op.name()));
    }
    let signed: Vec<&str> = Op::ALL.iter().filter(|o| o.is_signed()).map(|o| o.name()).collect();
    assert_eq!(
        signed,
        ["install", "update", "rollback", "remove", "configure", "backup.restore", "adopt", "release", "devices.add", "devices.remove", "devices.role", "devices.rotate", "pairing.open", "settings.set", "manager.update"]
    );
    let api: Vec<&str> = Op::ALL.iter().filter(|o| o.is_api()).map(|o| o.name()).collect();
    assert_eq!(api, ["api.stop", "api.suspend", "api.resume", "api.destroy"]);
    assert_eq!(Op::HealthRollback.auth(), Auth::Internal);
}

#[test]
fn roles() {
    for op in [Op::Install, Op::Update, Op::Rollback, Op::Remove, Op::Configure, Op::BackupRestore, Op::Adopt, Op::Start, Op::Status, Op::BackupRun] {
        assert!(Role::Member.allows(op), "{}", op.name());
    }
    for op in [Op::DevicesAdd, Op::DevicesRemove, Op::DevicesRole, Op::DevicesRotate, Op::PairingOpen, Op::SettingsSet, Op::ManagerUpdate, Op::Release] {
        assert!(!Role::Member.allows(op) && Role::Admin.allows(op), "{}", op.name());
    }
    for op in [Op::HealthRollback, Op::ApiDestroy, Op::Pair] {
        assert!(!Role::Admin.allows(op), "{}", op.name());
    }
}

#[test]
fn refusal_codes_are_unique_and_round_trip() {
    let mut seen = std::collections::BTreeSet::new();
    for r in Refusal::ALL {
        assert!(seen.insert(r.code()), "duplicate code {}", r.code());
        assert_eq!(Refusal::from_code(r.code()), Some(*r));
        assert_eq!(serde_json::to_value(r).unwrap(), json!(r.code()));
        assert!(!r.message().is_empty() && (400..600).contains(&r.status()));
    }
    for c in ["unknown-device", "not-allowed", "bad-signature", "wrong-manager", "expired", "replayed", "plan-changed", "already-paired", "last-admin", "locked"] {
        assert!(Refusal::from_code(c).is_some(), "{c}");
    }
}

#[test]
fn results_carry_the_fixed_sentence() {
    let r = CommandResult::refused(Refusal::PlanChanged, Some("r1".into()));
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v, json!({"ok": false, "rid": "r1", "error": {"code": "plan-changed", "message": Refusal::PlanChanged.message()}}));
    assert_eq!(serde_json::from_value::<CommandResult>(v).unwrap().refusal(), Some(Refusal::PlanChanged));
    assert_eq!(serde_json::to_value(CommandResult::ok(None, None)).unwrap(), json!({"ok": true}));
}

#[test]
fn a_request_with_an_unknown_op_still_parses() {
    let req: CommandRequest = serde_json::from_str(r#"{"op":"nuke"}"#).unwrap();
    assert_eq!(req.op(), Err(Refusal::UnknownOp));
    assert_eq!(req.proof, Proof::None);
}

// ---- catalog ----

#[test]
fn catalog_reads_leniently() {
    let text = json!({
        "schema": 1,
        "services": [
            {"id": "postgres", "name": "PostgreSQL", "publicKey": "RWQ...", "versions": [
                {"version": "16.4.0", "manifestUrl": "p/16.json", "manifestSigUrl": "p/16.json.minisig"},
                {"version": "17.2.0", "manifestUrl": "p/17.json", "manifestSigUrl": "p/17.json.minisig"}]},
            {"id": "Bad_Id", "name": "x", "publicKey": "k", "versions": [{"version": "1.0.0", "manifestUrl": "a", "manifestSigUrl": "b"}]},
            {"id": "nover", "name": "x", "publicKey": "k", "versions": []},
            {"name": "no id"},
            {"id": "postgres", "name": "again", "publicKey": "k", "versions": [{"version": "1.0.0", "manifestUrl": "a", "manifestSigUrl": "b"}]}
        ]
    })
    .to_string();
    let (cat, skipped) = ServiceCatalog::parse(&text).unwrap();
    assert_eq!(cat.services.len(), 1);
    assert_eq!(skipped.len(), 4);
    assert_eq!(cat.get("postgres").unwrap().latest().unwrap().version, "17.2.0");
    assert!(ServiceCatalog::parse(r#"{"schema":2,"services":[]}"#).is_err());
}

// ---- names ----

#[test]
fn names_and_labels() {
    assert_eq!(names::container("starbase"), "bos-starbase");
    assert_eq!(names::container_prev("starbase"), "bos-starbase-prev");
    assert_eq!(names::volume("postgres", "data"), "bos-postgres-data");
    let l = names::labels("inst", "starbase", "1.0.0", "r1");
    assert!(names::owned_by(&l, "inst") && !names::owned_by(&l, "other"));
    assert!(!names::owned_by(&Default::default(), "inst"));
}

// ---- schemas ----

#[test]
fn schemas_are_json_and_fixtures_cover_the_required_fields() {
    for (name, text) in schemas::ALL {
        let v: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(v["$schema"], "https://json-schema.org/draft/2020-12/schema");
    }
    let service: Value = serde_json::from_str(schemas::SERVICE_JSON).unwrap();
    for (name, _) in schemas::fixtures::ALL {
        let f = fixture(name);
        for req in service["required"].as_array().unwrap() {
            assert!(f.get(req.as_str().unwrap()).is_some(), "{name} lacks {req}");
        }
    }
    let command: Value = serde_json::from_str(schemas::COMMAND_JSON).unwrap();
    let ops: Vec<&str> = command["$defs"]["request"]["properties"]["op"]["enum"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let external: Vec<&str> = Op::ALL.iter().filter(|o| o.auth() != Auth::Internal).map(|o| o.name()).collect();
    assert_eq!(ops, external, "the command schema lists every external op");
}
