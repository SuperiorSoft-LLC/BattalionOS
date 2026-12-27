// SPDX-License-Identifier: MPL-2.0
use battalion_app_api::catalog::{CatalogError, FeedError};
use battalion_app_api::{schemas, Catalog, Feed, Manifest, ManifestError, ReadyError, ReadyFile, CONTRACT};
use serde_json::{json, Value};

const P: &str = "windows-x86_64";

fn good() -> Value {
    json!({
        "manifest": 1, "id": "example", "name": "Example", "version": "1.2.0",
        "contract": {"min": 1, "max": 1},
        "process": { P: {"library": "lib/example.dll"} },
        "permissions": ["window"]
    })
}

fn refuse(edit: impl FnOnce(&mut Value)) -> ManifestError {
    let mut v = good();
    edit(&mut v);
    Manifest::parse(&v.to_string(), P, CONTRACT).expect_err("must be refused")
}

#[test]
fn good_manifest_loads_with_defaults() {
    let m = Manifest::parse(&good().to_string(), P, CONTRACT).unwrap();
    let p = m.process_for(P).unwrap();
    assert_eq!((p.ready_timeout_ms, p.stop_timeout_ms), (60_000, 10_000));
    assert!(m.ui.is_none() && m.init.is_none() && m.cli.is_empty());
}

#[test]
fn unknown_fields_are_ignored_and_optional_parts_stay_optional() {
    let mut v = good();
    v["futureThing"] = json!({"x": 1});
    v["process"][P]["newKnob"] = json!(true);
    assert!(Manifest::parse(&v.to_string(), P, CONTRACT).is_ok());
    // UI-only app: no process part at all
    let ui_only = json!({"manifest":1,"id":"page","name":"Page","version":"0.1.0","contract":{"min":1,"max":2},"ui":{"entry":"ui/index.html"}});
    assert!(Manifest::parse(&ui_only.to_string(), P, CONTRACT).is_ok());
}

#[test]
fn bad_manifests_are_refused_by_reason() {
    assert!(matches!(Manifest::parse("{nope", P, 1), Err(ManifestError::NotJson(_))));
    assert_eq!(refuse(|v| v["manifest"] = json!(2)), ManifestError::UnsupportedManifest(2));
    for bad in ["A", "x", "-a", "a_b", "../x", "a/b", &"a".repeat(64)] {
        assert_eq!(refuse(|v| v["id"] = json!(bad)), ManifestError::BadId(bad.to_string()), "{bad}");
    }
    assert_eq!(refuse(|v| v["name"] = json!("  ")), ManifestError::EmptyName);
    assert_eq!(refuse(|v| v["version"] = json!("1.2")), ManifestError::BadVersion("1.2".into()));
    assert_eq!(refuse(|v| v["contract"] = json!({"min": 2, "max": 1})), ManifestError::BadContractRange { min: 2, max: 1 });
    assert_eq!(refuse(|v| v["contract"] = json!({"min": 0, "max": 1})), ManifestError::BadContractRange { min: 0, max: 1 });
    assert_eq!(refuse(|v| v["contract"] = json!({"min": 2, "max": 3})), ManifestError::ContractNotSupported { os: 1, min: 2, max: 3 });
    assert_eq!(refuse(|v| v["minOs"] = json!("new")), ManifestError::BadMinOs("new".into()));
    // The old exit policy is gone: apps always stop with the OS. A manifest that still says it is not refused.
    let mut v = good();
    v["onOsExit"] = json!("keep");
    assert!(Manifest::parse(&v.to_string(), P, CONTRACT).is_ok());
    assert_eq!(refuse(|v| v["permissions"] = json!(["root"])), ManifestError::UnknownPermission("root".into()));
    assert_eq!(refuse(|v| v["cli"] = json!([{"name": "Bad Name", "exec": "bin/x"}])), ManifestError::BadCliName("Bad Name".into()));
    assert_eq!(refuse(|v| v["process"][P]["library"] = json!(" ")), ManifestError::EmptyExec("process"));
    // no process for this platform, no UI
    assert_eq!(refuse(|v| v["process"] = json!({"linux-x86_64": {"library": "lib/x.so"}})), ManifestError::NothingToRun);
}

