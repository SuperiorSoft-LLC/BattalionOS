// SPDX-License-Identifier: MPL-2.0
//! BOS-SDK-LIGHT-1: the Rust packer (`armory::pack`, the `bos-pack` command) against the Node one. The same app
//! (`fixtures/page-app`) packed by both gives the same files: the same zip entries (names, order, deflate, crc, size, time),
//! the same feed and catalog entry but for the key and the signature, the same signature shape. A Rust package installs
//! through the Armory's catalog path and its "Package file" path.

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pack::{pack, PackOptions};
use battalion_host::armory::{Armory, FolderOptions, Settings, Signing};
use battalion_host::state::Current;
use battalion_host::supervisor::{platform_key, Settings as SupSettings};
use battalion_host::Paths;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod common;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn node_out() -> PathBuf {
    repo().join("fixtures/template-package")
}
fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("bos-pack-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn json(p: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}
fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

/// The fixture's Node package's time and base url, so the two can be compared field by field.
fn rust_pack(out: &Path, key: &DeviceKey) -> battalion_host::armory::pack::Packed {
    let feed = json(&node_out().join("feed.json"));
    let sig = feed["platforms"]["windows-x86_64"]["signature"].as_str().unwrap();
    let ts: u64 = sig.split("timestamp:").nth(1).unwrap().split('\t').next().unwrap().parse().unwrap();
    let mut o = PackOptions::new(repo().join("fixtures/page-app"), out);
    o.base_url = Some("https://example.invalid/page-app".into());
    o.now_ms = ts * 1000;
    pack(&o, key).unwrap()
}

struct Entry {
    name: String,
    method: String,
    crc: u32,
    size: u64,
    time: Option<(u16, u8, u8, u8, u8, u8)>,
    data: Vec<u8>,
}
fn entries(p: &Path) -> Vec<Entry> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(p).unwrap()).unwrap();
    (0..z.len())
        .map(|i| {
            let mut e = z.by_index(i).unwrap();
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut e, &mut data).unwrap();
            Entry {
                name: e.name().unwrap().into_owned(),
                method: format!("{:?}", e.compression()),
                crc: e.crc32(),
                size: e.size(),
                time: e.last_modified().map(|t| (t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second())),
                data,
            }
        })
        .collect()
}

#[test]
fn the_rust_package_matches_the_node_package() {
    let out = tmp("match");
    let key = DeviceKey::generate().unwrap();
    let p = rust_pack(&out, &key);
    // The same files.
    let names = |d: &Path| {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != "README.md").collect();
        v.sort();
        v
    };
    assert_eq!(names(&out), names(&node_out()));
    assert_eq!(p.packages.len(), 3);
    // The same zip entries, in the same order, the same content, method, crc, size and time.
    for plat in ["windows-x86_64", "android-aarch64", "linux-x86_64"] {
        let f = format!("page-app-1.0.0-{plat}.bosapp");
        let (r, n) = (entries(&out.join(&f)), entries(&node_out().join(&f)));
        assert_eq!(r.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), n.iter().map(|e| e.name.as_str()).collect::<Vec<_>>());
        for (a, b) in r.iter().zip(&n) {
            assert_eq!((&a.method, a.crc, a.size, a.time, &a.data), (&b.method, b.crc, b.size, b.time, &b.data), "{}", a.name);
        }
        // The same signature shape: untrusted comment, ED + key id, trusted comment with timestamp, file and hashed.
        let (rs, ns) = (std::fs::read_to_string(out.join(format!("{f}.minisig"))).unwrap(), std::fs::read_to_string(node_out().join(format!("{f}.minisig"))).unwrap());
        let (rl, nl): (Vec<&str>, Vec<&str>) = (rs.lines().collect(), ns.lines().collect());
        assert_eq!((rl.len(), rl[0], rl[2]), (nl.len(), nl[0], nl[2]));
        use base64::Engine;
        let alg = |l: &str| base64::engine::general_purpose::STANDARD.decode(l).unwrap()[..2].to_vec();
        assert_eq!((alg(rl[1]), alg(nl[1])), (b"ED".to_vec(), b"ED".to_vec()), "prehashed ED signatures");
        let pk = minisign_verify::PublicKey::from_base64(&p.public_key).unwrap();
        pk.verify(&std::fs::read(out.join(&f)).unwrap(), &minisign_verify::Signature::decode(&rs).unwrap(), false).unwrap();
    }
    // The same feed and catalog entry, key and signature aside.
    let (mut rf, mut nf) = (json(&out.join("feed.json")), json(&node_out().join("feed.json")));
    for f in [&mut rf, &mut nf] {
        for (_, v) in f["platforms"].as_object_mut().unwrap() {
            for k in ["signature", "sha256", "size"] {
                v.as_object_mut().unwrap().remove(k);
            }
        }
    }
    assert_eq!(rf, nf);
    let (mut re, mut ne) = (json(&out.join("catalog-entry.json")), json(&node_out().join("catalog-entry.json")));
    assert_eq!(re["publicKey"].as_str().unwrap(), p.public_key);
    assert_eq!(std::fs::read_to_string(out.join("public.key")).unwrap().trim(), p.public_key);
    re.as_object_mut().unwrap().remove("publicKey");
    ne.as_object_mut().unwrap().remove("publicKey");
    assert_eq!(re, ne);
    let _ = std::fs::remove_dir_all(out);
}

