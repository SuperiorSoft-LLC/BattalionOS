// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-5: the phone's collection sync client (design docs/collection-sync/DESIGN.md, sections 3.3, 4 and 5.1). Shared
//! Rust: the Android shell calls it (JNI wiring and the notice hook are COLL-SYNC-6, the sheets and Settings > Sync COLL-SYNC-7).
//!
//! ```text
//! transport  pcsource::pc_call: pinned TLS 1.3, the device bearer, each endpoint in turn (lastOk first): the home network
//!            with no Tailscale, and the PC-TAILNET overlay endpoints when Tailscale is up, with nothing else to set
//! remote     HttpRemote: the engine's Remote over GET /v1/collections/<slug>/changes, POST .../push, .../keep (+ .../resolve)
//! old PC     /v1/hello without "collections": 1 -> state old-pc, "Update BattalionOS on your PC to sync", no data call
//! consent    <home>/sync/client.json per PC and collection: "" never asked | not-now | pending | granted | declined | off
//!            ask: POST /v1/collections/request {slug, appId} -> pending | granted | declined; only granted moves data
//! scheduler  on_app_open (the app's synced collections), local_change + run_due (debounced by sync.scanDebounceMs),
//!            on_notices (a pc.collection notice, route collection:<slug>), sync_now (no wait)
//! offline    the replica is the truth on the phone: a round that cannot reach the PC changes nothing, and the next
//!            automatic round waits sync.retryBaseMs, doubling up to sync.retryMaxMs (no error loop); sync_now ignores it
//! ```
//!
//! The replica is the crud layout under this device's Files root (`Collections/<slug>/records`), the bookkeeping under
//! `<home>/sync/` (no journal: the PC serves, the phone runs the engine). The link to a PC is named by the PC's id.

use super::pcsource::{self, pc_call, PcCallError, PcNotice, PcSource};
use crate::collections::Collection;
use crate::collsync::{self, Changes, Doc, FileReplica, Push, PushResult, Remote, Report, SyncError};
use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// `<home>/sync/client.json`.
pub const CLIENT_FILE: &str = "client.json";
/// The notice kind the PC sends when a granted collection changed there (COLL-SYNC-4).
pub const NOTICE_KIND: &str = "pc.collection";
/// The route prefix of that notice: `collection:<slug>`.
pub const NOTICE_ROUTE: &str = "collection:";
/// What the shell shows for a PC that does not speak collections (an older BattalionOS).
pub const OLD_PC_TEXT: &str = "Update BattalionOS on your PC to sync";

pub const NOT_ASKED: &str = "";
pub const NOT_NOW: &str = "not-now";
pub const PENDING: &str = "pending";
pub const GRANTED: &str = "granted";
pub const DECLINED: &str = "declined";
/// Sync of the collection was turned off on the PC (or its share switch): the PC answers 404; asking again is the way back.
pub const OFF: &str = "off";

/// The state of one link after its last round (what Settings > Sync shows).
pub mod state {
    /// Never ran.
    pub const IDLE: &str = "idle";
    pub const SYNCED: &str = "synced";
    /// The PC could not be reached; the phone works on its replica and catches up on the next reach.
    pub const OFFLINE: &str = "offline";
    pub const UNPAIRED: &str = "unpaired";
    pub const WRONG_PC: &str = "wrong-pc";
    /// The PC does not speak collections: [`super::OLD_PC_TEXT`].
    pub const OLD_PC: &str = "old-pc";
    /// Consent is not (yet) granted: no data moved.
    pub const NO_CONSENT: &str = "no-consent";
    /// `sync.enabled` is off on this device.
    pub const DISABLED: &str = "disabled";
    pub const ERROR: &str = "error";
}

