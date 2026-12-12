// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-4: the PC serves the collections the person allowed to a paired phone (design docs/collection-sync/DESIGN.md,
//! sections 4, 5.1 and 5.2).
//!
//! ```text
//! GET  /v1/collections                              -> {"collections":[{slug, title, count, journalSeq, definitionHash}]}
//! GET  /v1/collections/<slug>/changes?cursor=&limit= -> {"items":[doc..], "cursor", "more", "reset"}
//! GET  /v1/collections/<slug>/heads?after=&limit=    -> {"heads":[{id, rev, deleted}], "after"}
//! GET  /v1/collections/<slug>/definition            -> collection.json (ETag, If-None-Match -> 304)
//! POST /v1/collections/<slug>/push {"items":[..]}    -> {"results":[{id, state, head?, reason?}]}
//! POST /v1/collections/<slug>/keep {"docs":[..]}     -> {"kept": n}
//! POST /v1/collections/<slug>/resolve {id, rev}      -> {"state": "resolved"|"not-in-conflict"|"waiting"}
//! POST /v1/collections/request {slug, appId}        -> {"state": "pending"|"granted"|"declined"}
//!      ... {slug, appId, again: true}               COLL-SYNC-12: the person asks again after a decline: a new prompt
//! <home>/sync/consent.json                          {"schema":1, "allowedOnce", "devices": {"<deviceId>": {"<slug>": consent}}}
//! share.json "collections"                          "Sync app data with my phone": off until the first allow
//! ```
//!
//! - Every route sits behind the pairing bearer, the per-device rate window and the peer filter (server.rs), so it works on
//!   the home network and over the PC-TAILNET overlay endpoints alike: no transport of its own.
//! - A collection is served to a device only while the share switch `collections` is on, `sync.enabled` is on, an installed
//!   app declares it with `sync: true`, and the person granted it to that device. Anything else answers `404`, never `403`,
//!   so a device learns nothing about a collection it may not see.
//! - Consent: a phone asks (`POST /v1/collections/request`); the PC window prompts "<device> wants to sync your <title>
//!   (N records)" ([`PcRepo::collection_prompts`]), and the same request goes to each paired phone whose "Approve from this
//!   phone" switch is on, as a `collection.sync` request of the REMOTE-APPROVE-1 queue answered with a signed decision.
//!   First answer wins. The first allow ever turns the share switch on.
//! - Off (one collection, or the share switch) stops serving; revoke or unpair drops every consent of that device. Nothing
//!   here deletes a record, a version or the bookkeeping.
//! - The journal watcher (every `pcRepo.collectionScanMs`) scans each granted collection; when its journal moved past what a
//!   device last read, that device gets a `pc.collection` notice (tag `collection-<slug>`, route `collection:<slug>`), the
//!   phone's cue to sync. COLL-SYNC-5: the marks are kept in `<home>/sync/watch-marks.json` ([`WatchMarks`]), so a change made
//!   while BattalionOS was closed is noticed on the first look after a start; a device with no mark yet only gets one.

use super::server::{error, json, Body, Request, Response};
use super::{approvals, notices, now_ms, PcRepo, Shared};
use crate::collections::Collection;
use crate::caps::CapError;
use crate::collsync::{safe_slug, Doc, Push};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const CONSENT_FILE: &str = "consent.json";
/// The notice kind the phone syncs on.
pub const KIND_COLLECTION: &str = "pc.collection";
/// The route prefix of every collection call.
pub const PREFIX: &str = "/v1/collections";

pub const PENDING: &str = "pending";
pub const GRANTED: &str = "granted";
pub const DECLINED: &str = "declined";
/// Turned off after a grant: not served, data kept; a new request asks again.
pub const OFF: &str = "off";

/// The installed collections (the desktop host hands [`PcRepo::set_collections_source`] the Armory's registry).
pub type Source = Arc<dyn Fn() -> BTreeMap<String, Collection> + Send + Sync>;

