// SPDX-License-Identifier: MPL-2.0
//! CM-C4: a signed catalog loads; a tampered or unsigned one is refused; an untrusted key is refused until trusted; the
//! last good copy serves while the source is down. Keys here are throwaways made by the test.
use battalion_services::catalogs::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const SAMPLE: &str = include_str!("../fixtures/catalog/catalog.json");
const SRC: &str = "https://catalog.example/catalog.json";

/// An in-memory source that can go down.
#[derive(Clone, Default)]
struct Net {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}
impl Net {
    fn put(&self, url: &str, bytes: &[u8]) {
        self.files.lock().unwrap().insert(url.into(), bytes.to_vec());
    }
    fn down(&self) {
        self.files.lock().unwrap().clear();
    }
}
impl Fetch for Net {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        self.files.lock().unwrap().get(url).cloned().ok_or_else(|| format!("{url}: connection refused"))
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    net: Net,
    store: CatalogStore,
    secret: String,
    public: String,
}

fn rig(trusted: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (secret, public) = new_key("test throwaway").unwrap();
    let mut trust = TrustList::load(TrustList::default_path(dir.path())).unwrap();
    if trusted {
        trust.trust("Test publisher", &public).unwrap();
    }
    let net = Net::default();
    let store = CatalogStore::new(dir.path().join("state").join("catalog"), trust, Box::new(net.clone()));
    Rig { _dir: dir, net, store, secret, public }
}

fn publish(r: &Rig, body: &str) {
    r.net.put(SRC, body.as_bytes());
    r.net.put(&format!("{SRC}.minisig"), sign_catalog(&r.secret, body.as_bytes(), "file:catalog.json").unwrap().as_bytes());
}

#[test]
fn the_sample_has_starbase_postgres_and_caddy_and_its_manifests_read() {
    let (c, skipped) = battalion_services_api::ServiceCatalog::parse(SAMPLE).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let ids: Vec<_> = c.services.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["starbase", "postgres", "caddy"]);
    for s in &c.services {
        let v = s.latest().unwrap();
        let text = std::fs::read_to_string(format!("{}/fixtures/catalog/{}", env!("CARGO_MANIFEST_DIR"), v.manifest_url)).unwrap();
        let m = battalion_services_api::ServiceManifest::parse(&text).unwrap();
        assert_eq!(m.id, s.id);
        assert!(text.contains("sha256:0000") || text.contains("sha256:1111") || text.contains("sha256:2222") || text.contains("sha256:3333"), "placeholder digest");
    }
}