/// One link (this phone, one PC, one collection) as kept in `client.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Link {
    /// [`NOT_ASKED`] | [`NOT_NOW`] | [`PENDING`] | [`GRANTED`] | [`DECLINED`] | [`OFF`]
    pub consent: String,
    /// The app the request was made for.
    pub app_id: String,
    /// One of [`state`].
    pub state: String,
    /// The plain sentence for the state (offline, old PC, an error), `None` when synced.
    pub message: Option<String>,
    pub last_sync: Option<u64>,
    pub last_try: Option<u64>,
    /// Automatic rounds that failed in a row (the back-off).
    pub failures: u32,
    /// No automatic round before this (ms since the epoch); 0 = any time.
    pub next_try: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PcEntry {
    /// `/v1/hello` named `"collections": 1` (None: not asked yet).
    speaks: Option<bool>,
    links: BTreeMap<String, Link>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ClientFile {
    schema: u32,
    pcs: BTreeMap<String, PcEntry>,
    /// Collections changed here and not synced yet: slug -> the time of the last change (the debounce).
    dirty: BTreeMap<String, u64>,
}

fn client_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn client_path(paths: &Paths) -> PathBuf {
    paths.root().join("sync").join(CLIENT_FILE)
}

fn load(paths: &Paths) -> ClientFile {
    std::fs::read(client_path(paths)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Read-modify-write `client.json` under one lock (the notice job and the shell may run at once).
fn edit<T>(paths: &Paths, f: impl FnOnce(&mut ClientFile) -> T) -> T {
    let _held = client_lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut c = load(paths);
    let out = f(&mut c);
    c.schema = 1;
    let _ = crate::store::write_json(&client_path(paths), &c);
    out
}

fn link_of(paths: &Paths, pc: &str, slug: &str) -> Link {
    load(paths).pcs.get(pc).and_then(|p| p.links.get(slug)).cloned().unwrap_or_default()
}

fn set_link(paths: &Paths, pc: &str, slug: &str, f: impl FnOnce(&mut Link)) -> Link {
    edit(paths, |c| {
        let l = c.pcs.entry(pc.to_string()).or_default().links.entry(slug.to_string()).or_default();
        f(l);
        l.clone()
    })
}

/// The replica's lock: one round at a time per collection on this device (MOD-SYNC-2: a module's stepped round holds it too).
pub fn replica_lock(paths: &Paths, slug: &str) -> Arc<Mutex<()>> {
    static L: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = paths.root().join("sync").join("collections").join(slug);
    L.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|p| p.into_inner()).entry(key).or_default().clone()
}

/// `%XX` for everything but unreserved symbols (a cursor like `h12:e1`).
fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

// ---- the HTTP Remote --------------------------------------------------------------------------------------------------------

/// The engine's [`Remote`] for one collection on one paired PC, over [`pcsource::pc_call`]. The transport error of the last
/// failed call is kept ([`HttpRemote::last_error`]) so a round can tell "offline" from "turned off on the PC".
pub struct HttpRemote<'a> {
    paths: &'a Paths,
    pc: String,
    slug: String,
    last: RefCell<Option<PcCallError>>,
}

impl<'a> HttpRemote<'a> {
    pub fn new(paths: &'a Paths, pc: &str, slug: &str) -> HttpRemote<'a> {
        HttpRemote { paths, pc: pc.to_string(), slug: slug.to_string(), last: RefCell::new(None) }
    }

    /// The transport error of the last call that failed.
    pub fn last_error(&self) -> Option<PcCallError> {
        self.last.borrow().clone()
    }

    fn call(&self, method: &str, route: &str, body: Option<&serde_json::Value>) -> collsync::Result<serde_json::Value> {
        let path = format!("v1/collections/{}/{route}", self.slug);
        pc_call(self.paths, &self.pc, method, &path, body).map_err(|e| {
            let m = e.to_string();
            *self.last.borrow_mut() = Some(e);
            SyncError::Remote(m)
        })
    }

    /// A pick made here reached the PC (its push was accepted): the PC's link closes the conflict too.
    pub fn resolve(&self, id: &str, rev: &str) -> collsync::Result<String> {
        let v = self.call("POST", "resolve", Some(&serde_json::json!({"id": id, "rev": rev})))?;
        Ok(v.get("state").and_then(|s| s.as_str()).unwrap_or_default().to_string())
    }
}

impl Remote for HttpRemote<'_> {
    fn changes(&self, cursor: Option<&str>, limit: u32) -> collsync::Result<Changes> {
        let mut route = format!("changes?limit={limit}");
        if let Some(c) = cursor.filter(|c| !c.is_empty()) {
            route.push_str(&format!("&cursor={}", enc(c)));
        }
        let v = self.call("GET", &route, None)?;
        serde_json::from_value(v).map_err(|e| SyncError::Remote(format!("the PC's changes page does not read: {e}")))
    }

    fn push(&self, items: &[Push]) -> collsync::Result<Vec<PushResult>> {
        let v = self.call("POST", "push", Some(&serde_json::json!({ "items": items })))?;
        serde_json::from_value(v.get("results").cloned().unwrap_or_default()).map_err(|e| SyncError::Remote(format!("the PC's push answer does not read: {e}")))
    }

    fn keep(&self, docs: &[Doc]) -> collsync::Result<()> {
        self.call("POST", "keep", Some(&serde_json::json!({ "docs": docs }))).map(|_| ())
    }
}

// ---- one round --------------------------------------------------------------------------------------------------------------

/// What one round on one link did.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub pc: String,
    pub slug: String,
    /// One of [`state`]; `waiting` when an automatic round was skipped for the back-off.
    pub state: String,
    pub consent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub pulled: usize,
    pub pushed: usize,
    /// Records that need a pick on this link now (the engine's open conflicts).
    pub conflicts: Vec<String>,
    /// Records the PC (or another device) resolved first this round.
    pub resolved_there: Vec<String>,
    /// `(id, reason)` items one side refused.
    pub refused: Vec<(String, String)>,
}