/// One device's consent for one collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Consent {
    /// pending | granted | declined | off
    pub state: String,
    /// Who set the state: `phone` (the request), `pc` (the PC's own click or Settings) or `phone:<deviceId>` (a signed answer).
    pub by: String,
    pub at: u64,
    #[serde(default)]
    pub app_id: String,
    /// The request id while pending (the approval queue's rid).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rid: Option<String>,
    /// The records the PC held when it was asked.
    #[serde(default)]
    pub records: u64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ConsentFile {
    schema: u32,
    /// A collection was allowed at least once (the share switch then stays the person's to turn).
    #[serde(default)]
    allowed_once: bool,
    #[serde(default)]
    devices: BTreeMap<String, BTreeMap<String, Consent>>,
}

/// One line of [`PcRepo::collection_consents`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsentView {
    pub device_id: String,
    pub slug: String,
    #[serde(flatten)]
    pub consent: Consent,
}

/// `<home>/sync/consent.json`, in memory and written on every change.
pub struct ConsentStore {
    path: PathBuf,
    file: ConsentFile,
}

impl ConsentStore {
    pub fn load(sync_dir: &Path) -> ConsentStore {
        let path = sync_dir.join(CONSENT_FILE);
        let file = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        ConsentStore { path, file }
    }

    fn save(&self) -> io::Result<()> {
        let f = ConsentFile { schema: 1, allowed_once: self.file.allowed_once, devices: self.file.devices.clone() };
        crate::store::write_json(&self.path, &f)
    }

    pub fn get(&self, device: &str, slug: &str) -> Option<&Consent> {
        self.file.devices.get(device).and_then(|m| m.get(slug))
    }

    fn set(&mut self, device: &str, slug: &str, c: Consent) -> io::Result<()> {
        self.file.devices.entry(device.to_string()).or_default().insert(slug.to_string(), c);
        self.save()
    }

    /// The device and slug of the pending request `rid`.
    pub fn by_rid(&self, rid: &str) -> Option<(String, String)> {
        self.file.devices.iter().find_map(|(d, m)| m.iter().find(|(_, c)| c.state == PENDING && c.rid.as_deref() == Some(rid)).map(|(s, _)| (d.clone(), s.clone())))
    }

    pub fn list(&self) -> Vec<ConsentView> {
        self.file.devices.iter().flat_map(|(d, m)| m.iter().map(|(s, c)| ConsentView { device_id: d.clone(), slug: s.clone(), consent: c.clone() })).collect()
    }

    /// The (device, slug) pairs granted now.
    pub fn granted(&self) -> Vec<(String, String)> {
        self.list().into_iter().filter(|v| v.consent.state == GRANTED).map(|v| (v.device_id, v.slug)).collect()
    }

    /// Every consent of `device` goes (revoke, unpair); the rids that were pending.
    pub fn drop_device(&mut self, device: &str) -> io::Result<Vec<String>> {
        let Some(m) = self.file.devices.remove(device) else { return Ok(Vec::new()) };
        self.save()?;
        Ok(m.into_values().filter(|c| c.state == PENDING).filter_map(|c| c.rid).collect())
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.file.devices.clear();
        self.save()
    }
}

pub const MARKS_FILE: &str = "watch-marks.json";

#[derive(Serialize, Deserialize, Default)]
struct MarksFile {
    schema: u32,
    #[serde(default)]
    marks: BTreeMap<String, BTreeMap<String, u64>>,
}

/// COLL-SYNC-5: the journal watcher's marks, per device and collection: the journal position that device last read (or was
/// told about). `<home>/sync/watch-marks.json`, written when a mark changes, so a change made on the PC while BattalionOS was
/// closed is still noticed (and pushed to the phone as a `pc.collection` notice) on the first look after a start.
pub struct WatchMarks {
    path: PathBuf,
    marks: BTreeMap<String, BTreeMap<String, u64>>,
}

impl WatchMarks {
    pub fn load(sync_dir: &Path) -> WatchMarks {
        let path = sync_dir.join(MARKS_FILE);
        let f: MarksFile = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        WatchMarks { path, marks: f.marks }
    }

