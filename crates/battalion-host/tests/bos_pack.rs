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
    assert_eq!(p.packages.len(), 2);
    // The same zip entries, in the same order, the same content, method, crc, size and time.
    for plat in ["windows-x86_64", "android-aarch64"] {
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

/// APPS-SUBMIT-1: `bos-pack submit` reads what `bos-pack` wrote, builds the catalog entry, and checks every package the way
/// the Armory does; a changed package and a privileged permission are refused.
mod submit {
    use super::*;
    use battalion_host::armory::submit::{merge_entry, prepare, SubmitOptions};

    fn sample(dir: &Path, perms: &str) -> PathBuf {
        let app = dir.join("app");
        std::fs::create_dir_all(app.join("ui")).unwrap();
        std::fs::write(app.join("ui/index.html"), "<!doctype html><title>Sample</title>").unwrap();
        std::fs::write(app.join("icon.png"), [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(
            app.join("app.json"),
            format!(r#"{{"manifest":1,"id":"sample-app","name":"Sample","version":"0.2.0","publisher":"Someone","license":"MIT","icon":"icon.png",
                "contract":{{"min":1,"max":1}},"ui":{{"entry":"ui/index.html"}},"permissions":[{perms}]}}"#),
        )
        .unwrap();
        app
    }

    fn packed(name: &str, perms: &str) -> (PathBuf, PathBuf) {
        let d = tmp(name);
        let app = sample(&d, perms);
        let mut o = PackOptions::new(&app, d.join("out"));
        o.base_url = Some("https://github.com/someone/sample-app/releases/download/bos-stable/".into());
        o.platforms = vec!["windows-x86_64".into()];
        pack(&o, &DeviceKey::generate().unwrap()).unwrap();
        (app, d.join("out"))
    }

    #[test]
    fn the_entry_comes_from_app_json_the_feed_and_the_key() {
        let (app, out) = packed("submit-ok", r#""network""#);
        let mut o = SubmitOptions::new(&app);
        o.release_dir = Some(out.clone());
        o.summary = Some("A sample.".into());
        let s = prepare(&o).unwrap();
        let e = &s.entry;
        assert_eq!((e.id.as_str(), e.name.as_str(), s.version.as_str()), ("sample-app", "Sample", "0.2.0"));
        assert_eq!(e.public_key, std::fs::read_to_string(out.join("public.key")).unwrap().trim());
        assert_eq!(e.channels["stable"], "https://github.com/someone/sample-app/releases/download/bos-stable/feed.json");
        assert_eq!(e.permissions, ["network"]);
        assert_eq!(e.platforms, ["windows-x86_64"]);
        assert!(e.icon.as_deref().unwrap().starts_with("data:image/png;base64,"));
        assert!(s.passed.iter().any(|(c, _)| c == "windows-x86_64: package"), "{:?}", s.passed);
        let (cat, _) = merge_entry("{\"schema\":2,\"apps\":[]}", e).unwrap();
        assert_eq!(battalion_app_api::Catalog::parse(&cat).unwrap().apps[0].public_key, e.public_key);
    }

    #[test]
    fn a_changed_package_is_refused() {
        let (app, out) = packed("submit-tamper", "");
        let pkg = out.join("sample-app-0.2.0-windows-x86_64.bosapp");
        let mut b = std::fs::read(&pkg).unwrap();
        let n = b.len();
        b[n / 2] ^= 1;
        std::fs::write(&pkg, b).unwrap();
        let mut o = SubmitOptions::new(&app);
        o.release_dir = Some(out);
        let e = prepare(&o).unwrap_err().to_string();
        assert!(e.contains("sha256"), "{e}");
    }

    #[test]
    fn another_key_is_refused() {
        let (app, out) = packed("submit-key", "");
        let mut o = SubmitOptions::new(&app);
        o.release_dir = Some(out);
        o.public_key = Some(DeviceKey::generate().unwrap().public_line());
        let e = prepare(&o).unwrap_err().to_string();
        assert!(e.contains("--public-key"), "{e}");
    }

    #[test]
    fn a_privileged_permission_is_refused() {
        let (app, out) = packed("submit-priv", r#""armory.manage""#);
        let mut o = SubmitOptions::new(&app);
        o.release_dir = Some(out);
        let e = prepare(&o).unwrap_err().to_string();
        assert!(e.contains("privileged"), "{e}");
    }
}