impl Outcome {
    fn of(pc: &str, slug: &str, link: &Link) -> Outcome {
        Outcome { pc: pc.into(), slug: slug.into(), state: link.state.clone(), consent: link.consent.clone(), message: link.message.clone(), pulled: 0, pushed: 0, conflicts: Vec::new(), resolved_there: Vec::new(), refused: Vec::new() }
    }
}

/// The Files root of this device (the replica's records live under it).
fn files_root(paths: &Paths) -> Option<PathBuf> {
    crate::fs::Fs::open(paths).ok().map(|f| f.root().to_path_buf())
}

fn backoff(settings: &collsync::Settings, failures: u32) -> u64 {
    let base = settings.retry_base_ms.max(1);
    let shift = failures.saturating_sub(1).min(32);
    base.saturating_mul(1u64 << shift).min(settings.retry_max_ms.max(base))
}

/// The state and sentence for a transport error. Every one counts toward the back-off: no automatic round loops on it.
fn classify(e: &PcCallError) -> (&'static str, String) {
    match e {
        PcCallError::Offline(m) => (state::OFFLINE, m.clone()),
        PcCallError::Unpaired(m) => (state::UNPAIRED, m.clone()),
        PcCallError::WrongPc(m) => (state::WRONG_PC, m.clone()),
        other => (state::ERROR, other.to_string()),
    }
}

/// Records a failed round: the state, its sentence and the next automatic try.
fn failed(paths: &Paths, pc: &str, slug: &str, st: &str, message: String, settings: &collsync::Settings, now: u64) -> Link {
    set_link(paths, pc, slug, |l| {
        l.state = st.into();
        l.message = Some(message);
        l.last_try = Some(now);
        l.failures = l.failures.saturating_add(1);
        l.next_try = now.saturating_add(backoff(settings, l.failures));
    })
}

/// Asks PC `pc` whether it speaks collections (`/v1/hello` `"collections": 1`); remembered for the consent sheet.
pub fn check_pc(paths: &Paths, pc: &str) -> Result<bool, PcCallError> {
    let v = pc_call(paths, pc, "GET", "v1/hello", None)?;
    let speaks = v.get("collections").and_then(|c| c.as_u64()).is_some_and(|n| n >= 1);
    edit(paths, |c| c.pcs.entry(pc.to_string()).or_default().speaks = Some(speaks));
    Ok(speaks)
}

