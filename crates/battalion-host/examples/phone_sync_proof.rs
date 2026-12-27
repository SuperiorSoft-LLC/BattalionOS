// SPDX-License-Identifier: MPL-2.0
//! PHONE-SYNC-LIVE-1 proof helper: a sandboxed PC for the phone's collection sync. The REAL share server (`armory::pcrepo`)
//! over a temp home (never the owner's): its "My apps" offers one app package (`--bosapp`, e.g. Calendar packed for
//! android-aarch64, re-signed here with this PC's throwaway device key), the PC side declares that app's synced collection
//! (`--app`, `--slug`, `--title`) and holds two records in `Collections/<slug>`. The OS log is the home's, so the
//! `pcrepo: GET /v1/hello from device ... (<client>)` lines show what the phone called and which build it named.
//!
//! ```text
//! cargo run -p battalion-host --example phone_sync_proof -- --port 18997 --root <dir> --bosapp <file> [--allow]
//! ```
//! Prints the pairing payload. Every second it prints what changed: the paired devices (with their client string), the
//! collection prompts (answered Allow at once with `--allow`, as the person would on the PC) and the consents.

use battalion_app_api::manifest::CollectionAccess;
use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcrepo::{PcRepo, Settings};
use battalion_host::collections::Collection;
use battalion_host::Paths;
use std::collections::BTreeMap;
use std::sync::Arc;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = arg(&args, "--port").and_then(|p| p.parse().ok()).unwrap_or(18997);
    let root = arg(&args, "--root").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join(format!("bos-phone-sync-proof-{}", std::process::id())));
    let bosapp = std::path::PathBuf::from(arg(&args, "--bosapp").expect("--bosapp <file>"));
    let app = arg(&args, "--app").unwrap_or_else(|| "battalion-calendar".into());
    let name = arg(&args, "--name").unwrap_or_else(|| "Calendar".into());
    let version = arg(&args, "--version").unwrap_or_else(|| "0.4.2".into());
    let slug = arg(&args, "--slug").unwrap_or_else(|| "events".into());
    let title = arg(&args, "--title").unwrap_or_else(|| "Calendar events".into());
    let allow = args.iter().any(|a| a == "--allow");

    let home = root.join("pc");
    let paths = Paths::new(&home);
    paths.ensure().unwrap();
    let files = root.join("pc-files");
    std::fs::write(paths.os_json(), serde_json::json!({"fs": {"root": files}}).to_string()).unwrap();
    let log = battalion_host::oslog::init(&paths).expect("os log");
    let key = DeviceKey::load_or_create(&paths).expect("device key");

    // "My apps": the one package, signed by this PC's key, as a local repo of the PC.
    let my = home.join("local-repos").join("my-apps");
    let dir = my.join("apps").join(&app);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(my.join("repo.json"), r#"{"schema":1,"name":"My apps"}"#).unwrap();
    let package = std::fs::read(&bosapp).expect("the package");
    let file = format!("{app}-{version}-android-aarch64.bosapp");
    std::fs::write(dir.join(&file), &package).unwrap();
    let sig = key.sign(&package, &format!("file:{file}"));
    std::fs::write(dir.join(format!("{file}.minisig")), &sig).unwrap();
    let sha = {
        use sha2::Digest;
        format!("{:x}", sha2::Sha256::digest(&package))
    };
    // The feed's compat fields, as the real feed of that version has them (`--feed-extra '{"engines":{...}}'`); default 0.4.2's.
    let extra: serde_json::Value = arg(&args, "--feed-extra").map(|t| serde_json::from_str(&t).expect("--feed-extra is JSON")).unwrap_or_else(|| serde_json::json!({"requires": [{"api": "bos.collections", "version": "1.0.0"}]}));
    let mut feed = serde_json::json!({"version": version, "contract": 1, "platforms": {"android-aarch64": {"url": file, "signature": sig, "size": package.len(), "sha256": sha}}});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        feed[k] = v;
    }
    std::fs::write(dir.join("stable.json"), feed.to_string()).unwrap();
    let catalog = serde_json::json!({"schema": 2, "apps": [{"id": app, "name": name, "publicKey": key.public_line(), "contract": {"min": 1, "max": 1}, "channels": {"stable": format!("apps/{app}/stable.json")}, "platforms": ["android-aarch64"]}]});
    std::fs::write(my.join("catalog.json"), catalog.to_string()).unwrap();

    // The PC's side of the collection: the app declares it (sync wanted), two records are there.
    let records = files.join("Collections").join(&slug).join("records");
    std::fs::create_dir_all(&records).unwrap();
    for (id, t, start) in [("pc-e1", "Dentist (from the PC)", "2026-12-11T09:00"), ("pc-e2", "Standup (from the PC)", "2026-12-12T10:00")] {
        std::fs::write(records.join(format!("{id}.json")), serde_json::json!({"id": id, "title": t, "start": start, "end": start}).to_string()).unwrap();
    }
    if let Some(def) = arg(&args, "--definition") {
        std::fs::copy(def, files.join("Collections").join(&slug).join("collection.json")).unwrap();
    }
    let reg: BTreeMap<String, Collection> = BTreeMap::from([(slug.clone(), Collection { title: title.clone(), apps: BTreeMap::from([(app.clone(), CollectionAccess::ReadWrite)]), sync_wanted: true })]);

    let repo = PcRepo::with_settings(paths.clone(), Settings { port, notice_scan_ms: 5_000, collection_scan_ms: 5_000, ..Settings::default() });
    repo.set_collections_source(Arc::new(move || reg.clone()));
    let st = repo.set_sharing(true, false).expect("sharing on");
    assert!(st.error.is_none(), "{:?}", st.error);
    repo.set_collections(true).expect("collections on");
    println!("root {}", root.display());
    println!("os log {}", log.display());
    println!("listening {:?}", repo.listening());
    println!("payload {}", repo.pair().expect("pair").payload);
    let mut last = String::new();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let mut said = Vec::new();
        for d in repo.devices() {
            said.push(format!("device {} {} client={:?}", d.id, d.name, d.client));
        }
        for p in repo.collection_prompts() {
            said.push(format!("prompt: {}", p.prompt));
            if allow {
                said.push(format!("allow -> {:?}", repo.answer_collection(&p.device_id, &p.slug, true).map_err(|e| e.to_string())));
            }
        }
        for c in repo.collection_consents() {
            said.push(format!("consent {} {} {}", c.device_id, c.slug, c.consent.state));
        }
        let n = std::fs::read_dir(&records).map(|r| r.count()).unwrap_or(0);
        said.push(format!("pc records {n}"));
        let now = said.join("\n");
        if now != last {
            println!("---\n{now}");
            last = now;
        }
    }
}