    fn save(&self) {
        let f = MarksFile { schema: 1, marks: self.marks.clone() };
        let _ = crate::store::write_json(&self.path, &f);
    }

    pub fn get(&self, device: &str, slug: &str) -> Option<u64> {
        self.marks.get(device).and_then(|m| m.get(slug)).copied()
    }

    /// Sets the mark; the one before. Written only when it changed.
    pub fn insert(&mut self, device: &str, slug: &str, seq: u64) -> Option<u64> {
        let before = self.marks.entry(device.to_string()).or_default().insert(slug.to_string(), seq);
        if before != Some(seq) {
            self.save();
        }
        before
    }

    pub fn remove(&mut self, device: &str, slug: &str) {
        if self.marks.get_mut(device).and_then(|m| m.remove(slug)).is_some() {
            self.marks.retain(|_, m| !m.is_empty());
            self.save();
        }
    }

    pub fn drop_device(&mut self, device: &str) {
        if self.marks.remove(device).is_some() {
            self.save();
        }
    }

    pub fn clear(&mut self) {
        self.marks.clear();
        self.save();
    }
}

/// What the PC window's prompt shows for one pending request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionPrompt {
    pub rid: String,
    pub device_id: String,
    pub device_name: String,
    pub slug: String,
    pub title: String,
    pub app_id: String,
    pub records: u64,
    pub at: u64,
    /// "<device> wants to sync your <title> (N records)".
    pub prompt: String,
}

/// What happened, for the desktop host to show (`PcRepo::take_collection_events`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionEvent {
    /// `requested` (a new prompt) or `answered` (a prompt closed: on a phone, or on the PC).
    pub kind: String,
    pub device_id: String,
    pub slug: String,
    pub state: String,
    pub by: String,
}

/// The prompt line (design section 5.1).
pub fn prompt_text(device: &str, title: &str, records: u64) -> String {
    format!("{device} wants to sync your {title} ({records} record{})", if records == 1 { "" } else { "s" })
}