/// The phone asks PC `pc` for collection `slug` on behalf of app `app_id` (the sheet's Allow, or Settings > Sync's on):
/// `POST /v1/collections/request`. Answers the consent: pending (the PC asks the person), granted or declined. A
/// collection the PC does not offer (no installed app there syncs it) is refused in one sentence.
pub fn request(paths: &Paths, pc: &str, slug: &str, app_id: &str) -> Result<String, PcCallError> {
    ask(paths, pc, slug, app_id, false)
}

/// COLL-SYNC-12: the person asks again (the sheet's Allow, Settings > Sync's on): like [`request`], and a collection the PC
/// declined before is asked anew there (the PC prompts again). Only a person's tap calls this, never a round.
pub fn request_again(paths: &Paths, pc: &str, slug: &str, app_id: &str) -> Result<String, PcCallError> {
    ask(paths, pc, slug, app_id, true)
}

fn ask(paths: &Paths, pc: &str, slug: &str, app_id: &str, again: bool) -> Result<String, PcCallError> {
    if !collsync::safe_slug(slug) {
        return Err(PcCallError::Refused(format!("{slug:?} is not a collection name")));
    }
    let mut body = serde_json::json!({"slug": slug, "appId": app_id});
    if again {
        body["again"] = true.into();
    }
    let r = pc_call(paths, pc, "POST", "v1/collections/request", Some(&body));
    let consent = match r {
        Ok(v) => v.get("state").and_then(|s| s.as_str()).filter(|s| [PENDING, GRANTED, DECLINED].contains(s)).unwrap_or(PENDING).to_string(),
        Err(PcCallError::Status(404, _)) => return Err(PcCallError::Status(404, "your PC has no app that syncs this; install the app there first".into())),
        Err(e) => return Err(e),
    };
    set_link(paths, pc, slug, |l| {
        l.consent = consent.clone();
        if !app_id.is_empty() {
            l.app_id = app_id.to_string();
        }
        if consent == GRANTED {
            l.next_try = 0;
            l.failures = 0;
        }
    });
    Ok(consent)
}

/// The sheet's "Not now": remembered; the sheet does not ask again for this PC and collection (Settings > Sync can turn it
/// on later through [`request`]).
pub fn not_now(paths: &Paths, pc: &str, slug: &str) {
    set_link(paths, pc, slug, |l| {
        if l.consent == NOT_ASKED {
            l.consent = NOT_NOW.into();
        }
    });
}

/// One round of `slug` with PC `pc`. `force` ("Sync now") ignores the back-off. Only a granted collection moves data; a
/// pending one is asked again first (the PC may have answered since).
pub fn round(paths: &Paths, pc: &str, slug: &str, force: bool, now: u64) -> Outcome {
    round_with(paths, pc, slug, force, now, &Builtin)
}

/// MOD-SYNC-2: the data part of a round (after the PC check and the consent): which records move. The compiled-in engine is
/// [`Builtin`]; the `sync.` module's stepped engine is another. A failure carries the transport error of the PC call that failed,
/// when there was one, so the round can tell "offline" from "turned off on the PC".
pub trait RoundEngine {
    /// One engine round of `slug` with PC `pc`: what it did and the records that need a pick on this link now.
    fn run(&self, paths: &Paths, pc: &str, slug: &str, settings: &collsync::Settings) -> Result<(Report, Vec<String>), (String, Option<PcCallError>)>;
}

/// The compiled-in engine over this device's files and the HTTPS link to the PC.
pub struct Builtin;

