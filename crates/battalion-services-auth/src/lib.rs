// SPDX-License-Identifier: MPL-2.0
//! `DeviceSigned`: the headless Cloud Manager's [`Authorizer`] (design `CLOUD-MANAGER.md` section 4, slice B3).
//!
//! ```text
//! <state>/devices.json   the device set, version + hash chain            (devices)
//! <state>/pairing.json   {codeSha256, expiresAt, attemptsLeft}            (pairing by one-time code)
//! <state>/nonces.json    {"<nonce>": keepUntil}                           (nonces)
//! <state>/audit.jsonl    hash-chained, one line per decision              (audit)
//! sessions               in memory only; die on restart or device removal
//! ```
//!
//! - **Pairing** (section 4.2): [`DeviceSigned::pin_admin`] (`--admin-key`, no code) or [`DeviceSigned::open_pair_code`] +
//!   [`DeviceSigned::pair`] (a 16-symbol code, stored as its sha256, spent by the first attempt right or wrong).
//! - **Sessions** (section 4.3): [`DeviceSigned::session`] answers a random token for a signed challenge.
//! - **Signed commands** (section 4.3): [`Authorizer::authorize`] runs checks 1 to 7 in the design's order, records the
//!   nonce on disk and writes the audit line before it lets the command through. Refusals are audited here too: the
//!   caller does not audit a refusal from this authorizer again.
//! - **Device set** (section 4.4): [`DeviceSigned::plan_devices`] / [`DeviceSigned::apply_devices`] for `devices.add`,
//!   `devices.remove`, `devices.role` and `devices.rotate`, authorized and applied under one lock (two changes signed
//!   against the same set: the second is `plan-changed`). The last admin cannot be removed or demoted.
//! - **API principal** (section 4.7): only [`API_OPS`] (stop, suspend, resume, destroy), a fixed list in code, signed by
//!   the WebServices control key. Without a configured control key (phase B) the API can do nothing.
//! - **Recovery**: [`DeviceSigned::recover`] (host shell only; no wire op reaches it) clears the set and opens a code.

pub mod audit;
pub mod devices;
pub mod limiter;
pub mod nonces;

use audit::{AuditLog, Entry, AUTHORIZED, DONE, REFUSED};
use battalion_host::store;
use battalion_services_api::canonical::{plan_sha256, sha256_hex};
use battalion_services_api::command::{Auth, CommandRequest, Device, Op, PairArgs, PairingState, Proof, Role, RotateArgs, SessionAnswer, SessionArgs};
use battalion_services_api::ids::{valid_subject, valid_token};
use battalion_services_api::message::{self, check_window, normalize_pair_code, SignedFields, PAIR_ALPHABET};
use battalion_services_api::{Authorizer, Principal, Refusal};
use limiter::{Limiter, Verdict};
use devices::{key_fingerprint, signature_holds, valid_device_id, valid_key, valid_name, DeviceSet};
use nonces::NonceStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

pub const PAIRING_FILE: &str = "pairing.json";
/// The audit actor of host-shell actions (`--admin-key`, `recover`).
pub const HOST_SHELL: &str = "host-shell";
/// The limiter source of the calls that name none ([`DeviceSigned::pair`], [`DeviceSigned::session`], the
/// [`Authorizer`] trait): they share one budget.
pub const ANY_SOURCE: &str = "any";

/// The fixed list of what the WebServices API may do alone (section 4.7). Not a setting: neither the API nor a
/// setting can widen it.
pub const API_OPS: [Op; 4] = [Op::ApiStop, Op::ApiSuspend, Op::ApiResume, Op::ApiDestroy];

/// The numbers, each a setting with a default (the `services.*` keys of section 3.3). The headless binary fills them
/// from its settings; the defaults are the design's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `services.applyWindowMs`: how far `at` may be from now (check 5).
    pub apply_window_ms: u64,
    /// `services.sessionMs`: how long a session token lives.
    pub session_ms: u64,
    /// `services.pairCodeTtlMs`: how long a pairing code lives.
    pub pair_code_ttl_ms: u64,
    /// `services.nonceMarginMs`: how long past `at + window` a nonce is kept (clock steps between checks).
    pub nonce_margin_ms: u64,
    /// `services.pairAttempts`: attempts per pairing code (the design: 1, spent right or wrong).
    pub pair_attempts: u32,
    /// `services.maxSessionsPerDevice`: live sessions kept per device; the oldest goes first.
    pub max_sessions_per_device: usize,
    /// `services.unauthAttempts`: per source and window, the `pair` attempts plus refused `session` and signed
    /// requests allowed before the source is refused `rate-limited` (see [`limiter`]).
    pub unauth_attempts: u32,
    /// `services.unauthWindowMs`: the window of `services.unauthAttempts`.
    pub unauth_window_ms: u64,
    /// `services.unauthSources`: sources the limiter remembers at once (bounds its memory).
    pub unauth_sources: usize,
    /// CM-SEC4 (SEC1 item 2) `services.sessionCalls`: authorized calls one session may make per window before it is
    /// refused `rate-limited`. A stolen or runaway session cannot flood the engine or the audit log.
    pub session_calls: u32,
    /// `services.sessionWindowMs`: the window of `services.sessionCalls`.
    pub session_window_ms: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { apply_window_ms: 3_600_000, session_ms: 900_000, pair_code_ttl_ms: 600_000, nonce_margin_ms: 60_000, pair_attempts: 1, max_sessions_per_device: 8, unauth_attempts: 20, unauth_window_ms: 60_000, unauth_sources: 1024, session_calls: 600, session_window_ms: 60_000 }
    }
}