fn armory(paths: &Paths) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    Armory::with_parts(paths.clone(), sup, "1.0.0", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
}

#[test]
fn a_rust_package_installs_through_the_catalog_path() {
    let root = tmp("catalog");
    let paths = Paths::new(root.join("home"));
    paths.ensure().unwrap();
    let dir = paths.root().join("local-repos").join("rust");
    let app = dir.join("apps").join("page-app");
    let key = DeviceKey::generate().unwrap();
    let mut o = PackOptions::new(repo().join("fixtures/page-app"), &app);
    o.base_url = Some(file_url(&app));
    let p = pack(&o, &key).unwrap();
    // A local repo is read only with the device's key in place: here the author key stands for it.
    std::fs::create_dir_all(paths.root().join("keys")).unwrap();
    std::fs::write(paths.root().join("keys/local-repo.pub"), format!("untrusted comment: test\n{}\n", p.public_key)).unwrap();
    std::fs::write(dir.join("repo.json"), r#"{"schema":1,"name":"Rust"}"#).unwrap();
    std::fs::copy(app.join("feed.json"), app.join("stable.json")).unwrap();
    let mut entry = json(&app.join("catalog-entry.json"));
    entry["channels"]["stable"] = file_url(&app.join("stable.json")).into();
    std::fs::write(dir.join("catalog.json"), serde_json::json!({"schema": 2, "apps": [entry]}).to_string()).unwrap();
    armory(&paths).install("page-app", "stable").unwrap();
    assert_eq!(Current::load(&paths.current_json("page-app").unwrap()).unwrap().unwrap().version, "1.0.0");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn bos_catalog_tools_1_a_catalog_entry_says_tool_only_and_its_tools_before_an_install() {
    let root = tmp("tools");
    let paths = Paths::new(root.join("home"));
    paths.ensure().unwrap();
    let src = root.join("src");
    std::fs::create_dir_all(src.join("bin")).unwrap();
    std::fs::write(src.join("bin/run"), "#!/bin/sh
echo run
").unwrap();
    let here = battalion_host::supervisor::platform_key();
    // `elsewhere` has a file for another platform only, so this device's entry does not name it.
    let manifest = serde_json::json!({"manifest":1,"id":"kit","name":"Kit","version":"1.0.0","contract":{"min":1,"max":1},
        "cli":[{"name":"kit-run","exec":"bin/run"},{"name":"kit-server","exec":"bin/run","kind":"mcp"},{"name":"elsewhere","files":{"macos":"bin/run"}}]});
    std::fs::write(src.join("app.json"), manifest.to_string()).unwrap();
    let dir = paths.root().join("local-repos").join("tools");
    let app = dir.join("apps").join("kit");
    let mut o = PackOptions::new(&src, &app);
    o.base_url = Some(file_url(&app));
    o.platforms = vec![here.clone()];
    let p = pack(&o, &DeviceKey::generate().unwrap()).unwrap();
    std::fs::create_dir_all(paths.root().join("keys")).unwrap();
    std::fs::write(paths.root().join("keys/local-repo.pub"), format!("untrusted comment: test
{}
", p.public_key)).unwrap();
    std::fs::write(dir.join("repo.json"), r#"{"schema":1,"name":"Tools"}"#).unwrap();
    let mut entry = json(&app.join("catalog-entry.json"));
    entry["channels"]["stable"] = file_url(&app.join("feed.json")).into();
    std::fs::write(dir.join("catalog.json"), serde_json::json!({"schema": 2, "apps": [entry]}).to_string()).unwrap();

    let a = armory(&paths);
    let listed = a.catalog().unwrap();
    let mut e = listed.apps.iter().find(|e| e.app.id == "kit").unwrap().clone();
    assert!(a.installed().unwrap().is_empty(), "nothing is installed");
    let named = |o: &battalion_host::armory::Offer| o.cli.as_ref().map(|c| c.iter().map(|t| (t.name.clone(), t.kind.clone())).collect::<Vec<_>>());
    let want = Some(vec![("kit-run".to_string(), "cli".to_string()), ("kit-server".to_string(), "mcp".to_string())]);
    let offer = a.offer(&e, "stable");
    assert_eq!((offer.tool_only, named(&offer)), (Some(true), want.clone()), "local repo");
    // A remote source's entry reads the same feed fields.
    (e.from_local_repo, e.source) = (false, "https://x.example/catalog.json".into());
    let offer = a.offer(&e, "stable");
    assert_eq!((offer.tool_only, named(&offer)), (Some(true), want), "remote source");

    // A bad name or an unknown kind never reaches a page; a feed that says nothing stays unsaid.
    let mut feed = json(&app.join("feed.json"));
    feed["platforms"][&here]["cli"] = serde_json::json!([{"name":"../x","kind":"cli"},{"name":"ok","kind":"other"}]);
    std::fs::write(app.join("feed.json"), feed.to_string()).unwrap();
    assert_eq!(named(&a.offer(&e, "stable")), Some(vec![]));
    let plat = feed["platforms"][&here].as_object_mut().unwrap();
    plat.remove("cli");
    plat.remove("toolOnly");
    std::fs::write(app.join("feed.json"), feed.to_string()).unwrap();
    let offer = a.offer(&e, "stable");
    assert_eq!((offer.version.as_deref(), offer.tool_only, offer.cli), (Some("1.0.0"), None, None));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_rust_package_installs_as_a_package_file_and_a_changed_one_is_refused() {
    let root = tmp("file");
    let paths = Paths::new(root.join("home"));
    paths.ensure().unwrap();
    let out = root.join("out");
    let p = pack(&PackOptions::new(repo().join("fixtures/page-app"), &out), &DeviceKey::generate().unwrap()).unwrap();
    let file = p.packages.iter().find(|f| f.to_string_lossy().contains(&platform_key())).unwrap().clone();
    let a = armory(&paths);
    // Its own key only: asks first, then installs (what Armory > Package file does with a throwaway-key package).
    assert!(a.install_from_path(&file, &FolderOptions::default()).is_err());
    let got = a.install_from_path(&file, &FolderOptions { allow_unsigned: true, ..Default::default() }).unwrap();
    assert_eq!((got.id.as_str(), got.version.as_str(), got.signing), ("page-app", "1.0.0", Signing::OwnKey));
    // One changed byte: the signature beside it refuses the package.
    let mut bytes = std::fs::read(&file).unwrap();
    let n = bytes.len() / 2;
    bytes[n] ^= 1;
    std::fs::write(&file, bytes).unwrap();
    let e = armory(&paths).install_from_path(&file, &FolderOptions { allow_unsigned: true, replace_catalog: true }).unwrap_err();
    assert!(e.to_string().to_lowercase().contains("signature"), "{e}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_packer_refuses_what_the_armory_would_refuse() {
    let root = tmp("refuse");
    let key = DeviceKey::generate().unwrap();
    let app = root.join("app");
    std::fs::create_dir_all(&app).unwrap();
    // No app.json.
    assert!(pack(&PackOptions::new(&app, root.join("o1")), &key).is_err());
    // A manifest the OS refuses (bad id).
    std::fs::write(app.join("app.json"), r#"{"manifest":1,"id":"Bad_Id","name":"x","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"index.html"}}"#).unwrap();
    std::fs::write(app.join("index.html"), "<p>hi</p>").unwrap();
    assert!(pack(&PackOptions::new(&app, root.join("o2")), &key).unwrap_err().to_string().contains("app.json"));
    // ui.entry missing.
    std::fs::write(app.join("app.json"), r#"{"manifest":1,"id":"ok-app","name":"x","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"}}"#).unwrap();
    assert!(pack(&PackOptions::new(&app, root.join("o3")), &key).unwrap_err().to_string().contains("ui.entry"));
    // Native code in an android package.
    std::fs::write(app.join("app.json"), r#"{"manifest":1,"id":"ok-app","name":"x","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"index.html"}}"#).unwrap();
    std::fs::write(app.join("lib.dll"), b"MZ\x90\x00").unwrap();
    assert!(pack(&PackOptions::new(&app, root.join("o4")), &key).unwrap_err().to_string().contains("native code"));
    let mut o = PackOptions::new(&app, app.join("out"));
    o.platforms = vec!["windows-x86_64".into()];
    // The out folder inside the app is left out of the package, so a second pack does not pack the first.
    pack(&o, &key).unwrap();
    let p = pack(&o, &key).unwrap();
    let names: Vec<String> = entries(&p.packages[0]).into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["app.json", "index.html", "lib.dll"]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_author_key_file_signs_and_a_password_key_is_refused() {
    let k = DeviceKey::generate().unwrap();
    let again = DeviceKey::parse_secret(&k.secret_box("test"), "the key").unwrap();
    assert_eq!(k.public_line(), again.public_line());
    // A minisign box whose kdf is scrypt (`Sc`): a key with a password.
    let text = k.secret_box("test");
    let line = text.lines().nth(1).unwrap();
    use base64::Engine;
    let mut b = base64::engine::general_purpose::STANDARD.decode(line).unwrap();
    b[2..4].copy_from_slice(b"Sc");
    let pw = format!("untrusted comment: x\n{}\n", base64::engine::general_purpose::STANDARD.encode(b));
    assert!(DeviceKey::parse_secret(&pw, "the key").err().unwrap().to_string().contains("password"));
}

// CORE-OUT-1: the APPS-SUBMIT-1 tests of `bos-pack submit` moved with the code into src/bin/submit/entry.rs
// (`cargo test -p battalion-host --bin bos-pack`).

#[test]
fn app_json_store_fields_reach_the_catalog_entry_and_screenshots_are_served_beside_the_feed() {
    // CATALOG-FIELDS-1: category, description and screenshots come from app.json when it has them.
    let root = tmp("store");
    let app = root.join("app");
    copy_dir(&repo().join("fixtures/page-app"), &app);
    std::fs::create_dir_all(app.join("shots")).unwrap();
    std::fs::write(app.join("shots/one.png"), [137u8, 80, 78, 71]).unwrap();
    let mut m = json(&app.join("app.json"));
    m["category"] = "Productivity".into();
    m["description"] = "Longer text.".into();
    m["screenshots"] = serde_json::json!(["shots/one.png", "https://x.example/two.png"]);
    std::fs::write(app.join("app.json"), m.to_string()).unwrap();
    let out = root.join("out");
    let mut o = PackOptions::new(&app, &out);
    o.base_url = Some("https://example.invalid/r/".into());
    pack(&o, &DeviceKey::generate().unwrap()).unwrap();
    let e = json(&out.join("catalog-entry.json"));
    assert_eq!((e["category"].as_str(), e["description"].as_str()), (Some("Productivity"), Some("Longer text.")));
    assert_eq!(e["screenshots"], serde_json::json!(["https://example.invalid/r/shots/one.png", "https://x.example/two.png"]));
    assert_eq!(std::fs::read(out.join("shots/one.png")).unwrap(), [137u8, 80, 78, 71], "the file is served beside the feed");
    // A screenshot that is not an image file of the folder is refused, never written.
    m["screenshots"] = serde_json::json!(["../outside.png"]);
    std::fs::write(app.join("app.json"), m.to_string()).unwrap();
    assert!(pack(&o, &DeviceKey::generate().unwrap()).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn os_catalog_meta_1_app_json_keywords_and_docs_reach_the_catalog_entry_and_bad_ones_are_refused() {
    let root = tmp("meta");
    let app = root.join("app");
    copy_dir(&repo().join("fixtures/page-app"), &app);
    let out = root.join("out");
    let mut o = PackOptions::new(&app, &out);
    o.base_url = Some("https://example.invalid/r/".into());
    // Without them (an app.json as before): the entry has neither.
    pack(&o, &DeviceKey::generate().unwrap()).unwrap();
    let e = json(&out.join("catalog-entry.json"));
    assert!(e.get("keywords").is_none() && e.get("docs").is_none(), "{e}");
    let mut m = json(&app.join("app.json"));
    m["keywords"] = serde_json::json!(["notes", "markdown"]);
    m["docs"] = "https://docs.example.invalid/app".into();
    std::fs::write(app.join("app.json"), m.to_string()).unwrap();
    pack(&o, &DeviceKey::generate().unwrap()).unwrap();
    let e = json(&out.join("catalog-entry.json"));
    assert_eq!(e["keywords"], serde_json::json!(["notes", "markdown"]));
    assert_eq!(e["docs"], "https://docs.example.invalid/app");
    // What the catalog's writer rule refuses is never packed.
    for (k, v) in [("docs", serde_json::json!("http://docs.example.invalid/app")), ("docs", serde_json::json!(7)), ("keywords", serde_json::json!(["x".repeat(41)])), ("keywords", serde_json::json!("notes"))] {
        let mut bad = m.clone();
        bad[k] = v.clone();
        std::fs::write(app.join("app.json"), bad.to_string()).unwrap();
        assert!(pack(&o, &DeviceKey::generate().unwrap()).is_err(), "{k} = {v}");
    }
    let _ = std::fs::remove_dir_all(root);
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() { copy_dir(&p, &to.join(e.file_name())) } else { std::fs::copy(&p, to.join(e.file_name())).unwrap(); }
    }
}
// ---- PQ-SIG-1: the dual signature on the app-package path. Every key is a throwaway made here (never a real key). -----

/// A fresh ML-DSA-65 key from a random seed, its public key (base64), and a signer of `signaturePq` (over BLAKE2b-512).
fn pq_key() -> ml_dsa::SigningKey<ml_dsa::MlDsa65> {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).unwrap();
    ml_dsa::SigningKey::from_seed(&seed.into())
}
fn b64e(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}
fn pq_sign(sk: &ml_dsa::SigningKey<ml_dsa::MlDsa65>, file: &Path) -> String {
    use blake2::Digest;
    let digest = blake2::Blake2b512::digest(std::fs::read(file).unwrap());
    b64e(sk.expanded_key().sign_deterministic(&digest, battalion_app_api::catalog::PQ_CONTEXT).unwrap().encode().as_slice())
}

#[test]
fn a_hybrid_signed_package_installs_pins_the_pq_key_and_then_an_ed25519_only_package_is_refused() {
    use battalion_app_api::catalog::{KeyIntro, PQ_ALG, SIG_ALG_HYBRID};
    use battalion_host::armory::sig::{pq_pin, PQ_PINS_FILE};
    let root = tmp("pq");
    let paths = Paths::new(root.join("home"));
    paths.ensure().unwrap();
    let dir = paths.root().join("local-repos").join("rust");
    let app = dir.join("apps").join("page-app");
    let key = DeviceKey::generate().unwrap();
    let mut o = PackOptions::new(repo().join("fixtures/page-app"), &app);
    o.base_url = Some(file_url(&app));
    let p = pack(&o, &key).unwrap();
    // bos-pack writes no PQ field yet (nothing signs with ML-DSA until PQ-SIG-2): feeds stay as they were.
    let feed_text = std::fs::read_to_string(app.join("feed.json")).unwrap();
    assert!(!feed_text.contains("sigAlg") && !feed_text.contains("signaturePq"), "{feed_text}");
    assert!(!std::fs::read_to_string(app.join("catalog-entry.json")).unwrap().contains("publicKeyPq"));

    // What PQ-SIG-2's CI will add: the record (signed by the Ed25519 key) and a second signature per package.
    let pq = pq_key();
    let pq_pub = b64e(pq.expanded_key().verifying_key().encode().as_slice());
    let intro = KeyIntro { alg: PQ_ALG.into(), key: pq_pub.clone(), version: 1, signature: key.sign(&KeyIntro::message(PQ_ALG, &pq_pub, 1, &p.public_key), "pq key introduction") };
    let mut feed = json(&app.join("feed.json"));
    for (plat, v) in feed["platforms"].as_object_mut().unwrap() {
        let file = app.join(format!("page-app-1.0.0-{plat}.bosapp"));
        v["sigAlg"] = SIG_ALG_HYBRID.into();
        v["signaturePq"] = pq_sign(&pq, &file).into();
    }
    std::fs::write(app.join("stable.json"), feed.to_string()).unwrap();
    std::fs::create_dir_all(paths.root().join("keys")).unwrap();
    std::fs::write(paths.root().join("keys/local-repo.pub"), format!("untrusted comment: test\n{}\n", p.public_key)).unwrap();
    std::fs::write(dir.join("repo.json"), r#"{"schema":1,"name":"Rust"}"#).unwrap();
    let mut entry = json(&app.join("catalog-entry.json"));
    entry["channels"]["stable"] = file_url(&app.join("stable.json")).into();
    entry["publicKeyPq"] = serde_json::to_value(&intro).unwrap();
    std::fs::write(dir.join("catalog.json"), serde_json::json!({"schema": 2, "apps": [entry]}).to_string()).unwrap();

    armory(&paths).install("page-app", "stable").unwrap();
    assert_eq!(Current::load(&paths.current_json("page-app").unwrap()).unwrap().unwrap().version, "1.0.0");
    assert!(paths.root().join(PQ_PINS_FILE).is_file());
    assert_eq!(pq_pin(&paths, &p.public_key).unwrap().map(|x| x.key), Some(pq_pub), "the introduced key is pinned");

    // The same publisher's package as a package file carries the minisign signature only: refused as a downgrade.
    let file = p.packages.iter().find(|f| f.to_string_lossy().contains(&platform_key())).unwrap().clone();
    let e = armory(&paths).install_from_path(&file, &FolderOptions { allow_unsigned: true, replace_catalog: true }).unwrap_err();
    assert!(e.to_string().contains("downgrade refused"), "{e}");
    let _ = std::fs::remove_dir_all(root);
}

/// A tool-only package with Windows files only, packed for the default platforms: the refusal says which option to pass.
#[test]
fn a_windows_only_tool_on_the_default_platforms_says_what_to_pass() {
    let app = tmp("winonly");
    std::fs::write(app.join("tool.exe"), "x").unwrap();
    std::fs::write(app.join("app.json"), r#"{"manifest":1,"id":"win-tool","name":"t","version":"0.0.1","contract":{"min":1,"max":1},"cli":[{"name":"tool","files":{"windows-x86_64":"tool.exe"}}]}"#).unwrap();
    let e = pack(&PackOptions::new(&app, tmp("winonly-out")), &DeviceKey::generate().unwrap()).unwrap_err().to_string();
    assert!(e.contains("android-aarch64") && e.contains("--platforms windows-x86_64"), "{e}");
}

#[test]
fn bos_pack_platforms_1_the_command_refuses_a_platform_name_no_os_has() {
    let root = tmp("platnames");
    let run = |platforms: &str, out: &Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_bos-pack")).arg(repo().join("fixtures/page-app")).arg("--out").arg(out).args(["--platforms", platforms]).output().unwrap()
    };
    let valid = ["windows-x86_64", "linux-x86_64", "linux-aarch64", "macos-x86_64", "macos-aarch64", "android-aarch64"];
    // One typo among good names refuses the whole pack: nothing is written, and the error lists the good names.
    let bad = root.join("bad");
    let o = run("windows-x86_64,linux-x86-64", &bad);
    let e = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{e}");
    assert!(e.contains("unknown platform linux-x86-64;") && valid.iter().all(|p| e.contains(p)), "{e}");
    assert!(!bad.exists());
    // Every listed name packs.
    let good = root.join("good");
    let o = run(&valid.join(","), &good);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let feed = json(&good.join("feed.json"));
    assert!(valid.iter().all(|p| feed["platforms"][*p].is_object()), "{feed}");
    let _ = std::fs::remove_dir_all(root);
}