#[test]
fn a_signed_catalog_loads_and_names_its_signer() {
    let r = rig(true);
    publish(&r, SAMPLE);
    let l = r.store.load(SRC, LoadOpts::default()).unwrap();
    assert_eq!(l.catalog.services.len(), 3);
    assert!(!l.from_cache);
    let info = key_info(&r.public).unwrap();
    match l.signer {
        Signer::Trusted { label, key_id, fingerprint } => {
            assert_eq!(label, "Test publisher");
            assert_eq!(key_id, info.key_id);
            assert_eq!(fingerprint, info.fingerprint);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_tampered_catalog_is_refused_and_the_last_good_copy_stays() {
    let r = rig(true);
    publish(&r, SAMPLE);
    r.store.load(SRC, LoadOpts::default()).unwrap();
    // The file changes after it was signed.
    r.net.put(SRC, SAMPLE.replace("PostgreSQL", "EvilSQL").as_bytes());
    let e = r.store.load(SRC, LoadOpts::default()).unwrap_err();
    assert!(matches!(e, CatalogRefusal::BadSignature(_)), "{e:?}");
    // Source down afterwards: the copy kept is the good one, not the tampered one.
    r.net.down();
    let l = r.store.load(SRC, LoadOpts::default()).unwrap();
    assert!(l.from_cache);
    assert_eq!(l.catalog.get("postgres").unwrap().name, "PostgreSQL");
}

#[test]
fn an_unsigned_catalog_is_refused() {
    let r = rig(true);
    r.net.put(SRC, SAMPLE.as_bytes());
    assert_eq!(r.store.load(SRC, LoadOpts::default()).unwrap_err(), CatalogRefusal::Unsigned);
    // Even with the local-file switch, an https source is never loaded unsigned.
    assert_eq!(r.store.load(SRC, LoadOpts { allow_unsigned_local: true }).unwrap_err(), CatalogRefusal::Unsigned);
}

#[test]
fn an_untrusted_key_is_refused_with_its_fingerprint_and_loads_once_trusted() {
    let mut r = rig(false);
    // The catalog names its signer, so the prompt can show the fingerprint.
    let body = SAMPLE.replacen("\"services\"", &format!("\"signer\": {{\"name\": \"Test publisher\", \"publicKey\": \"{}\"}},\n  \"services\"", r.public), 1);
    publish(&r, &body);
    let offer = match r.store.load(SRC, LoadOpts::default()).unwrap_err() {
        CatalogRefusal::UntrustedKey(o) => o,
        other => panic!("{other:?}"),
    };
    let info = key_info(&r.public).unwrap();
    assert_eq!(offer.key_id, info.key_id);
    assert_eq!(offer.fingerprint.as_deref(), Some(info.fingerprint.as_str()));
    assert_eq!(offer.name.as_deref(), Some("Test publisher"));
    // Nothing was kept for an untrusted catalog.
    r.net.down();
    assert!(matches!(r.store.load(SRC, LoadOpts::default()).unwrap_err(), CatalogRefusal::SourceDown(_)));
    r.net.put(SRC, body.as_bytes());
    r.net.put(&format!("{SRC}.minisig"), sign_catalog(&r.secret, body.as_bytes(), "x").unwrap().as_bytes());
    // The person confirms the fingerprint: trust it, then it loads.
    r.store.trust.trust(offer.name.as_deref().unwrap(), offer.public_key.as_deref().unwrap()).unwrap();
    assert_eq!(r.store.load(SRC, LoadOpts::default()).unwrap().catalog.services.len(), 3);
}

#[test]
fn a_catalog_that_claims_a_key_it_was_not_signed_with_offers_no_key() {
    let r = rig(false);
    let (_, other_public) = new_key("other").unwrap();
    let body = SAMPLE.replacen("\"services\"", &format!("\"signer\": {{\"publicKey\": \"{other_public}\"}},\n  \"services\"", ), 1);
    publish(&r, &body);
    match r.store.load(SRC, LoadOpts::default()).unwrap_err() {
        CatalogRefusal::UntrustedKey(o) => assert!(o.public_key.is_none() && o.fingerprint.is_none()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_placeholder_entry_trusts_nothing() {
    let mut r = rig(false);
    assert!(r.store.trust.keys().iter().any(|k| k.placeholder));
    publish(&r, SAMPLE);
    assert!(matches!(r.store.load(SRC, LoadOpts::default()).unwrap_err(), CatalogRefusal::UntrustedKey(_)));
    assert!(r.store.trust.trust("x", PLACEHOLDER_KEY).is_err());
}

#[test]
fn the_last_good_copy_serves_while_the_source_is_down_and_is_checked_against_the_trust_list_again() {
    let r = rig(true);
    publish(&r, SAMPLE);
    r.store.load(SRC, LoadOpts::default()).unwrap();
    r.net.down();
    let l = r.store.load(SRC, LoadOpts::default()).unwrap();
    assert!(l.from_cache && l.warning.is_some());
    assert_eq!(l.catalog.services.len(), 3);
    // A key that is no longer trusted no longer serves an old copy.
    let dir = r._dir.path();
    let rebuilt = CatalogStore::new(dir.join("state").join("catalog"), TrustList::load(dir.join("none.json")).unwrap(), Box::new(r.net.clone()));
    assert!(matches!(rebuilt.load(SRC, LoadOpts::default()).unwrap_err(), CatalogRefusal::UntrustedKey(_)));
    // And a source never seen, while down, is plainly down.
    assert!(matches!(r.store.load("https://other.example/c.json", LoadOpts::default()).unwrap_err(), CatalogRefusal::SourceDown(_)));
}

#[test]
fn an_unsigned_local_file_loads_only_when_the_person_said_so_and_carries_a_warning() {
    let r = rig(true);
    let file = r._dir.path().join("mine.json");
    std::fs::write(&file, SAMPLE).unwrap();
    let url = format!("file:///{}", file.display().to_string().replace('\\', "/"));
    let store = CatalogStore::new(r._dir.path().join("c2"), r.store.trust.clone(), Box::new(AutoFetch));
    assert_eq!(store.load(&url, LoadOpts::default()).unwrap_err(), CatalogRefusal::Unsigned);
    let l = store.load(&url, LoadOpts { allow_unsigned_local: true }).unwrap();
    assert_eq!(l.signer, Signer::UnsignedLocal);
    assert_eq!(l.warning.as_deref(), Some(UNSIGNED_WARNING));
    assert_eq!(l.catalog.services.len(), 3);
    // A signed file next to it verifies through the real file fetcher.
    let sig = sign_catalog(&r.secret, SAMPLE.as_bytes(), "file:mine.json").unwrap();
    std::fs::write(format!("{}.minisig", file.display()), sig).unwrap();
    assert!(matches!(store.load(&url, LoadOpts::default()).unwrap().signer, Signer::Trusted { .. }));
}

#[test]
fn sources_are_remembered_once() {
    let r = rig(true);
    r.store.add_source(SRC).unwrap();
    r.store.add_source(SRC).unwrap();
    assert_eq!(r.store.sources().unwrap(), [SRC]);
}

#[test]
fn the_signing_tool_never_touches_the_real_key_folders_and_refuses_a_non_catalog() {
    assert!(refuse_real_key_path(std::path::Path::new("D:\\keys\\battalionos-signing\\k.key")).is_err());
    assert!(refuse_real_key_path(std::path::Path::new("/srv/keys/.infantry-keys/k")).is_err());
    assert!(refuse_real_key_path(std::path::Path::new("/tmp/throwaway/k.key")).is_ok());
    let (secret, public) = new_key("t").unwrap();
    assert!(sign_catalog(&secret, b"{\"schema\": 9}", "x").is_err());
    let sig = sign_catalog(&secret, SAMPLE.as_bytes(), "x").unwrap();
    verify_one(&public, SAMPLE.as_bytes(), &sig).unwrap();
    assert!(verify_one(&public, b"other", &sig).is_err());
}

#[test]
fn a_check_verifies_like_a_load_but_keeps_no_copy() {
    let r = rig(true);
    publish(&r, SAMPLE);
    let l = r.store.check(SRC, LoadOpts::default()).unwrap();
    assert!(matches!(l.signer, Signer::Trusted { .. }) && !l.from_cache);
    // Nothing was kept: with the source down there is no last good copy.
    r.net.down();
    assert!(matches!(r.store.check(SRC, LoadOpts::default()).unwrap_err(), CatalogRefusal::SourceDown(_)));
    // A tampered file is refused by a check too.
    publish(&r, SAMPLE);
    r.net.put(SRC, SAMPLE.replace("PostgreSQL", "EvilSQL").as_bytes());
    assert!(matches!(r.store.check(SRC, LoadOpts::default()).unwrap_err(), CatalogRefusal::BadSignature(_)));
}

// ---- CM-C1L: the local pipeline's manifest and publisher helpers ----

const CADDY: &str = include_str!("../fixtures/catalog/manifests/caddy-2.9.1.json");
const PEM: &str = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEtest\n-----END PUBLIC KEY-----\n";

#[test]
fn set_image_pins_ref_digest_platforms_and_cosign_key() {
    let d = format!("sha256:{}", "ab".repeat(32));
    let out = set_manifest_image(CADDY, "127.0.0.1:18980/bos/mirror/caddy", &d, &["linux/amd64".into()], Some(PEM)).unwrap();
    let m = battalion_services_api::manifest::ServiceManifest::parse(&out).unwrap();
    assert_eq!(m.image.reference, "127.0.0.1:18980/bos/mirror/caddy");
    assert_eq!(m.image.digest, d);
    assert_eq!(m.image.platforms, ["linux/amd64"]);
    assert!(out.contains("BEGIN PUBLIC KEY"));
    // A digest the manifest rules refuse is refused here too: nothing invalid is written.
    assert!(set_manifest_image(CADDY, "r", "sha256:nothex", &[], None).is_err());
    assert!(set_manifest_image(CADDY, "r@sha256:x", &d, &[], None).is_err());
}

#[test]
fn sign_manifest_verifies_and_refuses_a_non_manifest() {
    let (secret, public) = new_key("test throwaway").unwrap();
    let sig = sign_manifest(&secret, CADDY.as_bytes(), "file:caddy.json").unwrap();
    verify_one(&public, CADDY.as_bytes(), &sig).unwrap();
    assert!(verify_one(&public, b"{\"tampered\":1}", &sig).is_err());
    assert!(sign_manifest(&secret, SAMPLE.as_bytes(), "file:catalog.json").is_err());
}

#[test]
fn set_publisher_sets_every_entry_and_the_signer() {
    let (_, public) = new_key("test throwaway").unwrap();
    let out = set_catalog_publisher(SAMPLE, "local test", &public).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(v["services"].as_array().unwrap().iter().all(|e| e["publicKey"] == public.as_str()));
    assert_eq!(v["signer"]["publicKey"], public.as_str());
}