/// The manager's clock (the host clock; tests set their own).
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// The system clock.
pub struct SystemClock;
impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }
}

/// `pairing.json`. Kept (with `attemptsLeft: 0`) after the code is spent, so a restart without `--new-pair-code` does
/// not mint a new code. Absent once paired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingFile {
    pub code_sha256: String,
    pub expires_at: u64,
    pub attempts_left: u32,
}

struct SessionEntry {
    device_id: String,
    expires_at: u64,
    made_at: u64,
}

struct Inner {
    set: DeviceSet,
    nonces: NonceStore,
    audit: AuditLog,
    /// Keyed by sha256(token): the token itself is never kept.
    sessions: HashMap<String, SessionEntry>,
    limiter: Limiter,
    /// CM-SEC4: the budget of authorized calls per live session, keyed by sha256(token).
    session_limiter: Limiter,
}

/// The `DeviceSigned` authorizer. One per manager; every state change runs under its one lock.
pub struct DeviceSigned {
    dir: PathBuf,
    instance_id: String,
    settings: Settings,
    clock: Arc<dyn Clock>,
    /// The WebServices control key's public line (phase D). `None` on your own server: the API can do nothing.
    api_key: Option<String>,
    inner: Mutex<Inner>,
}

fn internal<E>(_: E) -> Refusal {
    Refusal::Internal
}

/// Equal-time compare of two ASCII strings (hashes, tokens).
fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(b)
}

/// A fresh pairing code: 16 symbols of the Crockford-style alphabet (80 bits), `XXXX-XXXX-XXXX-XXXX`.
fn new_pair_code() -> io::Result<String> {
    // 32 symbols: `byte & 31` is unbiased.
    let b = random_bytes::<16>()?;
    let s: Vec<u8> = b.iter().map(|x| PAIR_ALPHABET[(x & 31) as usize]).collect();
    Ok(s.chunks(4).map(|g| String::from_utf8_lossy(g).into_owned()).collect::<Vec<_>>().join("-"))
}

/// A text kept in an audit line only when it passes `ok`; otherwise `fallback` (never the caller's raw bytes).
fn safe(s: &str, ok: fn(&str) -> bool, fallback: &str) -> String {
    if ok(s) {
        s.to_string()
    } else {
        fallback.to_string()
    }
}