impl RoundEngine for Builtin {
    fn run(&self, paths: &Paths, pc: &str, slug: &str, settings: &collsync::Settings) -> Result<(Report, Vec<String>), (String, Option<PcCallError>)> {
        let Some(root) = files_root(paths) else { return Err(("the Files folder of this phone cannot be opened".into(), None)) };
        let lock = replica_lock(paths, slug);
        let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut replica = FileReplica::for_collection(paths, &root, slug, settings.clone(), false).map_err(|e| (e.to_string(), None))?;
        let remote = HttpRemote::new(paths, pc, slug);
        let picked_before = collsync::Replica::link(&mut replica, pc).picked.clone();
        let report = collsync::sync(&mut replica, &remote, pc, settings).map_err(|e| (e.to_string(), remote.last_error()))?;
        // Picks made here that the PC took this round: its link closes the conflict too (a failure is retried next round by the
        // PC's own push check, nothing is lost).
        let link_now = collsync::Replica::link(&mut replica, pc).clone();
        for (id, rev) in &picked_before {
            if !link_now.picked.contains_key(id) && link_now.bases.get(id) == Some(rev) {
                let _ = remote.resolve(id, rev);
            }
        }
        Ok((report, link_now.conflicts.keys().cloned().collect()))
    }
}

/// [`round`] with the data part run by `engine`.
pub fn round_with(paths: &Paths, pc: &str, slug: &str, force: bool, now: u64, engine: &dyn RoundEngine) -> Outcome {
    let o = round_inner(paths, pc, slug, force, now, engine);
    // SYNC-LIVE-1: the round's result in `logs/sync.log` (nothing for a skipped round).
    use collsync::synclog as log;
    let keep = collsync::Settings::load(paths).log_lines;
    if o.pulled > 0 {
        log::append(paths, keep, pc, slug, log::PULL, &format!("{} records", o.pulled));
    }
    if o.pushed > 0 {
        log::append(paths, keep, pc, slug, log::PUSH, &format!("{} records", o.pushed));
    }
    if !o.conflicts.is_empty() {
        log::append(paths, keep, pc, slug, log::CONFLICT, &format!("{} need a pick", o.conflicts.len()));
    }
    if matches!(o.state.as_str(), state::OFFLINE | state::ERROR | state::WRONG_PC | state::OLD_PC | state::UNPAIRED) {
        log::append(paths, keep, pc, slug, log::ERROR, o.message.as_deref().unwrap_or(&o.state));
    }
    o
}

fn round_inner(paths: &Paths, pc: &str, slug: &str, force: bool, now: u64, engine: &dyn RoundEngine) -> Outcome {
    let settings = collsync::Settings::load(paths);
    let link = link_of(paths, pc, slug);
    if !force && link.next_try > now {
        let mut o = Outcome::of(pc, slug, &link);
        o.state = "waiting".into();
        return o;
    }
    if !settings.enabled {
        let l = set_link(paths, pc, slug, |l| {
            l.state = state::DISABLED.into();
            l.message = Some("Sync is off on this phone".into());
        });
        return Outcome::of(pc, slug, &l);
    }
    // The PC speaks collections? (one small call; an old PC gets no data call)
    match check_pc(paths, pc) {
        Ok(true) => {}
        Ok(false) => {
            let l = set_link(paths, pc, slug, |l| {
                l.state = state::OLD_PC.into();
                l.message = Some(OLD_PC_TEXT.into());
                l.last_try = Some(now);
            });
            return Outcome::of(pc, slug, &l);
        }
        Err(e) => {
            let (st, m) = classify(&e);
            return Outcome::of(pc, slug, &failed(paths, pc, slug, st, m, &settings, now));
        }
    }
    let mut consent = link.consent.clone();
    if consent == PENDING {
        match request(paths, pc, slug, &link.app_id) {
            Ok(c) => consent = c,
            Err(PcCallError::Status(404, m)) => {
                let l = set_link(paths, pc, slug, |l| {
                    l.state = state::NO_CONSENT.into();
                    l.message = Some(m);
                });
                return Outcome::of(pc, slug, &l);
            }
            Err(e) => {
                let (st, m) = classify(&e);
                return Outcome::of(pc, slug, &failed(paths, pc, slug, st, m, &settings, now));
            }
        }
    }
    if consent != GRANTED {
        let l = set_link(paths, pc, slug, |l| {
            l.state = state::NO_CONSENT.into();
            l.message = None;
            l.last_try = Some(now);
        });
        return Outcome::of(pc, slug, &l);
    }
    match engine.run(paths, pc, slug, &settings) {
        Ok((report, conflicts)) => {
            let l = set_link(paths, pc, slug, |l| {
                l.state = state::SYNCED.into();
                l.message = None;
                l.last_sync = Some(now);
                l.last_try = Some(now);
                l.failures = 0;
                l.next_try = 0;
            });
            let mut o = Outcome::of(pc, slug, &l);
            fill(&mut o, &report, conflicts);
            o
        }
        Err((message, transport)) => match transport {
            // Granted once, now 404: turned off on the PC (or its share switch). Nothing here is touched; asking again is the way back.
            Some(PcCallError::Status(404, _)) => {
                let l = set_link(paths, pc, slug, |l| {
                    l.consent = OFF.into();
                    l.state = state::NO_CONSENT.into();
                    l.message = Some("Sync of this collection is off on your PC".into());
                    l.last_try = Some(now);
                });
                Outcome::of(pc, slug, &l)
            }
            Some(t) => {
                let (st, m) = classify(&t);
                Outcome::of(pc, slug, &failed(paths, pc, slug, st, m, &settings, now))
            }
            None => Outcome::of(pc, slug, &failed(paths, pc, slug, state::ERROR, message, &settings, now)),
        },
    }
}