/// What a signed answer binds to besides the request id: this device's request for this collection.
pub fn binding(device: &str, slug: &str) -> String {
    Sha256::digest(format!("{}\n{device}\n{slug}\n", approvals::KIND_COLLECTION_SYNC).as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn hash16(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn new_rid() -> String {
    format!("coll-{}", approvals::new_nonce())
}

/// `%XX` and `+` decoded (a bad escape is kept as it is).
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                Ok(v) => {
                    out.push(v);
                    i += 3;
                    continue;
                }
                Err(_) => out.push(b'%'),
            },
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One query parameter.
pub fn param(query: &str, name: &str) -> Option<String> {
    query.split('&').filter_map(|kv| kv.split_once('=').or(Some((kv, "")))).find(|(k, _)| decode(k) == name).map(|(_, v)| decode(v))
}

fn not_found() -> Response {
    error(404, "not found")
}

/// A `sync.serve.*` refusal as the route's answer: a broken rule is 400, a swap of the sync module in progress 503 (try
/// again), anything else 500 (no detail leaves the PC).
fn sync_error(e: CapError) -> Response {
    match e.code.as_str() {
        "bad" => error(400, &e.message),
        "busy" => error(503, "the PC is updating its sync; try again"),
        _ => error(500, "the PC could not read or write the collection"),
    }
}

impl Shared {
    pub(crate) fn registry(&self) -> BTreeMap<String, Collection> {
        let src = self.coll_source.lock().unwrap().clone();
        src.map(|f| f()).unwrap_or_default()
    }

    fn files_root(&self) -> Option<PathBuf> {
        crate::fs::open_for(&self.paths).ok().map(|f| f.root().to_path_buf())
    }

    /// The collection when it may be served to `device` now (module note), else `None` (the route answers 404).
    fn served(&self, device: &str, slug: &str) -> Option<Collection> {
        if !safe_slug(slug) || !self.share().collections || !crate::collsync::Settings::load(&self.paths).enabled {
            return None;
        }
        if self.consent.lock().unwrap().get(device, slug).is_none_or(|c| c.state != GRANTED) {
            return None;
        }
        self.registry().remove(slug).filter(|c| c.sync_wanted)
    }

    /// MOD-SYNC-1: one `sync.serve.*` call on collection `slug`, through the `sync.` slot (the routes never call the engine).
    fn serve(&self, verb: &str, slug: &str, mut args: serde_json::Value) -> Result<serde_json::Value, CapError> {
        args["slug"] = slug.into();
        crate::collsync::module::call(&self.paths, &format!("sync.serve.{verb}"), args)
    }

    /// The live record count and the journal's last sequence number of `slug`.
    fn info(&self, slug: &str) -> Result<(u64, u64), CapError> {
        let v = self.serve("info", slug, serde_json::json!({}))?;
        Ok((v["count"].as_u64().unwrap_or(0), v["seq"].as_u64().unwrap_or(0)))
    }

    fn mark(&self, device: &str, slug: &str, seq: u64) {
        self.coll_seen.lock().unwrap().insert(device, slug, seq);
    }

    fn event(&self, kind: &str, device: &str, slug: &str, state: &str, by: &str) {
        self.coll_events.lock().unwrap().push(CollectionEvent { kind: kind.into(), device_id: device.into(), slug: slug.into(), state: state.into(), by: by.into() });
    }

    fn device_name(&self, device: &str) -> String {
        self.devices.lock().unwrap().get(device).map(|d| d.name.clone()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Your phone".into())
    }

    /// `POST /v1/collections/request`: the phone asks for `slug`. A collection no installed app offers for sync is 404.
    /// COLL-SYNC-12: `again` (the person on the phone asked again: the consent sheet's Allow, Settings > Sync's on) turns a
    /// decline into a new prompt; a phone's own rounds never send it, so a decline is never asked again by itself.
    fn request_collection(&self, device: &str, slug: &str, app_id: &str, again: bool) -> Result<String, Response> {
        if !safe_slug(slug) {
            return Err(not_found());
        }
        let Some(c) = self.registry().remove(slug).filter(|c| c.sync_wanted) else { return Err(not_found()) };
        let app_id = if app_id.is_empty() { c.apps.keys().next().cloned().unwrap_or_default() } else { app_id.to_string() };
        if !c.apps.contains_key(&app_id) {
            return Err(not_found());
        }
        if let Some(cur) = self.consent.lock().unwrap().get(device, slug) {
            if cur.state == GRANTED || (cur.state == DECLINED && !again) || cur.state == PENDING {
                return Ok(cur.state.clone());
            }
        }
        let records = self.info(slug).map(|(n, _)| n).unwrap_or(0);
        let rid = new_rid();
        let now = now_ms();
        let consent = Consent { state: PENDING.into(), by: "phone".into(), at: now, app_id: app_id.clone(), rid: Some(rid.clone()), records };
        self.consent.lock().unwrap().set(device, slug, consent).map_err(|_| error(500, "the PC could not save the request"))?;
        let name = self.device_name(device);
        let _ = self.offer_collection(device, &name, slug, &c.title, &app_id, records, &rid, now);
        self.event("requested", device, slug, PENDING, "phone");
        Ok(PENDING.into())
    }

    /// The same request on each paired phone whose "Approve app requests from this phone" switch is on: a `collection.sync`
    /// request through the one approval seam ([`Shared::offer_approval`], OS-APPROVE-REMOTE-1).
    /// PM decision, owner intent 12-08 (AUDIT-FIX-1, CODE-AUDIT-1 finding 2; design section 11 Q2 = yes): kept on purpose: the
    /// requesting phone is NOT left out of the offer, so a phone may allow its own sync request.
    #[allow(clippy::too_many_arguments)]
    fn offer_collection(&self, device: &str, name: &str, slug: &str, title: &str, app_id: &str, records: u64, rid: &str, now: u64) -> io::Result<usize> {
        let request = approvals::ApprovalRequest {
            rid: rid.into(),
            app_id: app_id.into(),
            name: title.into(),
            agent: name.into(),
            version: slug.into(),
            kind: approvals::KIND_COLLECTION_SYNC.into(),
            // The approvals list renders any kind generically from `name` and `title` (OS-APPROVE-REMOTE-1).
            title: format!("sync with {name} ({records} record{})", if records == 1 { "" } else { "s" }),
            uses: vec![title.into()],
            records: Some(records),
            sha256: binding(device, slug),
            at: now,
            ..Default::default()
        };
        self.offer_approval(request)
    }

    /// Sets the answer to `device`'s request for `slug`. The first allow ever turns the share switch on.
    pub(crate) fn answer_collection(&self, device: &str, slug: &str, allow: bool, by: &str) -> io::Result<String> {
        let state = if allow { GRANTED } else { DECLINED };
        let (rid, turn_on) = {
            let mut store = self.consent.lock().unwrap();
            let cur = store.get(device, slug).cloned().unwrap_or_default();
            let first = allow && !store.file.allowed_once;
            if allow {
                store.file.allowed_once = true;
            }
            store.set(device, slug, Consent { state: state.into(), by: by.into(), at: now_ms(), rid: None, ..cur.clone() })?;
            (cur.rid, first)
        };
        if turn_on && !self.share().collections {
            self.save_share(super::Share { collections: true, ..self.share() })?;
        }
        if let Some(rid) = rid {
            if let Some(p) = self.approvals.lock().unwrap().close(&rid)? {
                let text = if allow { "Sync allowed" } else { "Sync declined" };
                let _ = self.push_closed(&p.devices, &rid, text);
            }
        }
        if allow {
            // A fresh grant: what the phone has read is unknown, so the watcher's first look only records.
            self.coll_seen.lock().unwrap().remove(device, slug);
        }
        self.event("answered", device, slug, state, by);
        Ok(state.into())
    }

    /// A signed phone answer to a `collection.sync` request (verified already). `false` when `rid` is not such a request.
    /// PM decision, owner intent 12-08 (AUDIT-FIX-1, CODE-AUDIT-1 finding 2): kept on purpose (design section 11 Q2 =
    /// yes): the answering phone may be the one that asked, so it is not checked against the requester; and its first allow turns
    /// the PC's "Sync app data with my phone" on (`answer_collection`).
    pub(crate) fn apply_collection_answer(&self, rid: &str, allow: bool, by_device: &str) -> bool {
        let Some((device, slug)) = self.consent.lock().unwrap().by_rid(rid) else { return false };
        self.answer_collection(&device, &slug, allow, &format!("phone:{by_device}")).is_ok()
    }

    /// One look at every granted collection: a `pc.collection` notice for each device whose last read is behind the journal.
    pub(crate) fn scan_collections(&self) -> io::Result<usize> {
        let share = self.share();
        if !share.enabled || !share.collections || !crate::collsync::Settings::load(&self.paths).enabled {
            return Ok(0);
        }
        let granted = self.consent.lock().unwrap().granted();
        if granted.is_empty() {
            return Ok(0);
        }
        let registry = self.registry();
        let paired: Vec<String> = self.devices.lock().unwrap().views().into_iter().map(|d| d.id).collect();
        let mut by_slug: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (d, s) in granted {
            if paired.contains(&d) && registry.get(&s).is_some_and(|c| c.sync_wanted) {
                by_slug.entry(s).or_default().push(d);
            }
        }
        let mut sent = 0;
        for (slug, devices) in by_slug {
            let Ok((_, seq)) = self.info(&slug) else { continue };
            let title = registry.get(&slug).map(|c| c.title.clone()).unwrap_or_else(|| slug.clone());
            for d in devices {
                let before = self.coll_seen.lock().unwrap().insert(&d, &slug, seq);
                if before.is_some_and(|b| seq > b) {
                    let n = notices::NewNotice { kind: KIND_COLLECTION.into(), title: format!("{title} changed on your PC"), text: format!("Syncing {title} with your PC."), tag: Some(format!("collection-{slug}")), route: Some(format!("collection:{slug}")) };
                    let s = &self.settings;
                    sent += self.notices.push(std::slice::from_ref(&d), &n, now_ms(), s.notices_per_device, s.notice_ttl_ms)?;
                }
            }
        }
        Ok(sent)
    }

    /// Every collection route (server.rs hands over each path under [`PREFIX`]).
    pub(super) fn collection_route(&self, device: &str, req: &Request) -> Response {
        let rest = req.path.strip_prefix(PREFIX).unwrap_or("");
        let parts: Vec<&str> = rest.split('/').collect();
        match (req.method.as_str(), parts.as_slice()) {
            ("GET", [""]) | ("GET", []) => self.list_route(device),
            ("POST", ["", "request"]) => {
                let v: serde_json::Value = match serde_json::from_slice(&req.body) {
                    Ok(v) => v,
                    Err(_) => return error(400, "send {\"slug\": \"...\", \"appId\": \"...\"}"),
                };
                let slug = v.get("slug").and_then(|s| s.as_str()).unwrap_or("");
                let app = v.get("appId").and_then(|s| s.as_str()).unwrap_or("");
                let again = v.get("again").and_then(|s| s.as_bool()).unwrap_or(false);
                match self.request_collection(device, slug, app, again) {
                    Ok(state) => json(200, serde_json::json!({"state": state})),
                    Err(r) => r,
                }
            }
            (m, ["", slug, op]) => {
                if self.served(device, slug).is_none() {
                    return not_found();
                }
                match (m, *op) {
                    ("GET", "changes") => self.changes_route(device, slug, &req.query),
                    ("GET", "heads") => {
                        let limit = param(&req.query, "limit").and_then(|l| l.parse::<u32>().ok()).unwrap_or(u32::MAX);
                        let after = param(&req.query, "after").filter(|a| !a.is_empty());
                        match self.serve("heads", slug, serde_json::json!({"after": after, "limit": limit})) {
                            Ok(p) => json(200, serde_json::json!({"heads": p["heads"], "after": p["after"]})),
                            Err(e) => sync_error(e),
                        }
                    }
                    ("GET", "definition") => self.definition_route(slug, req),
                    ("POST", "push") => self.push_route(device, slug, req),
                    ("POST", "keep") => {
                        let Some(docs) = serde_json::from_slice::<serde_json::Value>(&req.body).ok().and_then(|v| v.get("docs").cloned()).and_then(|d| serde_json::from_value::<Vec<Doc>>(d).ok()) else {
                            return error(400, "send {\"docs\": [..]}");
                        };
                        match self.serve("keep", slug, serde_json::json!({"device": device, "docs": docs})) {
                            Ok(v) => json(200, serde_json::json!({"kept": v["kept"]})),
                            Err(e) => sync_error(e),
                        }
                    }
                    ("POST", "resolve") => {
                        let v: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
                        let (Some(id), Some(rev)) = (v.get("id").and_then(|x| x.as_str()), v.get("rev").and_then(|x| x.as_str())) else {
                            return error(400, "send {\"id\": \"...\", \"rev\": \"...\"}");
                        };
                        match self.serve("resolve", slug, serde_json::json!({"device": device, "id": id, "rev": rev})) {
                            Ok(r) => json(200, serde_json::json!({"state": r["state"]})),
                            Err(e) => sync_error(e),
                        }
                    }
                    ("GET", "push" | "keep" | "resolve") => error(405, "use POST"),
                    ("POST", "changes" | "heads" | "definition") => error(405, "use GET"),
                    _ => not_found(),
                }
            }
            _ => not_found(),
        }
    }

    fn list_route(&self, device: &str) -> Response {
        let slugs: Vec<String> = self.consent.lock().unwrap().list().into_iter().filter(|v| v.device_id == device && v.consent.state == GRANTED).map(|v| v.slug).collect();
        let mut out = Vec::new();
        for slug in slugs {
            let Some(c) = self.served(device, &slug) else { continue };
            let Ok((count, seq)) = self.info(&slug) else { continue };
            let def = self.definition(&slug).map(|b| hash16(&b));
            out.push(serde_json::json!({"slug": slug, "title": c.title, "count": count, "journalSeq": seq, "definitionHash": def}));
        }
        json(200, serde_json::json!({"collections": out}))
    }

    fn changes_route(&self, device: &str, slug: &str, query: &str) -> Response {
        let limit = param(query, "limit").and_then(|l| l.parse::<u32>().ok()).unwrap_or(u32::MAX);
        let cursor = param(query, "cursor").filter(|c| !c.is_empty());
        match self.serve("changes", slug, serde_json::json!({"cursor": cursor, "limit": limit})) {
            Ok(v) => {
                let page = &v["page"];
                if page["more"] != true && page["reset"] != true {
                    // This device has read through the journal: the watcher notices only what comes after.
                    self.mark(device, slug, v["seq"].as_u64().unwrap_or(0));
                }
                json(200, page.clone())
            }
            Err(e) => sync_error(e),
        }
    }

    fn push_route(&self, device: &str, slug: &str, req: &Request) -> Response {
        let Some(items) = serde_json::from_slice::<serde_json::Value>(&req.body).ok().and_then(|v| v.get("items").cloned()).and_then(|i| serde_json::from_value::<Vec<Push>>(i).ok()) else {
            return error(400, "send {\"items\": [{id, rev, parentRev, expect, deleted, values}]}");
        };
        let max = crate::collsync::Settings::load(&self.paths).page_size.max(1) as usize;
        if items.len() > max {
            return error(413, "too many items in one push; send at most sync.pageSize");
        }
        let seen = self.coll_seen.lock().unwrap().get(device, slug);
        match self.serve("push", slug, serde_json::json!({"items": items})) {
            Ok(v) => {
                let (before, after) = (v["before"].as_u64().unwrap_or(0), v["after"].as_u64().unwrap_or(0));
                // The journal moved by this device's own push: no notice back to it for that (only when it was up to date).
                if seen.is_some_and(|m| m >= before) {
                    self.mark(device, slug, after);
                }
                json(200, serde_json::json!({"results": v["results"]}))
            }
            Err(e) => sync_error(e),
        }
    }

    fn definition(&self, slug: &str) -> Option<Vec<u8>> {
        let root = self.files_root()?;
        let fs = crate::fs::open_for(&self.paths).ok()?;
        if crate::collections::first_link(&fs, &[crate::collections::FOLDER, slug, crate::collections::DEFINITION]).is_some() {
            return None;
        }
        let path = root.join(crate::collections::FOLDER).join(slug).join(crate::collections::DEFINITION);
        let len = std::fs::metadata(&path).ok()?.len();
        if len > self.settings.max_body_bytes as u64 {
            return None;
        }
        std::fs::read(&path).ok()
    }

    fn definition_route(&self, slug: &str, req: &Request) -> Response {
        let Some(bytes) = self.definition(slug) else { return error(404, "this collection has no definition") };
        let etag = format!("\"{}\"", hash16(&bytes));
        if req.header("if-none-match").is_some_and(|v| v.split(',').any(|t| t.trim() == etag)) {
            return Response { status: 304, content_type: "application/json", etag: Some(etag), body: Body::Bytes(Vec::new()) };
        }
        Response { status: 200, content_type: "application/json", etag: Some(etag), body: Body::Bytes(bytes) }
    }
}

impl PcRepo {
    /// The installed collections, asked fresh on every use (the desktop host passes the Armory's registry).
    pub fn set_collections_source(&self, source: Source) {
        *self.shared.coll_source.lock().unwrap() = Some(source);
    }

    /// "Sync app data with my phone" (share.json `collections`): off stops serving every collection; consents and data stay.
    pub fn set_collections(&self, on: bool) -> io::Result<super::Status> {
        self.shared.save_share(super::Share { collections: on, ..self.share() })?;
        Ok(self.status())
    }

    /// The requests waiting for the person's Allow / Decline in the PC window, oldest first.
    pub fn collection_prompts(&self) -> Vec<CollectionPrompt> {
        let registry = self.shared.registry();
        let mut out: Vec<CollectionPrompt> = self
            .shared
            .consent
            .lock()
            .unwrap()
            .list()
            .into_iter()
            .filter(|v| v.consent.state == PENDING)
            .filter_map(|v| {
                let title = registry.get(&v.slug)?.title.clone();
                let device_name = self.shared.device_name(&v.device_id);
                Some(CollectionPrompt { rid: v.consent.rid.clone().unwrap_or_default(), prompt: prompt_text(&device_name, &title, v.consent.records), device_id: v.device_id, device_name, slug: v.slug, title, app_id: v.consent.app_id, records: v.consent.records, at: v.consent.at })
            })
            .collect();
        out.sort_by_key(|p| p.at);
        out
    }

    /// The PC window's Allow / Decline on `device`'s request for `slug`; the phones' copies close (first answer wins).
    /// Refused when nothing is pending.
    pub fn answer_collection(&self, device: &str, slug: &str, allow: bool) -> io::Result<String> {
        let pending = self.shared.consent.lock().unwrap().get(device, slug).is_some_and(|c| c.state == PENDING);
        if !pending {
            return Err(io::Error::other("this request was already answered, on the PC or a phone"));
        }
        // The audit line is the approval service's (`answered_on_pc`, called by the desktop with the request id).
        self.shared.answer_collection(device, slug, allow, "pc")
    }

    /// Sync of `slug` with `device` on (granted) or off. Off keeps every record and version; a later request asks again.
    pub fn set_collection(&self, device: &str, slug: &str, on: bool) -> io::Result<String> {
        if on {
            return self.shared.answer_collection(device, slug, true, "pc");
        }
        let mut store = self.shared.consent.lock().unwrap();
        let cur = store.get(device, slug).cloned().ok_or_else(|| io::Error::other("this phone does not sync that collection"))?;
        store.set(device, slug, Consent { state: OFF.into(), by: "pc".into(), at: now_ms(), rid: None, ..cur })?;
        Ok(OFF.into())
    }

    /// Every consent, per device and collection.
    pub fn collection_consents(&self) -> Vec<ConsentView> {
        self.shared.consent.lock().unwrap().list()
    }

    /// What happened since the last take (new prompts, answered prompts), for the desktop host to show.
    pub fn take_collection_events(&self) -> Vec<CollectionEvent> {
        std::mem::take(&mut *self.shared.coll_events.lock().unwrap())
    }

    /// One look of the journal watcher now (it runs every `pcRepo.collectionScanMs` while sharing is on).
    pub fn scan_collections(&self) -> io::Result<usize> {
        self.shared.scan_collections()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_params_decode() {
        assert_eq!(param("cursor=h3%3Aab&limit=5", "cursor").as_deref(), Some("h3:ab"));
        assert_eq!(param("cursor=&limit=5", "limit").as_deref(), Some("5"));
        assert_eq!(param("a", "a").as_deref(), Some(""));
        assert_eq!(param("x=%zz%", "x").as_deref(), Some("%zz%"));
        assert_eq!(param("", "x"), None);
    }

    #[test]
    fn prompt_and_binding() {
        assert_eq!(prompt_text("Pixel", "Calendar events", 23), "Pixel wants to sync your Calendar events (23 records)");
        assert_eq!(prompt_text("Pixel", "Notes", 1), "Pixel wants to sync your Notes (1 record)");
        assert_ne!(binding("d1", "events"), binding("d2", "events"));
        assert_eq!(binding("d1", "events").len(), 64);
    }
}
