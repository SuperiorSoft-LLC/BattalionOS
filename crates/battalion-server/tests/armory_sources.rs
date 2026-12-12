// SPDX-License-Identifier: MPL-2.0
//! ARMORY-SRV-1: a server home starts with the desktop's default Armory sources (packaging/first-run.json, the one list the
//! Windows installer and the Android build carry too). A fresh home lists them; a home whose os.json names none gets them; a
//! source list the person set is never replaced; a corrupt os.json is left as it was.

use battalion_host::Paths;
use battalion_server::{seed_default_sources, DEFAULT_PLAN};

fn default_sources() -> Vec<String> {
    let s = battalion_host::firstrun::plan_sources(DEFAULT_PLAN);
    assert!(!s.is_empty(), "packaging/first-run.json names the default store");
    s
}

fn armory_on(paths: &Paths) -> battalion_host::armory::Armory {
    let sup = battalion_host::Supervisor::new(paths.clone());
    battalion_host::armory::Armory::new(paths.clone(), sup, "0.2.0")
}

#[test]
fn a_fresh_home_lists_the_default_source() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    assert!(seed_default_sources(&paths).unwrap(), "a fresh home is seeded");
    // The Armory, as the server builds it after seeding, reads the default store from os.json.
    assert_eq!(armory_on(&paths).source_urls(), default_sources());
    // Every later start leaves it alone.
    assert!(!seed_default_sources(&paths).unwrap());
    assert_eq!(armory_on(&paths).source_urls(), default_sources());
}

#[test]
fn an_existing_home_without_sources_gets_them_and_keeps_its_other_keys() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    std::fs::write(paths.os_json(), r#"{"web":{"listen":"0.0.0.0:8080"},"armory":{"sources":[]}}"#).unwrap();
    assert!(seed_default_sources(&paths).unwrap());
    let os: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(paths.os_json()).unwrap()).unwrap();
    assert_eq!(os["web"]["listen"], "0.0.0.0:8080", "other keys stay");
    assert_eq!(armory_on(&paths).source_urls(), default_sources());
}

#[test]
fn a_source_the_person_set_is_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    std::fs::write(paths.os_json(), r#"{"armory":{"sources":["https://example.test/my-catalog.json"]}}"#).unwrap();
    assert!(!seed_default_sources(&paths).unwrap());
    assert_eq!(armory_on(&paths).source_urls(), vec!["https://example.test/my-catalog.json".to_string()]);
}

#[test]
fn a_corrupt_os_json_is_left_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    std::fs::write(paths.os_json(), "{ not json").unwrap();
    assert!(seed_default_sources(&paths).is_err());
    assert_eq!(std::fs::read_to_string(paths.os_json()).unwrap(), "{ not json");
}