#[test]
fn os_cli_only_1_a_tool_only_package_is_valid_and_an_empty_one_is_not() {
    let base = json!({"manifest":1,"id":"tools","name":"Tools","version":"1.0.0","contract":{"min":1,"max":1}});
    let with = |k: &str, val: Value| {
        let mut v = base.clone();
        v[k] = val;
        Manifest::parse(&v.to_string(), P, CONTRACT)
    };
    for cli in [json!([{"name": "starbase", "exec": "bin/starbase"}]), json!([{"name": "starbase-mcp", "kind": "mcp", "files": {"windows": "bin/m.exe"}}])] {
        let m = with("cli", cli).unwrap();
        assert!(m.tool_only(P) && m.ui.is_none() && m.process.is_empty());
    }
    // truly empty, and tools for another platform only
    assert_eq!(Manifest::parse(&base.to_string(), P, CONTRACT), Err(ManifestError::NothingToRun));
    assert_eq!(with("cli", json!([])), Err(ManifestError::NothingToRun));
    assert_eq!(with("cli", json!([{"name": "starbase", "files": {"macos": "bin/starbase"}}])), Err(ManifestError::NothingToRun));
    // an app with a page or a process is not tool-only
    assert!(!with("ui", json!({"entry": "ui/index.html"})).unwrap().tool_only(P));
    assert!(!Manifest::parse(&good().to_string(), P, CONTRACT).unwrap().tool_only(P));
}

#[test]
fn paths_that_leave_the_package_are_refused() {
    for p in ["../x.dll", "/abs/x.dll", "C:/x.dll", "bin\\..\\..\\x.dll", "bin//x.dll", ""] {
        let e = refuse(|v| v["process"][P]["library"] = json!(p));
        assert!(matches!(e, ManifestError::UnsafePath { .. } | ManifestError::EmptyExec(_)), "{p}: {e:?}");
    }
    assert!(matches!(refuse(|v| v["icon"] = json!("../icon.png")), ManifestError::UnsafePath { field: "icon", .. }));
    assert!(matches!(
        refuse(|v| v["ui"] = json!({"entry": "../../etc/x"})),
        ManifestError::UnsafePath { field: "ui.entry", .. }
    ));
}