impl DeviceSigned {
    /// Opens the authorizer over the state directory (`/state`). Refuses a hand-edited `devices.json` (see
    /// [`DeviceSet::load`]); [`DeviceSigned::recover`] still works on one.
    pub fn open(dir: &Path, instance_id: &str, settings: Settings, clock: Arc<dyn Clock>) -> io::Result<DeviceSigned> {
        if !valid_token(instance_id) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "instanceId is not a valid token"));
        }
        std::fs::create_dir_all(dir)?;
        let inner = Inner { set: DeviceSet::load(dir)?, nonces: NonceStore::open(dir)?, audit: AuditLog::open(dir)?, sessions: HashMap::new(), limiter: Limiter::new(settings.unauth_attempts, settings.unauth_window_ms, settings.unauth_sources), session_limiter: Limiter::new(settings.session_calls, settings.session_window_ms, settings.unauth_sources) };
        Ok(DeviceSigned { dir: dir.to_path_buf(), instance_id: instance_id.into(), settings, clock, api_key: None, inner: Mutex::new(inner) })
    }

    /// Pins the WebServices control key (phase D, from `manager.json`). Refused when the key is not a minisign key.
    pub fn with_api_key(mut self, key: &str) -> io::Result<DeviceSigned> {
        if !valid_key(key) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the control key is not a minisign public key"));
        }
        self.api_key = Some(key.trim().to_string());
        Ok(self)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while holding the lock leaves the state on disk consistent (every write is atomic); go on.
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn now(&self) -> u64 {
        self.clock.now_ms()
    }

    fn keep_until(&self, at: u64) -> u64 {
        at.saturating_add(self.settings.apply_window_ms).saturating_add(self.settings.nonce_margin_ms)
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn pairing_state(&self) -> PairingState {
        if self.lock().set.paired() {
            PairingState::Paired
        } else {
            PairingState::Unpaired
        }
    }

    pub fn device_set_version(&self) -> u64 {
        self.lock().set.version
    }

    /// The device set as it is now (`devices.list`; keys are public).
    pub fn device_set(&self) -> DeviceSet {
        self.lock().set.clone()
    }

    /// The newest audit lines (`audit.list`).
    pub fn audit_tail(&self, limit: usize) -> io::Result<Vec<battalion_services_api::command::AuditLine>> {
        self.lock().audit.tail(limit)
    }

    /// Appends an engine outcome line (`done`, `failed`, `health.rollback`) to the same chain.
    pub fn audit(&self, e: Entry) -> io::Result<()> {
        self.lock().audit.append(e).map(|_| ())
    }

    /// Re-reads `devices.json` (after a host-shell `recover` run by another process) and drops the sessions of devices
    /// no longer in the set.
    pub fn reload(&self) -> io::Result<()> {
        let mut g = self.lock();
        g.set = DeviceSet::load(&self.dir)?;
        g.nonces = NonceStore::open(&self.dir)?;
        g.audit = AuditLog::open(&self.dir)?;
        let set = g.set.clone();
        g.sessions.retain(|_, s| set.get(&s.device_id).is_some());
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn refuse(&self, g: &mut Inner, actor: &str, op: &str, subject: &str, rid: Option<&str>, plan: Option<&str>, r: Refusal) -> Refusal {
        let e = Entry {
            at: self.now(),
            actor: safe(actor, valid_token, "unknown"),
            op: op.into(),
            subject: safe(subject, valid_subject, ""),
            rid: rid.filter(|r| valid_token(r)).map(str::to_string),
            plan_sha256: plan.filter(|p| battalion_services_api::ids::valid_sha256_hex(p)).map(str::to_string),
            outcome: REFUSED.into(),
            refusal: Some(r.code().into()),
        };
        // A refusal whose audit line cannot be written is still a refusal.
        let _ = g.audit.append(e);
        r
    }

    /// The limiter gate in front of an unauthenticated request. `Err` when the source is over budget; the first such
    /// refusal of a window is audited, the rest are not.
    fn gate(&self, g: &mut Inner, source: &str, actor: &str, op: &str) -> Result<(), Refusal> {
        match g.limiter.check(source, self.now()) {
            Verdict::Go => Ok(()),
            Verdict::RefuseAndLog => Err(self.refuse(g, actor, op, "", None, None, Refusal::RateLimited)),
            Verdict::RefuseQuiet => Err(Refusal::RateLimited),
        }
    }

    // ---------------------------------------------------------------- pairing (section 4.2)

    /// `--admin-key <line> --admin-name <name>`: the first admin, pinned at install. Idempotent for the same key (a
    /// restart passes the flag again); `already-paired` when the set holds anything else. `device_id` defaults to
    /// `dev-` + the first 16 hex of the key's fingerprint.
    pub fn pin_admin(&self, key: &str, name: &str, device_id: Option<&str>) -> Result<Device, Refusal> {
        let key = key.trim();
        if !valid_key(key) || !valid_name(name) {
            return Err(Refusal::BadRequest);
        }
        let id = match device_id {
            Some(i) if valid_device_id(i) => i.to_string(),
            Some(_) => return Err(Refusal::BadRequest),
            None => format!("dev-{}", &key_fingerprint(key)[..16]),
        };
        let mut g = self.lock();
        if g.set.paired() {
            return match g.set.devices.iter().find(|d| d.role == Role::Admin && d.key == key) {
                Some(d) => Ok(d.clone()),
                None => Err(Refusal::AlreadyPaired),
            };
        }
        let now = self.now();
        let dev = Device { id: id.clone(), name: name.into(), role: Role::Admin, key: key.into(), added_by: Some(HOST_SHELL.into()), added_at: now, last_seen: None };
        let next = g.set.next(vec![dev.clone()]);
        next.save(&self.dir).map_err(internal)?;
        g.set = next;
        let _ = std::fs::remove_file(self.dir.join(PAIRING_FILE));
        g.audit.append(Entry { at: now, actor: HOST_SHELL.into(), op: "pair".into(), subject: id, outcome: DONE.into(), ..Entry::default() }).map_err(internal)?;
        Ok(dev)
    }

    /// Makes a pairing code when the manager is unpaired: on the first start (no code yet), or always with `force`
    /// (`--new-pair-code`, which needs a shell on the host). Returns the code to print once; only its sha256 is kept.
    /// `None` when paired, or when a code was already made and `force` is off (an expired or spent code is renewed only
    /// with `--new-pair-code`).
    pub fn open_pair_code(&self, force: bool) -> io::Result<Option<String>> {
        let g = self.lock();
        if g.set.paired() {
            return Ok(None);
        }
        let path = self.dir.join(PAIRING_FILE);
        if path.exists() && !force {
            return Ok(None);
        }
        let code = new_pair_code()?;
        let file = PairingFile { code_sha256: sha256_hex(code.as_bytes()), expires_at: self.now().saturating_add(self.settings.pair_code_ttl_ms), attempts_left: self.settings.pair_attempts.max(1) };
        store::write_json(&path, &file)?;
        Ok(Some(code))
    }

    /// `pair`: the first device becomes admin. The code is spent (on disk) before anything else is checked.
    /// Every attempt spends one unit of [`ANY_SOURCE`]'s budget; [`DeviceSigned::pair_from`] names the source.
    pub fn pair(&self, a: &PairArgs) -> Result<Device, Refusal> {
        self.pair_from(ANY_SOURCE, a)
    }

    /// `pair` from `source` (what the transport names the caller). Over budget: `rate-limited`, and the pairing file
    /// is not read, so the attempt neither spends nor tries the code.
    pub fn pair_from(&self, source: &str, a: &PairArgs) -> Result<Device, Refusal> {
        let mut g = self.lock();
        self.gate(&mut g, source, &a.device_id, "pair")?;
        g.limiter.spend(source, self.now());
        let r = self.pair_locked(&mut g, a);
        match r {
            Ok(d) => Ok(d),
            Err(r) => Err(self.refuse(&mut g, &a.device_id, "pair", &a.device_id, None, None, r)),
        }
    }

    fn pair_locked(&self, g: &mut Inner, a: &PairArgs) -> Result<Device, Refusal> {
        if g.set.paired() {
            return Err(Refusal::AlreadyPaired);
        }
        let path = self.dir.join(PAIRING_FILE);
        let mut file: PairingFile = store::read_json(&path).map_err(internal)?.ok_or(Refusal::BadPairCode)?;
        if file.attempts_left == 0 {
            return Err(Refusal::BadPairCode);
        }
        file.attempts_left -= 1;
        store::write_json(&path, &file).map_err(internal)?;
        let now = self.now();
        if now > file.expires_at {
            return Err(Refusal::PairCodeExpired);
        }
        let code = normalize_pair_code(&a.code).ok_or(Refusal::BadPairCode)?;
        if !ct_eq(&sha256_hex(code.as_bytes()), &file.code_sha256) {
            return Err(Refusal::BadPairCode);
        }
        if !valid_device_id(&a.device_id) || !valid_name(&a.name) || !valid_key(&a.key) {
            return Err(Refusal::BadRequest);
        }
        let msg = message::pair_message(&self.instance_id, &code, &a.device_id, a.at, &a.nonce).map_err(|_| Refusal::BadRequest)?;
        if !signature_holds(&a.key, &msg, &a.signature) {
            return Err(Refusal::BadSignature);
        }
        check_window(a.at, now, self.settings.apply_window_ms)?;
        if !g.nonces.fresh(&a.nonce) {
            return Err(Refusal::Replayed);
        }
        g.nonces.record(&a.nonce, self.keep_until(a.at), now).map_err(internal)?;
        let dev = Device { id: a.device_id.clone(), name: a.name.clone(), role: Role::Admin, key: a.key.trim().into(), added_by: None, added_at: now, last_seen: None };
        let next = g.set.next(vec![dev.clone()]);
        next.save(&self.dir).map_err(internal)?;
        g.set = next;
        let _ = std::fs::remove_file(&path);
        g.audit.append(Entry { at: now, actor: dev.id.clone(), op: "pair".into(), subject: dev.id.clone(), outcome: DONE.into(), ..Entry::default() }).map_err(internal)?;
        Ok(dev)
    }

    // ---------------------------------------------------------------- sessions (section 4.3)

    /// `session`: a random token, held in memory only as its sha256, valid `services.sessionMs`.
    pub fn session(&self, a: &SessionArgs) -> Result<SessionAnswer, Refusal> {
        self.session_from(ANY_SOURCE, a)
    }

    /// `session` from `source`: each refusal (unknown device, bad signature...) spends one unit of its budget.
    pub fn session_from(&self, source: &str, a: &SessionArgs) -> Result<SessionAnswer, Refusal> {
        let mut g = self.lock();
        self.gate(&mut g, source, &a.device_id, "session")?;
        match self.session_locked(&mut g, a) {
            Ok(s) => Ok(s),
            Err(r) => Err({
                g.limiter.spend(source, self.now());
                self.refuse(&mut g, &a.device_id, "session", &a.device_id, None, None, r)
            }),
        }
    }

    fn session_locked(&self, g: &mut Inner, a: &SessionArgs) -> Result<SessionAnswer, Refusal> {
        let dev = g.set.get(&a.device_id).ok_or(Refusal::UnknownDevice)?.clone();
        let msg = message::session_message(&self.instance_id, &a.device_id, a.at, &a.nonce).map_err(|_| Refusal::BadRequest)?;
        if !signature_holds(&dev.key, &msg, &a.signature) {
            return Err(Refusal::BadSignature);
        }
        let now = self.now();
        check_window(a.at, now, self.settings.apply_window_ms)?;
        if !g.nonces.fresh(&a.nonce) {
            return Err(Refusal::Replayed);
        }
        g.nonces.record(&a.nonce, self.keep_until(a.at), now).map_err(internal)?;
        let token: String = random_bytes::<32>().map_err(internal)?.iter().map(|b| format!("{b:02x}")).collect();
        let expires_at = now.saturating_add(self.settings.session_ms);
        g.sessions.retain(|_, s| s.expires_at > now);
        let mut mine: Vec<(String, u64)> = g.sessions.iter().filter(|(_, s)| s.device_id == dev.id).map(|(k, s)| (k.clone(), s.made_at)).collect();
        mine.sort_by_key(|(_, at)| *at);
        let max = self.settings.max_sessions_per_device.max(1);
        for (k, _) in mine.iter().take((mine.len() + 1).saturating_sub(max)) {
            g.sessions.remove(k);
        }
        g.sessions.insert(sha256_hex(token.as_bytes()), SessionEntry { device_id: dev.id, expires_at, made_at: now });
        Ok(SessionAnswer { token, expires_at })
    }

    fn check_session(&self, g: &mut Inner, op: Op, token: &str) -> Result<Principal, Refusal> {
        let now = self.now();
        let key = sha256_hex(token.as_bytes());
        let s = g.sessions.get(&key).ok_or(Refusal::NoSession)?;
        if s.expires_at <= now {
            g.sessions.remove(&key);
            return Err(Refusal::NoSession);
        }
        let dev = g.set.get(&s.device_id).ok_or(Refusal::NoSession)?;
        if !dev.role.allows(op) {
            return Err(Refusal::NotAllowed);
        }
        Ok(Principal::Device { id: dev.id.clone(), role: dev.role })
    }

    // ---------------------------------------------------------------- signed commands (section 4.3)

    /// Checks 1 to 7 on `f` (the fields as the device signed them), then records the nonce. `fresh_plan` is the hash
    /// of a fresh plan; `None` fails check 7 (fail closed).
    fn check_signed(&self, g: &mut Inner, f: &SignedFields, signature: &str, fresh_plan: Option<&str>) -> Result<Principal, Refusal> {
        // 1. A paired device.
        let dev = g.set.get(&f.device_id).ok_or(Refusal::UnknownDevice)?.clone();
        // 2. Its role allows the op. `devices.rotate` is signed by the old key itself (section 4.4): only the device
        //    being rotated may sign it, whatever its role.
        let allowed = if f.op == Op::DevicesRotate { f.subject == dev.id } else { dev.role.allows(f.op) };
        if !allowed {
            return Err(Refusal::NotAllowed);
        }
        // 3. The signature holds for that device's key, over the exact fields it signed.
        let msg = f.message().map_err(|_| Refusal::BadRequest)?;
        if !signature_holds(&dev.key, &msg, signature) {
            return Err(Refusal::BadSignature);
        }
        // 4. For this manager.
        if f.instance_id != self.instance_id {
            return Err(Refusal::WrongManager);
        }
        // 5. Inside the window.
        let now = self.now();
        check_window(f.at, now, self.settings.apply_window_ms)?;
        // 6. A new nonce.
        if !g.nonces.fresh(&f.nonce) {
            return Err(Refusal::Replayed);
        }
        // 7. What the device saw is what would happen now.
        match fresh_plan {
            Some(p) if ct_eq(p, &f.plan_sha256) => {}
            _ => return Err(Refusal::PlanChanged),
        }
        g.nonces.record(&f.nonce, self.keep_until(f.at), now).map_err(internal)?;
        Ok(Principal::Device { id: dev.id, role: dev.role })
    }

    fn accept(&self, g: &mut Inner, p: &Principal, op: Op, subject: &str, rid: Option<&str>, plan: Option<&str>) -> Result<(), Refusal> {
        let e = Entry { at: self.now(), actor: p.actor(), op: op.name().into(), subject: subject.into(), rid: rid.map(str::to_string), plan_sha256: plan.map(str::to_string), outcome: AUTHORIZED.into(), refusal: None };
        // The audit line is written before the action runs; no line, no action.
        g.audit.append(e).map(|_| ()).map_err(internal)
    }

    /// Checks a signed message given as its full text (when a device sends the text it signed). Unlike
    /// [`Authorizer::authorize`], which rebuilds the fields for this manager, this can tell `wrong-manager` from
    /// `bad-signature`. The caller acts on the returned fields only.
    pub fn authorize_message(&self, text: &str, signature: &str, fresh_plan: Option<&str>) -> Result<(Principal, SignedFields), Refusal> {
        let mut g = self.lock();
        self.gate(&mut g, ANY_SOURCE, "unknown", "message")?;
        let f = match SignedFields::parse(text) {
            Ok(f) => f,
            Err(_) => {
                g.limiter.spend(ANY_SOURCE, self.now());
                return Err(self.refuse(&mut g, "unknown", "message", "", None, None, Refusal::BadRequest));
            }
        };
        match self.check_signed(&mut g, &f, signature, fresh_plan).and_then(|p| self.accept(&mut g, &p, f.op, &f.subject, Some(&f.rid), Some(&f.plan_sha256)).map(|_| p)) {
            Ok(p) => Ok((p, f)),
            Err(r) => Err({
                g.limiter.spend(ANY_SOURCE, self.now());
                self.refuse(&mut g, &f.device_id, f.op.name(), &f.subject, Some(&f.rid), Some(&f.plan_sha256), r)
            }),
        }
    }

    fn authorize_locked(&self, g: &mut Inner, cmd: &CommandRequest, proof: &Proof, fresh_plan: Option<&str>) -> Result<Principal, Refusal> {
        let op = cmd.op()?;
        match (op.auth(), proof) {
            (Auth::Internal, _) => Err(Refusal::InternalOp),
            // hello, pair and session are answered by their own calls, never through authorize.
            (Auth::None | Auth::PairCode | Auth::DeviceChallenge, _) => Err(Refusal::BadRequest),
            // The API's fixed list, and only with the control key.
            (Auth::ApiControlKey, Proof::Api { rid, at, nonce, signature }) => self.check_api(g, op, &cmd.subject, rid, *at, nonce, signature),
            (Auth::ApiControlKey, _) => Err(Refusal::NotAllowed),
            (_, Proof::Api { .. }) => Err(Refusal::NotAllowed),
            (Auth::Session | Auth::SessionUnlocked, Proof::Session { token }) => {
                let p = self.check_session(g, op, token)?;
                if op.kind() == battalion_services_api::command::Kind::Write {
                    self.accept(g, &p, op, &cmd.subject, None, None)?;
                }
                Ok(p)
            }
            (Auth::Session | Auth::SessionUnlocked, _) => Err(Refusal::NoSession),
            (Auth::Signed | Auth::SignedAdmin, Proof::Signed { signature, rid, .. }) => {
                let f = SignedFields::from_request(&self.instance_id, cmd)?;
                let p = self.check_signed(g, &f, signature, fresh_plan)?;
                self.accept(g, &p, op, &cmd.subject, Some(rid), Some(&f.plan_sha256))?;
                Ok(p)
            }
            (Auth::Signed | Auth::SignedAdmin, _) => Err(Refusal::SignatureRequired),
        }
    }

    fn audit_refusal_for(&self, g: &mut Inner, cmd: &CommandRequest, proof: &Proof, r: Refusal) -> Refusal {
        let op = cmd.op().map(|o| o.name()).unwrap_or("unknown");
        let (actor, rid): (String, Option<String>) = match proof {
            Proof::Signed { device_id, rid, .. } => (device_id.clone(), Some(rid.clone())),
            Proof::Api { rid, .. } => ("api".into(), Some(rid.clone())),
            Proof::Session { token } => (g.sessions.get(&sha256_hex(token.as_bytes())).map(|s| s.device_id.clone()).unwrap_or_else(|| "unknown".into()), None),
            Proof::None => ("unknown".into(), None),
        };
        self.refuse(g, &actor, op, &cmd.subject, rid.as_deref(), cmd.plan_sha256.as_deref(), r)
    }

    // ---------------------------------------------------------------- the API principal (section 4.7)

    #[allow(clippy::too_many_arguments)]
    fn check_api(&self, g: &mut Inner, op: Op, subject: &str, rid: &str, at: u64, nonce: &str, signature: &str) -> Result<Principal, Refusal> {
        if !API_OPS.contains(&op) {
            return Err(Refusal::NotAllowed);
        }
        let key = self.api_key.as_deref().ok_or(Refusal::NotAllowed)?;
        let msg = message::api_message(&self.instance_id, rid, op, subject, at, nonce).map_err(|_| Refusal::BadRequest)?;
        if !signature_holds(key, &msg, signature) {
            return Err(Refusal::BadSignature);
        }
        let now = self.now();
        check_window(at, now, self.settings.apply_window_ms)?;
        if !g.nonces.fresh(nonce) {
            return Err(Refusal::Replayed);
        }
        g.nonces.record(nonce, self.keep_until(at), now).map_err(internal)?;
        self.accept(g, &Principal::Api, op, subject, Some(rid), None)?;
        Ok(Principal::Api)
    }

    // ---------------------------------------------------------------- the device set (section 4.4)

    fn device_plan_value(set: &DeviceSet, op: Op, subject: &str, args: &Value) -> Value {
        json!({"op": op.name(), "subject": subject, "args": args, "deviceSetVersion": set.version, "setHash": set.set_hash})
    }

    /// `plan` for a device-set op: what the admin is shown and signs. It names the current set version and hash, so a
    /// change signed against an older set is `plan-changed`. Checks the args the same way the apply does.
    pub fn plan_devices(&self, cmd: &CommandRequest) -> Result<(Value, String), Refusal> {
        let g = self.lock();
        let op = cmd.op()?;
        Self::next_set(&g.set, op, &cmd.subject, &cmd.args, None, &self.instance_id, None, self.now())?;
        let v = Self::device_plan_value(&g.set, op, &cmd.subject, &cmd.args);
        let h = plan_sha256(&v);
        Ok((v, h))
    }

    /// `devices.add` / `devices.remove` / `devices.role` / `devices.rotate`: authorized (an admin's signature; for
    /// rotate, the old key's) and applied under one lock. Returns the new set.
    pub fn apply_devices(&self, cmd: &CommandRequest, proof: &Proof) -> Result<DeviceSet, Refusal> {
        let mut g = self.lock();
        self.gate(&mut g, ANY_SOURCE, "unknown", cmd.op().map(|o| o.name()).unwrap_or("unknown"))?;
        let r = self.apply_devices_locked(&mut g, cmd, proof);
        r.map_err(|r| {
            g.limiter.spend(ANY_SOURCE, self.now());
            self.audit_refusal_for(&mut g, cmd, proof, r)
        })
    }

    fn apply_devices_locked(&self, g: &mut Inner, cmd: &CommandRequest, proof: &Proof) -> Result<DeviceSet, Refusal> {
        let op = cmd.op()?;
        if !matches!(op, Op::DevicesAdd | Op::DevicesRemove | Op::DevicesRole | Op::DevicesRotate) {
            return Err(Refusal::BadRequest);
        }
        let fresh = plan_sha256(&Self::device_plan_value(&g.set, op, &cmd.subject, &cmd.args));
        let p = self.authorize_locked(g, cmd, proof, Some(&fresh))?;
        let Principal::Device { id: signer, .. } = &p else { return Err(Refusal::NotAllowed) };
        let at = match proof {
            Proof::Signed { at, .. } => *at,
            _ => return Err(Refusal::SignatureRequired),
        };
        let now = self.now();
        let next = Self::next_set(&g.set, op, &cmd.subject, &cmd.args, Some(signer), &self.instance_id, Some(at), now)?;
        next.save(&self.dir).map_err(internal)?;
        g.set = next;
        // A removed or re-keyed device loses its sessions at once.
        if matches!(op, Op::DevicesRemove | Op::DevicesRotate) {
            let gone = cmd.subject.clone();
            g.sessions.retain(|_, s| s.device_id != gone);
        }
        g.audit
            .append(Entry { at: now, actor: p.actor(), op: op.name().into(), subject: cmd.subject.clone(), rid: None, plan_sha256: Some(fresh), outcome: DONE.into(), refusal: None })
            .map_err(internal)?;
        Ok(g.set.clone())
    }

    /// The set after a device-set op, or the refusal. `signer` and `at` are known on apply (`None` on plan).
    #[allow(clippy::too_many_arguments)]
    fn next_set(set: &DeviceSet, op: Op, subject: &str, args: &Value, signer: Option<&str>, instance_id: &str, at: Option<u64>, now: u64) -> Result<DeviceSet, Refusal> {
        let mut devices = set.devices.clone();
        match op {
            Op::DevicesAdd => {
                #[derive(Deserialize)]
                struct Add {
                    id: String,
                    name: String,
                    role: Role,
                    key: String,
                }
                let a: Add = serde_json::from_value(args.clone()).map_err(|_| Refusal::BadRequest)?;
                let key = a.key.trim();
                if a.id != subject || !valid_device_id(&a.id) || !valid_name(&a.name) || !valid_key(key) {
                    return Err(Refusal::BadRequest);
                }
                if devices.iter().any(|d| d.id == a.id || d.key == key) {
                    return Err(Refusal::BadRequest);
                }
                devices.push(Device { id: a.id, name: a.name, role: a.role, key: key.into(), added_by: signer.map(str::to_string), added_at: now, last_seen: None });
            }
            Op::DevicesRemove => {
                let i = devices.iter().position(|d| d.id == subject).ok_or(Refusal::BadRequest)?;
                if devices[i].role == Role::Admin && set.admins() <= 1 {
                    return Err(Refusal::LastAdmin);
                }
                devices.remove(i);
            }
            Op::DevicesRole => {
                #[derive(Deserialize)]
                struct R {
                    role: Role,
                }
                let r: R = serde_json::from_value(args.clone()).map_err(|_| Refusal::BadRequest)?;
                let d = devices.iter_mut().find(|d| d.id == subject).ok_or(Refusal::BadRequest)?;
                if d.role == Role::Admin && r.role != Role::Admin && set.admins() <= 1 {
                    return Err(Refusal::LastAdmin);
                }
                d.role = r.role;
            }
            Op::DevicesRotate => {
                let r: RotateArgs = serde_json::from_value(args.clone()).map_err(|_| Refusal::BadRequest)?;
                let new_key = r.new_key.trim();
                if r.id != subject || !valid_key(new_key) {
                    return Err(Refusal::BadRequest);
                }
                if devices.iter().any(|d| d.key == new_key) {
                    return Err(Refusal::BadRequest);
                }
                let d = devices.iter_mut().find(|d| d.id == subject).ok_or(Refusal::BadRequest)?;
                if let Some(at) = at {
                    let msg = message::rotate_message(instance_id, &r.id, &key_fingerprint(&d.key), at).map_err(|_| Refusal::BadRequest)?;
                    if !signature_holds(new_key, &msg, &r.new_key_signature) {
                        return Err(Refusal::BadSignature);
                    }
                }
                d.key = new_key.into();
            }
            _ => return Err(Refusal::BadRequest),
        }
        Ok(set.next(devices))
    }

    // ---------------------------------------------------------------- recovery (section 4.4)

    /// Host-shell `recover --new-pair-code`: clears the device set (audited as `recover` by `host-shell`), drops every
    /// session and returns a fresh pairing code to print once. No wire op reaches this: it needs a root shell on the
    /// host, which already controls the socket. Works on a hand-edited `devices.json` too.
    pub fn recover(dir: &Path, settings: &Settings, clock: &dyn Clock) -> io::Result<String> {
        std::fs::create_dir_all(dir)?;
        let now = clock.now_ms();
        let set = DeviceSet::load_unchecked(dir)?;
        let next = set.next(Vec::new());
        next.save(dir)?;
        let code = new_pair_code()?;
        let file = PairingFile { code_sha256: sha256_hex(code.as_bytes()), expires_at: now.saturating_add(settings.pair_code_ttl_ms), attempts_left: settings.pair_attempts.max(1) };
        store::write_json(&dir.join(PAIRING_FILE), &file)?;
        AuditLog::open(dir)?.append(Entry { at: now, actor: HOST_SHELL.into(), op: "recover".into(), outcome: DONE.into(), ..Entry::default() })?;
        Ok(code)
    }
}

impl DeviceSigned {
    /// [`Authorizer::authorize`] from `source`: each refusal spends one unit of its budget; over budget, the command is
    /// refused `rate-limited` before any check.
    pub fn authorize_from(&self, source: &str, cmd: &CommandRequest, proof: &Proof, plan_sha256: Option<&str>) -> Result<Principal, Refusal> {
        let mut g = self.lock();
        let op = cmd.op().map(|o| o.name()).unwrap_or("unknown");
        self.gate(&mut g, source, "unknown", op)?;
        // CM-SEC4: a live session over its call budget is refused before any work, with one audit line per window. An
        // unknown or expired token is not counted here: it fails below and spends the unauthenticated budget.
        let session_key = match proof {
            Proof::Session { token } => Some(sha256_hex(token.as_bytes())).filter(|k| g.sessions.get(k).is_some_and(|s| s.expires_at > self.now())),
            _ => None,
        };
        if let Some(k) = &session_key {
            match g.session_limiter.check(k, self.now()) {
                Verdict::Go => {}
                Verdict::RefuseAndLog => return Err(self.audit_refusal_for(&mut g, cmd, proof, Refusal::RateLimited)),
                Verdict::RefuseQuiet => return Err(Refusal::RateLimited),
            }
        }
        match self.authorize_locked(&mut g, cmd, proof, plan_sha256) {
            Ok(p) => {
                if let Some(k) = &session_key {
                    g.session_limiter.spend(k, self.now());
                }
                Ok(p)
            }
            Err(r) => {
                g.limiter.spend(source, self.now());
                Err(self.audit_refusal_for(&mut g, cmd, proof, r))
            }
        }
    }
}

impl Authorizer for DeviceSigned {
    /// Shares [`ANY_SOURCE`]'s budget; a transport that knows its caller uses [`DeviceSigned::authorize_from`].
    fn authorize(&self, cmd: &CommandRequest, proof: &Proof, plan_sha256: Option<&str>) -> Result<Principal, Refusal> {
        self.authorize_from(ANY_SOURCE, cmd, proof, plan_sha256)
    }
}

#[cfg(test)]
mod tests;