fn fill(o: &mut Outcome, r: &Report, conflicts: Vec<String>) {
    o.pulled = r.pulled + r.converged;
    o.pushed = r.pushed;
    o.conflicts = conflicts;
    o.resolved_there = r.resolved_there.clone();
    o.refused = r.refused.clone();
}

// ---- the scheduler ----------------------------------------------------------------------------------------------------------

/// The paired PCs.
fn pcs(paths: &Paths) -> Vec<PcSource> {
    pcsource::pc_sources(paths)
}

/// The links granted on this phone for `slug` (every paired PC with consent granted or pending).
fn linked_pcs(paths: &Paths, slug: &str) -> Vec<String> {
    let c = load(paths);
    pcs(paths).into_iter().map(|s| s.id).filter(|id| c.pcs.get(id).and_then(|p| p.links.get(slug)).is_some_and(|l| l.consent == GRANTED || l.consent == PENDING)).collect()
}

/// One entry of the phone's consent sheet (design section 5.1, step 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetEntry {
    pub pc: String,
    pub pc_name: String,
    pub slug: String,
    pub title: String,
    pub app_id: String,
    /// "<app> wants your PC's <title>. Sync <title> with <PC name>?"
    pub text: String,
}

/// What opening an app does: the sheet to show (collections never asked about, on PCs that speak collections) and the
/// rounds it ran (its granted collections).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppOpen {
    pub sheet: Vec<SheetEntry>,
    pub rounds: Vec<Outcome>,
}

/// The synced collections app `app_id` declares (`sync: true`).
fn synced_of<'r>(registry: &'r BTreeMap<String, Collection>, app_id: &str) -> Vec<(&'r String, &'r Collection)> {
    registry.iter().filter(|(_, c)| c.sync_wanted && c.apps.contains_key(app_id)).collect()
}

/// An app with a synced collection opens: each of its granted collections syncs with each paired PC (back-off kept), and
/// the consent sheet lists what was never asked on a PC that speaks collections. An old PC never gets a sheet entry.
pub fn on_app_open(paths: &Paths, registry: &BTreeMap<String, Collection>, app_id: &str, app_name: &str, now: u64) -> AppOpen {
    on_app_open_with(paths, registry, app_id, app_name, now, &Builtin)
}