#[test]
fn ready_file_refusals() {
    let ok = r#"{"contract":1,"pid":42,"url":"http://127.0.0.1:5000"}"#;
    let r = ReadyFile::parse(ok, 1).unwrap();
    assert_eq!((r.health.as_str(), r.stop.as_str()), ("/health", "/stop"));
    assert_eq!(ReadyFile::parse(r#"{"contract":2,"pid":42,"url":"http://127.0.0.1:1"}"#, 1), Err(ReadyError::WrongContract { expected: 1, got: 2 }));
    assert_eq!(ReadyFile::parse(r#"{"contract":1,"pid":0,"url":"http://127.0.0.1:1"}"#, 1), Err(ReadyError::ZeroPid));
    for u in ["http://example.com", "https://127.0.0.1:1", "http://127.0.0.1.evil.com", "http://0.0.0.0:1"] {
        let j = format!(r#"{{"contract":1,"pid":3,"url":"{u}"}}"#);
        assert!(matches!(ReadyFile::parse(&j, 1), Err(ReadyError::BadUrl(_))), "{u}");
    }
    assert!(matches!(ReadyFile::parse("x", 1), Err(ReadyError::NotJson(_))));
}

fn entry(id: &str) -> Value {
    json!({"id": id, "name": id, "publicKey": "RWQabc", "contract": {"min":1,"max":1}, "channels": {"stable": "https://example.org/app.json"}})
}

#[test]
fn catalog_v2_refusals_and_lenient_reading() {
    let c = json!({"schema": 2, "apps": [entry("one-app"), entry("two-app")]});
    assert_eq!(Catalog::parse(&c.to_string()).unwrap().apps.len(), 2);
    assert_eq!(Catalog::parse(&json!({"schema": 1, "apps": []}).to_string()), Err(CatalogError::UnsupportedSchema(1)));
    let dup = json!({"schema": 2, "apps": [entry("one-app"), entry("one-app")]});
    assert_eq!(Catalog::parse(&dup.to_string()), Err(CatalogError::DuplicateId("one-app".into())));
    let mut nokey = entry("no-key");
    nokey["publicKey"] = json!(" ");
    let mut http = entry("plain-http");
    http["channels"] = json!({"stable": "http://example.org/app.json"});
    let mixed = json!({"schema": 2, "apps": [entry("fine-app"), nokey, http, {"id": "broken"}]});
    let (ok, bad) = Catalog::parse_lenient(&mixed.to_string()).unwrap();
    assert_eq!(ok.len(), 1, "one bad entry must not hide the rest");
    assert!(bad.iter().any(|(id, e)| id == "no-key" && *e == CatalogError::NoKey("no-key".into())));
    assert!(bad.iter().any(|(id, e)| id == "plain-http" && matches!(e, CatalogError::InsecureUrl { .. })));
    assert!(bad.iter().any(|(id, _)| id == "broken"));
}

#[test]
fn os_catalog_meta_1_keywords_and_docs_round_trip_and_the_schema_states_the_limits() {
    use battalion_app_api::catalog::{catalog_docs, catalog_keywords, MAX_KEYWORDS, MAX_KEYWORD_LEN};
    let mut full = entry("meta-app");
    full["keywords"] = json!(["notes", "markdown", "écrire"]);
    full["docs"] = json!("https://docs.example.org/meta-app");
    let c = Catalog::parse(&json!({"schema": 2, "apps": [full]}).to_string()).unwrap();
    let a = &c.apps[0];
    assert_eq!(a.keywords.as_deref().unwrap(), ["notes", "markdown", "écrire"]);
    assert_eq!(a.docs.as_deref(), Some("https://docs.example.org/meta-app"));
    assert_eq!(Catalog::parse(&serde_json::to_string(&c).unwrap()).unwrap(), c, "round trip");
    // An old entry: none, and none written back.
    let old = Catalog::parse(&json!({"schema": 2, "apps": [entry("old-app")]}).to_string()).unwrap();
    assert!(old.apps[0].keywords.is_none() && old.apps[0].docs.is_none());
    let text = serde_json::to_string(&old).unwrap();
    assert!(!text.contains("keywords") && !text.contains("docs"), "{text}");
    // The schema states the same limits as the code.
    let s: Value = serde_json::from_str(schemas::CATALOG_JSON).unwrap();
    let k = &s["$defs"]["CatalogApp"]["properties"]["keywords"];
    assert_eq!(k["maxItems"].as_u64(), Some(MAX_KEYWORDS as u64));
    assert_eq!(k["items"]["maxLength"].as_u64(), Some(MAX_KEYWORD_LEN as u64));
    assert!(s["$defs"]["CatalogApp"]["properties"]["docs"]["pattern"].as_str().unwrap().starts_with("^https://"));
    // The reader's rules.
    let long = "x".repeat(MAX_KEYWORD_LEN + 1);
    let words: Vec<String> = [" notes ", "", "Notes", &long, "a\u{7}b", "ok"].map(String::from).into();
    assert_eq!(catalog_keywords(Some(&words)), ["notes", "ok"], "trimmed, repeats and bad words left out");
    let many: Vec<String> = (0..MAX_KEYWORDS + 5).map(|i| format!("w{i}")).collect();
    assert_eq!(catalog_keywords(Some(&many)).len(), MAX_KEYWORDS, "capped");
    assert!(catalog_keywords(None).is_empty());
    assert_eq!(catalog_docs(Some(" https://x.example/d ")).as_deref(), Some("https://x.example/d"));
    for bad in ["http://x.example/d", "javascript:alert(1)", "https://", "https:///x", "https://x.example/a b", "file:///c:/d.html"] {
        assert!(catalog_docs(Some(bad)).is_none(), "{bad}");
    }
}

#[test]
fn os_catalog_meta_1_a_writer_is_refused_bad_keywords_or_docs_and_a_reader_still_lists_the_app() {
    use battalion_app_api::catalog::MAX_KEYWORDS;
    let cases = [
        ("too-many", json!({"keywords": (0..=MAX_KEYWORDS).map(|i| format!("w{i}")).collect::<Vec<_>>()})),
        ("too-long", json!({"keywords": ["x".repeat(41)]})),
        ("repeated", json!({"keywords": ["notes", "NOTES"]})),
        ("blank-word", json!({"keywords": [" "]})),
        ("untrimmed", json!({"keywords": [" notes"]})),
        ("plain-http", json!({"docs": "http://x.example/d"})),
        ("script-url", json!({"docs": "javascript:alert(1)"})),
    ];
    for (id, extra) in cases {
        let mut e = entry(id);
        e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let text = json!({"schema": 2, "apps": [e]}).to_string();
        assert!(matches!(Catalog::parse(&text), Err(CatalogError::BadMeta { .. })), "{id}: the writer's parse refuses it");
        let (ok, bad) = Catalog::parse_lenient(&text).unwrap();
        assert_eq!((ok.len(), bad.len()), (1, 0), "{id}: one bad store field never hides an app");
    }
    // Not a list of strings at all: the entry's shape is wrong, as for any other field.
    let mut e = entry("not-a-list");
    e["keywords"] = json!("notes");
    assert!(Catalog::parse(&json!({"schema": 2, "apps": [e]}).to_string()).is_err());
}

#[test]
fn catalog_store_fields_round_trip_and_an_old_catalog_still_parses() {
    // CATALOG-FIELDS-1: category, description and screenshots are optional; an entry with them survives a write and a read.
    let mut full = entry("full-app");
    full["category"] = json!("Productivity");
    full["description"] = json!("Longer text.\nTwo lines.");
    full["screenshots"] = json!(["shots/one.png", "https://example.org/two.png"]);
    full["somethingNewer"] = json!(true);
    let c = Catalog::parse(&json!({"schema": 2, "apps": [full]}).to_string()).unwrap();
    let a = &c.apps[0];
    assert_eq!(a.category.as_deref(), Some("Productivity"));
    assert_eq!(a.description.as_deref(), Some("Longer text.\nTwo lines."));
    assert_eq!(a.screenshots.as_deref().unwrap(), ["shots/one.png", "https://example.org/two.png"]);
    let again = Catalog::parse(&serde_json::to_string(&c).unwrap()).unwrap();
    assert_eq!(again, c, "round trip");
    // An old catalog (none of the new fields) still parses, and writes back without them.
    let old = Catalog::parse(&json!({"schema": 2, "apps": [entry("old-app")]}).to_string()).unwrap();
    let a = &old.apps[0];
    assert!(a.category.is_none() && a.description.is_none() && a.screenshots.is_none());
    let text = serde_json::to_string(&old).unwrap();
    assert!(!text.contains("category") && !text.contains("screenshots") && !text.contains("description"), "{text}");
}

#[test]
fn feed_v1_refusals() {
    let sha = "a".repeat(64);
    let feed = |sha: &str, url: &str, sig: &str| {
        json!({"version": "1.0.0", "contract": 1, "platforms": {P: {"url": url, "signature": sig, "sha256": sha, "size": 10}}}).to_string()
    };
    assert!(Feed::parse(&feed(&sha, "https://x.org/a.bosapp", "sig")).is_ok());
    assert!(matches!(Feed::parse(&feed("abc", "https://x.org/a", "sig")), Err(FeedError::BadSha256 { .. })));
    assert!(matches!(Feed::parse(&feed(&sha, "http://x.org/a", "sig")), Err(FeedError::InsecureUrl { .. })));
    assert!(matches!(Feed::parse(&feed(&sha, "https://x.org/a", "")), Err(FeedError::EmptySignature { .. })));
    assert!(matches!(Feed::parse(r#"{"version":"1.0.0","contract":1,"platforms":{}}"#), Err(FeedError::NoPlatforms)));
    assert!(matches!(Feed::parse(r#"{"version":"x","contract":1,"platforms":{}}"#), Err(FeedError::BadVersion(_))));
}

#[test]
fn feed_sig_alg_defaults_to_minisign_and_is_not_written_when_absent() {
    // CRYPTO-INV-1: the seam for a later hybrid signature. Old feeds say nothing and mean minisign-ed25519; a feed that
    // says it keeps it through a round trip; a feed without it writes back without it (feeds stay byte-identical).
    let sha = "a".repeat(64);
    let plat = |extra: Value| {
        let mut p = json!({"url": "https://x.org/a.bosapp", "signature": "sig", "sha256": sha, "size": 10});
        if let Value::Object(m) = extra { p.as_object_mut().unwrap().extend(m); }
        json!({"version": "1.0.0", "contract": 1, "platforms": {P: p}}).to_string()
    };
    let old = Feed::parse(&plat(json!({}))).unwrap();
    assert_eq!(old.platforms[P].sig_alg(), battalion_app_api::catalog::DEFAULT_SIG_ALG);
    assert_eq!(old.platforms[P].sig_alg(), "minisign-ed25519");
    assert!(!serde_json::to_string(&old).unwrap().contains("sigAlg"));
    let new = Feed::parse(&plat(json!({"sigAlg": "minisign-ed25519+ml-dsa-65"}))).unwrap();
    assert_eq!(new.platforms[P].sig_alg(), "minisign-ed25519+ml-dsa-65");
    assert_eq!(Feed::parse(&serde_json::to_string(&new).unwrap()).unwrap(), new, "round trip");
}

#[test]
fn schemas_are_valid_json_and_fixture_manifest_loads() {
    for (name, text) in schemas::ALL {
        let v: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(v["$schema"].as_str().unwrap().contains("2020-12"), "{name}");
    }
    let fixture = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/demo-app/app.json")).unwrap();
    Manifest::parse(&fixture, P, CONTRACT).unwrap();
}

#[test]
fn an_app_is_a_library_exec_is_refused_with_a_clear_message() {
    let e = refuse(|v| v["process"][P] = json!({"exec": "bin/example.exe"}));
    assert_eq!(e, ManifestError::ExecRefused(P.into()));
    let text = e.to_string();
    assert!(text.contains("process.windows-x86_64.exec is not allowed") && text.contains("library"), "{text}");
    // Both given: still refused (the OS never starts a program for an app).
    let e = refuse(|v| v["process"][P]["exec"] = json!("bin/example.exe"));
    assert_eq!(e, ManifestError::ExecRefused(P.into()));
    // The library must be the target's kind.
    assert!(matches!(refuse(|v| v["process"][P]["library"] = json!("lib/example.so")), ManifestError::WrongLibraryKind { .. }));
    let mut v = good();
    v["process"] = json!({"macos-aarch64": {"library": "lib/x.dylib"}, "linux-x86_64": {"library": "lib/x.so"}});
    assert!(Manifest::parse(&v.to_string(), "linux-x86_64", CONTRACT).is_ok());
    // A helper program the app runs itself is not the OS's business: cli entries stay allowed.
    let mut v = good();
    v["cli"] = json!([{"name": "tool", "exec": "bin/tool.exe"}]);
    assert!(Manifest::parse(&v.to_string(), P, CONTRACT).is_ok());
}

/// OPEN-WITH-1: `fileTypes` loads, and each malformed entry is refused with its reason.
#[test]
fn file_types_validate() {
    let mut v = good();
    v["fileTypes"] = json!([{"label": "Text", "extensions": ["txt", "md"], "mime": ["text/plain", "text/*"]}, {"label": "Pictures", "mime": ["image/png"]}]);
    let m = Manifest::parse(&v.to_string(), P, CONTRACT).unwrap();
    assert_eq!(m.file_types.len(), 2);
    assert_eq!(m.file_types[0].extensions, vec!["txt", "md"]);
    assert!(Manifest::parse(&good().to_string(), P, CONTRACT).unwrap().file_types.is_empty());
    // A newer field inside an entry is ignored like any unknown field.
    let mut v = good();
    v["fileTypes"] = json!([{"label": "Text", "extensions": ["txt"], "icon": "x.png"}]);
    assert!(Manifest::parse(&v.to_string(), P, CONTRACT).is_ok());
    for bad in [
        json!([{"label": "", "extensions": ["txt"]}]),
        json!([{"label": "Nothing"}]),
        json!([{"label": "Dot", "extensions": [".txt"]}]),
        json!([{"label": "Upper", "extensions": ["TXT"]}]),
        json!([{"label": "Long", "extensions": ["a".repeat(17)]}]),
        json!([{"label": "Mime", "mime": ["text"]}]),
        json!([{"label": "Mime", "mime": ["Text/Plain"]}]),
        json!([{"label": "Mime", "mime": ["*/*"]}]),
    ] {
        assert!(matches!(refuse(|v| v["fileTypes"] = bad.clone()), ManifestError::BadFileType(_)), "{bad}");
    }
}

/// WINDOW-MODEL-1: `ui.window` launch mode, size and chrome. Nothing set = fill (every app before); old {width, height} still loads.
#[test]
fn ui_window_mode_and_options() {
    use battalion_app_api::manifest::LaunchMode;
    let with = |w: Value| -> Result<Manifest, ManifestError> {
        let mut v = good();
        v["ui"] = json!({"entry": "ui/index.html", "window": w});
        Manifest::parse(&v.to_string(), P, CONTRACT)
    };
    let w = with(json!({"width": 1000, "height": 680})).unwrap().ui.unwrap().window.unwrap();
    assert_eq!((w.launch_mode(), w.width, w.height), (LaunchMode::Fill, Some(1000), Some(680)));
    assert_eq!(with(json!({})).unwrap().ui.unwrap().window.unwrap().launch_mode(), LaunchMode::Fill);
    let full = with(json!({"mode": "windowed", "width": 900, "height": 600, "x": 10, "y": 20, "resizable": false, "minWidth": 400, "minHeight": 300, "chrome": {"maximize": false, "popOut": false}, "taskbar": true})).unwrap();
    let w = full.ui.unwrap().window.unwrap();
    assert_eq!(w.launch_mode(), LaunchMode::Windowed);
    assert_eq!((w.resizable, w.min_width, w.chrome.unwrap().maximize, w.chrome.unwrap().minimize), (Some(false), Some(400), Some(false), None));
    assert_eq!(with(json!({"mode": "external"})).unwrap().ui.unwrap().window.unwrap().launch_mode(), LaunchMode::External);
    for bad in [json!({"mode": "fullscreen"}), json!({"width": 0}), json!({"height": 20000}), json!({"width": 500, "minWidth": 600}), json!({"height": 500, "minHeight": 501}), json!({"x": -1})] {
        assert!(matches!(with(bad.clone()), Err(ManifestError::BadWindow(_))), "{bad}");
    }
}

/// OS-WINMODE-1: `ui.window.presentations` / `presentation`. Absent = a plain window (every app before); unknown or unlisted refused.
#[test]
fn ui_window_presentations() {
    use battalion_app_api::presentation::Presentation;
    let with = |w: Value| -> Result<Manifest, ManifestError> {
        let mut v = good();
        v["ui"] = json!({"entry": "ui/index.html", "window": w});
        Manifest::parse(&v.to_string(), P, CONTRACT)
    };
    let none = with(json!({"mode": "windowed"})).unwrap().ui.unwrap().window.unwrap().app_presentations();
    assert!(none.allowed.is_empty() && none.preferred.is_none() && none.allows(Presentation::Window) && !none.allows(Presentation::Modal));
    let w = with(json!({"mode": "windowed", "presentations": ["window", "modal", "sheet"], "presentation": "sheet"})).unwrap().ui.unwrap().window.unwrap().app_presentations();
    assert_eq!((w.allowed.len(), w.preferred), (3, Some(Presentation::Sheet)));
    assert!(with(json!({"presentation": "window"})).is_ok(), "window needs no list");
    for bad in [json!({"presentations": []}), json!({"presentations": ["popup"]}), json!({"presentation": "modal"}), json!({"presentations": ["window"], "presentation": "overlay"}), json!({"presentation": "tv"})] {
        assert!(matches!(with(bad.clone()), Err(ManifestError::BadWindow(_))), "{bad}");
    }
}

/// OS-WINMODE-1: the test app (examples/window-lab, in no catalog) is a valid manifest that allows all five presentations.
#[test]
fn window_lab_manifest_is_valid() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/window-lab/app.json")).unwrap();
    let m = Manifest::parse(&text, P, CONTRACT).unwrap();
    let p = m.ui.unwrap().window.unwrap().app_presentations();
    assert_eq!(p.allowed, battalion_app_api::presentation::ALL.to_vec());
    assert_eq!(p.preferred, Some(battalion_app_api::presentation::Presentation::Window));
}

/// REF-PERM-1 (guard): the `permissions` enum of app.schema.json equals `manifest::PERMISSIONS`, so a manifest the OS
/// accepts also passes a catalog repo's CI. Fails today: the schema lists 5 of the 9 (no `notifications`, `scan.code`,
/// `files.read`, `files.write`). Fix: the rest of REF-PERM-1 (add the 4 names to app.schema.json).
#[test]
fn ref_perm_1_schema_permissions_equal_the_os_list() {
    let v: Value = serde_json::from_str(schemas::APP_JSON).unwrap();
    // SVC-APP-1: `items` is the enum again (CM-A9's parametric pattern is gone); a retired permission is not offered to authors.
    let mut schema: Vec<String> = v["properties"]["permissions"]["items"]["enum"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
    let mut os: Vec<String> = battalion_app_api::manifest::PERMISSIONS.iter().map(|s| s.to_string()).collect();
    schema.sort();
    os.sort();
    assert_eq!(schema, os);
}

/// SVC-APP-1: the OS core names no app. `services.manage` is retired: a manifest that still names it loads (an app installed
/// before keeps working until it updates), it is neither offered nor privileged, and CM-A9's `services.*:<name>` permissions
/// are unknown again.
#[test]
fn svc_app_1_services_permissions_are_retired() {
    use battalion_app_api::manifest::{known_permission, PERMISSIONS, PRIVILEGED_PERMISSIONS, RETIRED_PERMISSIONS};
    assert!(RETIRED_PERMISSIONS.contains(&"services.manage") && known_permission("services.manage"));
    assert!(!PERMISSIONS.contains(&"services.manage") && !PRIVILEGED_PERMISSIONS.contains(&"services.manage"));
    for gone in ["services.connect:starbase", "services.credentials:postgres"] {
        assert!(!known_permission(gone), "{gone}");
    }
    let mut old = good();
    old["permissions"] = json!(["services.manage", "files.user"]);
    assert!(Manifest::parse(&old.to_string(), P, CONTRACT).is_ok(), "an installed Services 0.1.0 still loads");
    assert_eq!(refuse(|v| v["permissions"] = json!(["services.connect:starbase"])), ManifestError::UnknownPermission("services.connect:starbase".into()));
    let v: Value = serde_json::from_str(schemas::APP_JSON).unwrap();
    assert!(!v["properties"]["permissions"].to_string().contains("services"), "the schema offers no services permission");
}

/// OS-BIN-1: `cli` tools: one `exec` for every platform, or `files` per platform (which wins); each entry needs one of them, a
/// name once, and safe paths. The JSON schema says the same.
#[test]
fn os_bin_1_cli_files_per_platform() {
    let mut v = good();
    v["cli"] = json!([{"name": "tool", "exec": "bin/tool", "files": {P: "bin/tool.exe"}}, {"name": "other", "files": {"linux-x86_64": "bin/other"}}]);
    let m = Manifest::parse(&v.to_string(), P, CONTRACT).unwrap();
    assert_eq!(m.cli[0].file_for(P), Some("bin/tool.exe"));
    assert_eq!(m.cli[0].file_for("linux-x86_64"), Some("bin/tool"));
    assert_eq!(m.cli[1].file_for(P), None, "no file for this platform: no such tool here");
    // Linux first: exec is the primary file; an override may name the OS alone
    let mut v = good();
    v["cli"] = json!([{"name": "tee", "exec": "bin/t", "files": {"windows": "bin/t.exe"}}]);
    let m2 = Manifest::parse(&v.to_string(), P, CONTRACT).unwrap();
    assert_eq!((m2.cli[0].file_for(P), m2.cli[0].file_for("linux-aarch64")), (Some("bin/t.exe"), Some("bin/t")));
    assert_eq!(refuse(|v| v["cli"] = json!([{"name": "tool"}])), ManifestError::EmptyExec("cli"));
    assert_eq!(refuse(|v| v["cli"] = json!([{"name": "tool", "exec": "a"}, {"name": "tool", "exec": "b"}])), ManifestError::BadCliName("tool".into()));
    assert!(matches!(refuse(|v| v["cli"] = json!([{"name": "tool", "files": {P: "../x.exe"}}])), ManifestError::UnsafePath { field: "cli.files", .. }));
    // round trip: an exec-only entry writes no files, a files-only entry no exec
    let back: Value = serde_json::to_value(&m.cli[1]).unwrap();
    assert!(back.get("exec").is_none() && back["files"]["linux-x86_64"] == "bin/other");
}

/// OS-BIN-1 (owner's MCP note): a `cli` entry is `kind: cli` (default) or `mcp`; an mcp entry has a transport (stdio, the default)
/// and args; a cli entry may not carry either; an unknown transport or kind is refused.
#[test]
fn os_bin_1_cli_kind_mcp_with_transport_and_args() {
    use battalion_app_api::manifest::CliKind;
    let mut v = good();
    v["cli"] = json!([{"name": "srv", "kind": "mcp", "args": ["--stdio"], "exec": "bin/srv"}, {"name": "tool", "exec": "bin/tool"}]);
    let m = Manifest::parse(&v.to_string(), P, CONTRACT).unwrap();
    assert_eq!((m.cli[0].kind, m.cli[0].mcp_transport(), m.cli[0].args.clone()), (CliKind::Mcp, Some("stdio"), vec!["--stdio".to_string()]));
    assert_eq!((m.cli[1].kind, m.cli[1].mcp_transport()), (CliKind::Cli, None));
    let back = serde_json::to_value(&m.cli[1]).unwrap();
    assert!(back.get("kind").is_none() && back.get("args").is_none(), "a cli entry writes no mcp fields");
    assert!(matches!(refuse(|v| v["cli"] = json!([{"name": "srv", "kind": "mcp", "transport": "http", "exec": "bin/srv"}])), ManifestError::BadCli(_)));
    assert!(matches!(refuse(|v| v["cli"] = json!([{"name": "tool", "args": ["x"], "exec": "bin/tool"}])), ManifestError::BadCli(_)));
    assert!(matches!(refuse(|v| v["cli"] = json!([{"name": "tool", "kind": "daemon", "exec": "bin/tool"}])), ManifestError::NotJson(_)));
}

/// The schema says what the manifest check says about a process part: it names a `library`, and `exec` is refused.
#[test]
fn schema_process_part_needs_library_and_refuses_exec() {
    let v: Value = serde_json::from_str(schemas::APP_JSON).unwrap();
    let part = &v["properties"]["process"]["additionalProperties"];
    assert_eq!(part["required"], json!(["library"]));
    assert_eq!(part["properties"]["library"]["type"], "string");
    assert_eq!(part["properties"]["exec"], json!(false));
}

/// OS-ENV-1: `exports.env`: names scoped to the app, never one the OS sets, values inside the app's data folder.
#[test]
fn os_env_1_exports_env_scoped_reserved_and_safe() {
    let mut v = good();
    v["id"] = json!("my-app");
    v["exports"] = json!({"env": {"BOS_MY_APP_HOME": ".", "BOS_MY_APP_CACHE": "cache/x"}});
    let m = Manifest::parse(&v.to_string(), P, CONTRACT).unwrap();
    assert_eq!(m.exports.env.get("BOS_MY_APP_HOME").map(String::as_str), Some("."));
    assert!(Manifest::parse(&good().to_string(), P, CONTRACT).unwrap().exports.is_empty(), "optional");
    assert_eq!(battalion_app_api::manifest::export_env_prefix("my-app"), "BOS_MY_APP_");
    let bad = |name: &str, value: &str| {
        let mut v = good();
        v["exports"] = json!({"env": {name: value}});
        matches!(Manifest::parse(&v.to_string(), P, CONTRACT), Err(ManifestError::BadExport(_)))
    };
    // Reserved: what the OS sets itself, even when it would fit the prefix of an app called `app` or `os`.
    for name in ["PATH", "Path", "BOS_PATH", "BOS_APP_DATA", "BATTALION_HOME", "XDG_CONFIG_HOME", "BOS_OS_X"] {
        assert!(bad(name, "."), "{name} is reserved");
    }
    for id in ["app", "os"] {
        let mut v = good();
        v["id"] = json!(id);
        v["exports"] = json!({"env": {format!("BOS_{}_DATA", id.to_uppercase()): "."}});
        assert!(matches!(Manifest::parse(&v.to_string(), P, CONTRACT), Err(ManifestError::BadExport(_))), "{id}");
    }
    // Not the app's own prefix, the bare prefix, lower case.
    for name in ["BOS_OTHER_HOME", "BOS_EXAMPLE_", "BOS_EXAMPLE", "bos_example_home", "BOS_EXAMPLE_a", "HOME"] {
        assert!(bad(name, "."), "{name} is not example's");
    }
    // A value that leaves the data folder.
    for value in ["", "..", "../x", "/abs", "C:/x", "a//b"] {
        assert!(bad("BOS_EXAMPLE_HOME", value), "{value:?}");
    }
    assert!(!bad("BOS_EXAMPLE_HOME", "a/b"));
    assert!(ManifestError::BadExport("x".into()).to_string().starts_with("exports.env"));
}

#[test]
fn os_env_1_schema_knows_exports() {
    let s: Value = serde_json::from_str(schemas::APP_JSON).unwrap();
    assert!(s["properties"]["exports"]["properties"]["env"].is_object());
}