/// [`on_app_open`] with the data part of each round run by `engine`.
pub fn on_app_open_with(paths: &Paths, registry: &BTreeMap<String, Collection>, app_id: &str, app_name: &str, now: u64, engine: &dyn RoundEngine) -> AppOpen {
    let mut out = AppOpen { sheet: Vec::new(), rounds: Vec::new() };
    let synced = synced_of(registry, app_id);
    if synced.is_empty() || !collsync::Settings::load(paths).enabled {
        return out;
    }
    for src in pcs(paths) {
        let mut speaks = load(paths).pcs.get(&src.id).and_then(|p| p.speaks);
        for (slug, c) in &synced {
            let link = link_of(paths, &src.id, slug);
            match link.consent.as_str() {
                GRANTED | PENDING => out.rounds.push(round_with(paths, &src.id, slug, false, now, engine)),
                NOT_ASKED => {
                    // Asked once per open while the PC is not known to speak collections (never checked, offline, or an older
                    // PC then). PHONE-SYNC-LIVE-1: a remembered "no" is asked again, so a PC updated since is noticed.
                    if speaks != Some(true) {
                        speaks = Some(check_pc(paths, &src.id).unwrap_or(false));
                    }
                    if speaks == Some(true) {
                        let text = format!("{app_name} wants your PC's {t}. Sync {t} with {pc}?", t = c.title, pc = src.name);
                        out.sheet.push(SheetEntry { pc: src.id.clone(), pc_name: src.name.clone(), slug: slug.to_string(), title: c.title.clone(), app_id: app_id.into(), text });
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// A record of `slug` changed on this phone (an app, an agent, the person in Files): a round runs once the changes have been
/// quiet for `sync.scanDebounceMs` ([`run_due`]).
pub fn local_change(paths: &Paths, slug: &str, now: u64) {
    if collsync::safe_slug(slug) {
        edit(paths, |c| {
            c.dirty.insert(slug.to_string(), now);
        });
    }
}

/// The debounced local changes that are due: one round per linked PC each (back-off kept). A collection whose rounds could
/// not reach a PC stays due, so the change goes out on the next reach.
pub fn run_due(paths: &Paths, now: u64) -> Vec<Outcome> {
    run_due_with(paths, now, &Builtin)
}

/// [`run_due`] with the data part of each round run by `engine`.
pub fn run_due_with(paths: &Paths, now: u64, engine: &dyn RoundEngine) -> Vec<Outcome> {
    let debounce = collsync::Settings::load(paths).scan_debounce_ms;
    let due: Vec<String> = load(paths).dirty.into_iter().filter(|(_, at)| now.saturating_sub(*at) >= debounce).map(|(s, _)| s).collect();
    let mut out = Vec::new();
    for slug in due {
        let mut all_synced = true;
        for pc in linked_pcs(paths, &slug) {
            let o = round_with(paths, &pc, &slug, false, now, engine);
            all_synced &= o.state == state::SYNCED || o.state == state::NO_CONSENT;
            out.push(o);
        }
        if all_synced {
            edit(paths, |c| {
                // A change after `now` keeps it due.
                if c.dirty.get(&slug).is_some_and(|at| *at <= now) {
                    c.dirty.remove(&slug);
                }
            });
        }
    }
    out
}

/// The slug a `pc.collection` notice names (route `collection:<slug>`).
pub fn notice_slug(n: &PcNotice) -> Option<String> {
    if n.notice.kind != NOTICE_KIND {
        return None;
    }
    n.notice.route.as_deref().and_then(|r| r.strip_prefix(NOTICE_ROUTE)).filter(|s| collsync::safe_slug(s)).map(str::to_string)
}

/// The notice job's call (WorkManager, or the "Check every minute" service; COLL-SYNC-6 wires it over JNI): each
/// `pc.collection` notice runs one round of that collection with the PC that sent it, when this phone granted it. One round
/// per (PC, collection) however many notices name it. Other notices are left alone.
pub fn on_notices(paths: &Paths, notices: &[PcNotice], now: u64) -> Vec<Outcome> {
    on_notices_with(paths, notices, now, &Builtin)
}

/// [`on_notices`] with the data part of each round run by `engine`.
pub fn on_notices_with(paths: &Paths, notices: &[PcNotice], now: u64, engine: &dyn RoundEngine) -> Vec<Outcome> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for n in notices {
        if let Some(slug) = notice_slug(n) {
            let key = (n.pc.clone(), slug);
            if !seen.contains(&key) {
                seen.push(key);
            }
        }
    }
    seen.into_iter().filter(|(pc, slug)| link_of(paths, pc, slug).consent == GRANTED).map(|(pc, slug)| round_with(paths, &pc, &slug, false, now, engine)).collect()
}

/// "Sync now": every linked collection (or only `slug`) with every PC, ignoring the back-off.
pub fn sync_now(paths: &Paths, slug: Option<&str>, now: u64) -> Vec<Outcome> {
    sync_now_with(paths, slug, now, &Builtin)
}

/// [`sync_now`] with the data part of each round run by `engine`.
pub fn sync_now_with(paths: &Paths, slug: Option<&str>, now: u64, engine: &dyn RoundEngine) -> Vec<Outcome> {
    let c = load(paths);
    let mut out = Vec::new();
    for src in pcs(paths) {
        let Some(p) = c.pcs.get(&src.id) else { continue };
        for (s, l) in &p.links {
            if slug.is_some_and(|x| x != s) || !(l.consent == GRANTED || l.consent == PENDING) {
                continue;
            }
            out.push(round_with(paths, &src.id, s, true, now, engine));
        }
    }
    out
}

// ---- state for the shell ----------------------------------------------------------------------------------------------------

/// One line of Settings > Sync on the phone (the UI is COLL-SYNC-7).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkView {
    pub pc: String,
    pub pc_name: String,
    pub slug: String,
    /// The collection's title as the installed apps declare it (the slug when no installed app declares it now).
    pub title: String,
    /// The PC speaks collections (`None`: not asked yet). `Some(false)`: show [`OLD_PC_TEXT`].
    pub pc_speaks: Option<bool>,
    #[serde(flatten)]
    pub link: Link,
    /// Records that need a pick on this link.
    pub conflicts: usize,
}

/// Every paired PC crossed with every synced collection the installed apps declare (and every link kept for one no longer
/// declared), with its consent and last round.
pub fn status(paths: &Paths, registry: &BTreeMap<String, Collection>) -> Vec<LinkView> {
    let c = load(paths);
    let root = files_root(paths);
    let settings = collsync::Settings::load(paths);
    let mut out = Vec::new();
    for src in pcs(paths) {
        let entry = c.pcs.get(&src.id).cloned().unwrap_or_default();
        let mut slugs: Vec<String> = registry.iter().filter(|(_, x)| x.sync_wanted).map(|(s, _)| s.clone()).collect();
        for s in entry.links.keys() {
            if !slugs.contains(s) {
                slugs.push(s.clone());
            }
        }
        for slug in slugs {
            let link = entry.links.get(&slug).cloned().unwrap_or_else(|| Link { state: state::IDLE.into(), ..Link::default() });
            let conflicts = root
                .as_ref()
                .and_then(|r| FileReplica::for_collection(paths, r, &slug, settings.clone(), false).ok())
                .map(|mut r| collsync::Replica::link(&mut r, &src.id).conflicts.len())
                .unwrap_or(0);
            let title = registry.get(&slug).map(|x| x.title.clone()).unwrap_or_else(|| slug.clone());
            out.push(LinkView { pc: src.id.clone(), pc_name: src.name.clone(), slug, title, pc_speaks: entry.speaks, link, conflicts });
        }
    }
    out
}

/// Settings > Sync on the phone: turn sync of `slug` with `pc` off (both copies stay; asking again is the way back).
pub fn turn_off(paths: &Paths, pc: &str, slug: &str) {
    set_link(paths, pc, slug, |l| l.consent = OFF.into());
}
