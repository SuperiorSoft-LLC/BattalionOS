// SPDX-License-Identifier: MPL-2.0
//! SERVER-KIT-1 (docs/server-install.md, "From your desktop"): "Add a server". This computer gets the server kit (from its own update
//! source, or the one it carries), checks its signature, sends it over SSH ([`battalion_server_setup`]), and pairs with the server by
//! the link the installer answers. Nothing is typed on the server.
//!
//! One command, `os_server_setup {step}`:
//! - `state` (`check`: read the update source): the kit there is, this computer's SSH key, the person's job.
//! - `key` (`address`, `port`): the server's identity, to confirm. Nothing is sent.
//! - `start` (`address`, `port`, `user`, `fingerprint`, `domain`, `signIn`: `key`, `agent` or `password`, `password`)
//! - `cancel` (until the installer starts), `pair` (again, with the link that is there), `forget` (`address`, `port`: its old identity).
//! - `save` (picks a folder): the kit as files, and the one line that runs it by hand.
//!
//! The person's SSH key files are never read: the OS's own key lives in the keystore, an agent signs for itself, and a password lives
//! in the memory of its job. At the desktop only: a server's password is not typed into a browser page.

use battalion_host::armory::osupdate::{OsFeed, OsUpdate};
use battalion_host::armory::sent::SentSigs;
use battalion_host::osupdate::{short_error, SERVER_PLATFORM_KEY};
use battalion_host::serverkit::{self, About, ABOUT_FILE, INSTALLER};
use battalion_host::shell::{Pick, ShellApi, ShellCtx, ShellError};
use battalion_host::Transport;
use battalion_server_setup::{host_key, run, valid_domain, Job, Kit, Limits, Step, Watch};
use battalion_ssh::{KnownHosts, SignError, SshAuth, SshPassword, SshTarget, VaultSshSigner};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

/// The os.json section.
pub const SECTION: &str = "serverSetup";
/// The folder of a kit the program carries, beside it. It holds the package and its `kit.json`.
pub const KIT_DIR: &str = "server-kit";
/// The keystore's scope and name of this computer's key for servers, and the folder of the servers' identities.
const VAULT_SCOPE: &str = "serversetup";
const KEY_NAME: &str = "ssh";
const KNOWN_DIR: &str = "server-setup";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub connect_ms: u64,
    pub command_ms: u64,
    pub send_ms: u64,
    pub install_ms: u64,
    pub reconnect_ms: u64,
    pub poll_ms: u64,
    /// How many of the installer's last lines the page shows.
    pub max_lines: usize,
    /// The kit this computer carries, when it is not [`KIT_DIR`] beside the program.
    pub kit_dir: Option<PathBuf>,
    /// Another certificate authority for the server's name than Let's Encrypt (its https directory), and the PEM file of its root.
    pub acme_directory: Option<String>,
    pub acme_root: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        let l = Limits::default();
        let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        Settings {
            connect_ms: ms(l.connect),
            command_ms: ms(l.command),
            send_ms: ms(l.send),
            install_ms: ms(l.install),
            reconnect_ms: ms(l.reconnect),
            poll_ms: ms(l.poll),
            max_lines: 200,
            kit_dir: None,
            acme_directory: None,
            acme_root: None,
        }
    }
}

impl Settings {
    fn limits(&self) -> Limits {
        let d = Duration::from_millis;
        Limits { connect: d(self.connect_ms), command: d(self.command_ms), send: d(self.send_ms), install: d(self.install_ms), reconnect: d(self.reconnect_ms), poll: d(self.poll_ms) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Fail {
    code: String,
    text: String,
}

impl Fail {
    fn new(code: &str, text: impl Into<String>) -> Fail {
        Fail { code: code.into(), text: text.into() }
    }
}

/// The one job of this computer, as its page sees it. The pairing link is not in it.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Seen {
    /// `install` or `save`.
    kind: &'static str,
    host: String,
    port: u16,
    domain: String,
    /// `kit`, `signing-in`, `looking`, `sending`, `checking`, `installing`, `pairing`, `done`.
    step: &'static str,
    percent: Option<u64>,
    lines: VecDeque<String>,
    running: bool,
    can_cancel: bool,
    /// The installer is done and only the pairing is missing: `pair` tries it again.
    can_pair: bool,
    error: Option<Fail>,
    /// The paired computer.
    peer: Option<Value>,
    /// `save`: the folder, and the line for the server.
    saved: Option<Value>,
}

#[derive(Default)]
struct Now {
    /// Counts the jobs, so a job that was replaced writes nothing.
    n: u64,
    uid: String,
    seen: Seen,
    cancelled: bool,
    link: Option<String>,
}

/// The kit that was found: where it comes from.
enum Found {
    Here { about: About, file: PathBuf },
    Source { offer: Box<OsUpdate> },
}

impl Found {
    fn version(&self) -> &str {
        match self {
            Found::Here { about, .. } => &about.version,
            Found::Source { offer } => &offer.version,
        }
    }
    /// In bytes; 0 = not known before the download.
    fn size(&self) -> u64 {
        match self {
            Found::Here { file, .. } => std::fs::metadata(file).map_or(0, |m| m.len()),
            Found::Source { offer } => offer.size,
        }
    }
}

#[derive(Default)]
pub struct Desk {
    now: Mutex<Now>,
    /// One download or check of the kit at a time.
    kit: Mutex<()>,
}

/// The desk of this process.
pub fn global() -> &'static Arc<Desk> {
    static DESK: OnceLock<Arc<Desk>> = OnceLock::new();
    DESK.get_or_init(Default::default)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn refuse<T>(code: &str, text: impl Into<String>) -> Result<T, ShellError> {
    Err(ShellError::new(code, text))
}

fn text<'a>(args: &'a Value, name: &str) -> &'a str {
    args.get(name).and_then(Value::as_str).map(str::trim).unwrap_or_default()
}

/// A host and a port as the person gave them.
fn address(args: &Value) -> Result<(String, u16), ShellError> {
    let host = text(args, "address");
    if host.is_empty() || host.len() > 253 || host.starts_with('-') || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.:".contains(&b)) {
        return refuse("bad_args", "give the server's address: a name or an IP address");
    }
    let port = match args.get("port") {
        None | Some(Value::Null) => 22,
        Some(p) => match p.as_u64().and_then(|p| u16::try_from(p).ok()) {
            Some(p) if p > 0 => p,
            _ => return refuse("bad_args", "the SSH port is a number from 1 to 65535"),
        },
    };
    Ok((host.to_string(), port))
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| format!("SSH cannot start: {e}"))
}

/// The one line for someone who copies the kit by hand. The checksum comes first: the installer is taken out of a checked file.
pub fn by_hand(file: &str, sha256: &str, domain: &str) -> String {
    let domain = if valid_domain(domain) { domain } else { "<the server's name>" };
    format!("echo '{sha256}  {file}' | sha256sum -c - && tar -xzf {file} ./{INSTALLER} && sudo sh {INSTALLER} --bundle {file} --sha256 {sha256} --domain {domain}")
}

impl Desk {
    pub fn call(self: &Arc<Self>, api: &ShellApi, ctx: &ShellCtx, args: &mut Value) -> Result<Value, ShellError> {
        if ctx.transport != Transport::Local {
            return refuse("denied", "a server is added at the desktop itself, never from a browser");
        }
        let settings: Settings = battalion_app_api::settings::section(&api.core.paths.os_json(), SECTION);
        let uid = ctx.principal.uid.as_str().to_string();
        match text(args, "step").to_string().as_str() {
            "state" => Ok(self.state(api, ctx, &settings, args.get("check").and_then(Value::as_bool).unwrap_or(false))),
            "key" => {
                let (host, port) = address(args)?;
                let known = self.known(api, ctx);
                // An empty folder: the question is what the server shows, not whether it is known.
                let nothing = known.join("none");
                let target = SshTarget { host: host.clone(), port, user: "root".into() };
                let key = runtime()?.block_on(host_key(&target, &nothing, &settings.limits())).map_err(|s| ShellError::new(s.code, s.text))?;
                Ok(json!({"address": host, "port": port, "algorithm": key.algorithm, "fingerprint": key.fingerprint}))
            }
            "forget" => {
                let (host, port) = address(args)?;
                let n = KnownHosts::in_dir(self.known(api, ctx)).forget(&host, port).map_err(|e| ShellError::new("failed", e.to_string()))?;
                Ok(json!({"forgotten": n > 0}))
            }
            "start" => {
                // The password leaves the arguments at once.
                let password = match args.get_mut("password").map(Value::take) {
                    Some(Value::String(p)) => SshPassword::new(p),
                    _ => SshPassword::new(String::new()),
                };
                let (host, port) = address(args)?;
                let (user, domain, fingerprint) = (text(args, "user"), text(args, "domain").to_ascii_lowercase(), text(args, "fingerprint"));
                if user.is_empty() || user.len() > 64 || user.starts_with('-') || user.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return refuse("bad_args", "give the user to sign in as (often root)");
                }
                if !valid_domain(&domain) {
                    return refuse("bad_args", "give the server's own name, like os.example.com. It must point to the server already");
                }
                if !fingerprint.starts_with("SHA256:") {
                    return refuse("bad_args", "confirm the server's identity first");
                }
                let vault = api.core.vault.for_user(&ctx.principal.uid);
                let st = vault.status();
                if !st.exists {
                    return refuse("no_vault", "create your keystore first (Settings > Keystore): the pairing secret is kept there");
                }
                if !st.unlocked {
                    return refuse("locked", "unlock your keystore first: the pairing secret is kept there");
                }
                let auth = match text(args, "signIn") {
                    "password" if password.is_empty() => return refuse("bad_args", "type the password of the server"),
                    "password" => SshAuth::Password(password),
                    "agent" => SshAuth::Agent(None),
                    "key" => {
                        let name = vault.os_scope(VAULT_SCOPE).and_then(|s| s.vault_name(KEY_NAME)).map_err(|e| ShellError::new("failed", e.to_string()))?;
                        SshAuth::Key(Arc::new(VaultSshSigner::new(vault.keystore(), &name).map_err(|e| match e {
                            SignError::Locked => ShellError::new("locked", "unlock your keystore first: this computer's key is in it"),
                            SignError::Failed(m) => ShellError::new("failed", m),
                        })?))
                    }
                    _ => return refuse("bad_args", "choose how to sign in: this computer's key, your SSH agent, or a password"),
                };
                let acme = match &settings.acme_directory {
                    None => None,
                    Some(dir) => {
                        let root = settings.acme_root.as_ref().map(std::fs::read_to_string).transpose();
                        Some((dir.clone(), root.map_err(|e| ShellError::new("failed", format!("serverSetup.acmeRoot cannot be read: {e}")))?))
                    }
                };
                let target = SshTarget { host: host.clone(), port, user: user.to_string() };
                let (fingerprint, known) = (fingerprint.to_string(), self.known(api, ctx));
                let seen = Seen { kind: "install", host, port, domain: domain.clone(), can_cancel: true, ..Seen::default() };
                self.begin(api, uid, seen, move |desk, api, n| {
                    let (about, kit) = desk.kit(&api, &settings, n)?;
                    let about = serde_json::to_string(&about).map_err(|e| Fail::new("kit", e.to_string()))?;
                    let job = Job { target, auth, fingerprint, kit: Kit { file: kit.1, about, sha256: kit.0.sha256, size: kit.0.size }, domain, acme };
                    let watch = Arc::new(Heard { desk: desk.clone(), n, max_lines: settings.max_lines });
                    let rt = runtime().map_err(|e| Fail::new("connection", e))?;
                    let link = rt.block_on(run(&job, &known, &settings.limits(), watch)).map_err(|s| Fail::new(s.code, s.text))?;
                    // The password and the SSH sign-in end here.
                    drop(job);
                    lock(&desk.now).link = Some(link);
                    desk.pair(&api, n)
                })
            }
            "pair" => {
                let g = lock(&self.now);
                if g.uid != uid || g.link.is_none() || g.seen.running {
                    return refuse("bad_args", "there is nothing to pair with: add the server again");
                }
                let (link, seen) = (g.link.clone(), Seen { error: None, can_pair: false, can_cancel: false, ..g.seen.clone() });
                drop(g);
                self.begin(api, uid, seen, move |desk, api, n| {
                    lock(&desk.now).link = link;
                    desk.pair(&api, n)
                })
            }
            "save" => {
                let what = Pick::Folder { title: "Save the server kit".into() };
                let Some(dir) = api.pick(&ctx.label, &what)? else { return Ok(json!({"started": false})) };
                let domain = text(args, "domain").to_ascii_lowercase();
                let seen = Seen { kind: "save", can_cancel: false, ..Seen::default() };
                self.begin(api, uid, seen, move |desk, api, n| {
                    let (about, (kit, file)) = desk.kit(&api, &settings, n)?;
                    let saved = save(&about, &file, Path::new(&dir)).map_err(|e| Fail::new("save", format!("The server kit could not be saved: {e}.")))?;
                    desk.on(n, |s| s.saved = Some(json!({"folder": dir, "file": saved, "command": by_hand(&saved, &kit.sha256, &domain)})));
                    Ok(())
                })
            }
            "cancel" => {
                let mut g = lock(&self.now);
                let may = g.uid == uid && g.seen.running && g.seen.can_cancel;
                g.cancelled |= may;
                Ok(json!({"ok": may}))
            }
            other => refuse("bad_args", format!("unknown step '{other}' (state, key, start, cancel, pair, forget, save)")),
        }
    }

    fn known(&self, api: &ShellApi, ctx: &ShellCtx) -> PathBuf {
        api.core.paths.system().as_user(&ctx.principal.uid).ssh_dir(KNOWN_DIR)
    }

    fn state(&self, api: &ShellApi, ctx: &ShellCtx, settings: &Settings, check: bool) -> Value {
        let vault = api.core.vault.for_user(&ctx.principal.uid);
        // Made on first use, which needs the keystore open; the public half is for the server's authorized_keys.
        let key = vault.os_scope(VAULT_SCOPE).and_then(|s| s.ensure_key(KEY_NAME, battalion_host::keyvault::KeyUse::Ssh)).ok();
        let (kit, note) = if check {
            match find(api, settings) {
                Ok((f, note)) => {
                    // SERVER-KIT-2: an older kit works (the server is updated from here later), and is said.
                    let own = packages(api).map(|p| p.version).unwrap_or_default();
                    let older = battalion_host::peerupdate::newer(&own, f.version()).then_some(own);
                    (Some(json!({"version": f.version(), "here": matches!(f, Found::Here { .. }), "size": f.size(), "olderThan": older})), note)
                }
                Err(e) => (None, Some(e)),
            }
        } else {
            (None, None)
        };
        let st = vault.status();
        let g = lock(&self.now);
        let mine = g.uid == ctx.principal.uid.as_str();
        json!({
            "keystore": if !st.exists { "none" } else if st.unlocked { "open" } else { "locked" },
            "key": key,
            "kit": kit,
            "note": note,
            "job": if g.n > 0 && mine { json!(g.seen) } else { Value::Null },
            "busy": g.seen.running && !mine,
        })
    }

    /// Start a job on its own thread, unless one runs.
    fn begin(self: &Arc<Self>, api: &ShellApi, uid: String, seen: Seen, work: impl FnOnce(&Arc<Desk>, Arc<ShellApi>, u64) -> Result<(), Fail> + Send + 'static) -> Result<Value, ShellError> {
        let api = api.arc().ok_or_else(|| ShellError::new("failed", "BattalionOS is closing"))?;
        let n = {
            let mut g = lock(&self.now);
            if g.seen.running {
                return refuse("busy", "this computer is already setting up a server");
            }
            let n = g.n + 1;
            *g = Now { n, uid, seen: Seen { step: "kit", percent: None, running: true, ..seen }, cancelled: false, link: None };
            n
        };
        let desk = self.clone();
        let spawned = std::thread::Builder::new().name("server-setup".into()).spawn(move || {
            // A panic must not leave a job that runs forever.
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&desk, api, n)));
            let r = r.unwrap_or_else(|_| Err(Fail::new("failed", "Adding the server stopped with a fault in BattalionOS. Try again; the installer can run twice.")));
            let has_link = lock(&desk.now).link.is_some();
            desk.on(n, |s| {
                (s.running, s.can_cancel, s.percent) = (false, false, None);
                match r {
                    Ok(()) => s.step = "done",
                    Err(e) => (s.error, s.can_pair) = (Some(e), has_link),
                }
            });
        });
        if let Err(e) = spawned {
            lock(&self.now).seen.running = false;
            return refuse("failed", format!("the work could not start: {e}"));
        }
        Ok(json!({"started": true}))
    }

    /// Change what the page sees of job `n`.
    fn on(&self, n: u64, f: impl FnOnce(&mut Seen)) {
        let mut g = lock(&self.now);
        if g.n == n {
            f(&mut g.seen);
        }
    }

    fn cancelled(&self, n: u64) -> bool {
        let g = lock(&self.now);
        g.n != n || g.cancelled
    }

    /// The kit, checked, on this computer.
    fn kit(&self, api: &ShellApi, settings: &Settings, n: u64) -> Result<(About, (serverkit::Kit, PathBuf)), Fail> {
        let _one = lock(&self.kit);
        let bad = |e: String| Fail::new("kit", format!("{}.", e.trim_end_matches('.')));
        let (found, _) = find(api, settings).map_err(bad)?;
        let feed = OsFeed { platform: SERVER_PLATFORM_KEY.into(), ..packages(api).map_err(bad)?.feed };
        let trust = &api.core.paths;
        // SERVER-KIT-2: what the source says the kit is. The signature decides; this finds a source whose files do not belong together.
        let (about, file, named) = match found {
            Found::Here { about, file } => (about, file, String::new()),
            Found::Source { offer } => {
                let about = About { version: offer.version.clone(), sigs: SentSigs::of_os(&offer) };
                let dir = trust.system_file(KIT_DIR);
                let file = dir.join(file_name(&about.version));
                // The one of the last time, if it is still whole.
                if serverkit::check(trust, &feed, &about, &file).is_err() {
                    let part = dir.join("download");
                    api.core
                        .armory
                        .os_fetch_package(&feed, &offer, &part, &mut |got, total| self.on(n, |s| s.percent = (total > 0).then(|| got * 100 / total)))
                        .map_err(|e| bad(format!("the server kit could not be downloaded: {}", short_error(&e.to_string()))))?;
                    std::fs::rename(&part, &file).map_err(|e| bad(format!("the server kit could not be kept: {e}")))?;
                    // Only the newest is kept.
                    for old in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                        if old.path() != file && is_kit(&old.file_name().to_string_lossy()) {
                            let _ = std::fs::remove_file(old.path());
                        }
                    }
                }
                (about, file, offer.sha256.trim().to_ascii_lowercase())
            }
        };
        if self.cancelled(n) {
            return Err(Fail::new("cancelled", "Cancelled. Nothing was sent to the server."));
        }
        let kit = serverkit::check(trust, &feed, &about, &file).map_err(bad)?;
        if !named.is_empty() && named != kit.sha256 {
            // Not kept: the next try downloads it again.
            let _ = std::fs::remove_file(&file);
            return Err(bad("the server kit is not the one your update source describes (its SHA-256 differs). Nothing was sent. Publish the kit there again".into()));
        }
        Ok((about, (kit, file)))
    }

    /// Pair with the link of job `n`.
    fn pair(&self, api: &Arc<ShellApi>, n: u64) -> Result<(), Fail> {
        self.on(n, |s| (s.step, s.percent, s.can_cancel) = ("pairing", None, false));
        let (link, uid, domain) = {
            let g = lock(&self.now);
            (g.link.clone().unwrap_or_default(), g.uid.clone(), g.seen.domain.clone())
        };
        let parsed = battalion_host::peers::parse_link(&link).map_err(|e| Fail::new("pair", format!("{e}")))?;
        // The server answers for itself only.
        if parsed.url.trim_end_matches('/') != format!("https://{domain}") {
            lock(&self.now).link = None;
            return Err(Fail::new("pair", format!("The server is installed, but it named another address than https://{domain} to pair with. It was not paired.")));
        }
        let user = battalion_host::paths::UserId::new(&uid).map_err(|e| Fail::new("pair", e.to_string()))?;
        let vault = api.core.vault.for_user(&user);
        let view = api.core.peers.pair_with(&vault, &uid, &parsed, true).map_err(|e| {
            let code = if e.code == "locked" { "locked" } else { "pair" };
            Fail::new(code, format!("The server is installed, but pairing with it did not work: {}", e.message))
        })?;
        lock(&self.now).link = None;
        api.dial_peers();
        self.on(n, |s| s.peer = Some(json!({"id": view.id, "name": view.name})));
        Ok(())
    }
}

/// Passes on what the setup says.
struct Heard {
    desk: Arc<Desk>,
    n: u64,
    max_lines: usize,
}

impl Watch for Heard {
    fn step(&self, step: Step) {
        let step = match step {
            Step::SigningIn => "signing-in",
            Step::Looking => "looking",
            Step::Sending => "sending",
            Step::Checking => "checking",
            Step::Installing => "installing",
        };
        self.desk.on(self.n, |s| (s.step, s.percent, s.can_cancel) = (step, None, step != "installing"));
    }
    fn sent(&self, bytes: u64, total: u64) {
        self.desk.on(self.n, |s| s.percent = (total > 0).then(|| bytes * 100 / total));
    }
    fn line(&self, line: &str) {
        self.desk.on(self.n, |s| {
            s.lines.push_back(line.to_string());
            while s.lines.len() > self.max_lines {
                s.lines.pop_front();
            }
        });
    }
    fn cancelled(&self) -> bool {
        self.desk.cancelled(self.n)
    }
}

fn packages(api: &ShellApi) -> Result<battalion_host::peerupdate::OsPackages, String> {
    api.os_packages().ok_or_else(|| "this computer has no update source for BattalionOS".to_string())
}

fn file_name(version: &str) -> String {
    format!("bos-server-{version}-linux-x86_64.tar.gz")
}

fn is_kit(name: &str) -> bool {
    name.starts_with("bos-server-") && name.ends_with("-linux-x86_64.tar.gz")
}

/// The newest kit: the one this computer carries, or its update source's. And what could not be read.
fn find(api: &ShellApi, settings: &Settings) -> Result<(Found, Option<String>), String> {
    let dir = settings.kit_dir.clone().or_else(|| Some(std::env::current_exe().ok()?.parent()?.join(KIT_DIR)));
    let here = dir.and_then(|d| {
        let about: About = serde_json::from_slice(&std::fs::read(d.join(ABOUT_FILE)).ok()?).ok()?;
        // The name is made from the version, so that must be one.
        let file = battalion_host::peerupdate::valid_version(&about.version).then(|| d.join(file_name(&about.version)))?;
        file.is_file().then_some((about, file))
    });
    let os = packages(api)?;
    let feed = OsFeed { platform: SERVER_PLATFORM_KEY.into(), ..os.feed };
    let current = here.as_ref().map_or("0.0.0", |(a, _)| a.version.as_str());
    let (offer, note) = match api.core.armory.os_offer_for(&feed, os.prerelease_list.as_deref(), current) {
        Ok(c) => (c.offer, Some(c.problems.join("; ")).filter(|p| !p.is_empty())),
        Err(e) => (None, Some(e.to_string())),
    };
    let note = note.map(|n| short_error(&n));
    match (offer, here) {
        (Some(offer), _) => Ok((Found::Source { offer: Box::new(offer) }, note)),
        (None, Some((about, file))) => Ok((Found::Here { about, file }, note)),
        // SERVER-KIT-2: said for the person first; the source's own words after it.
        (None, None) => Err(format!(
            "There is no server kit for BattalionOS {} yet, on this computer or in its update source. It comes with an update of BattalionOS: install the newest one, then open this again{}",
            os.version,
            note.map(|n| format!(" ({n})")).unwrap_or_default()
        )),
    }
}

/// The kit and its `kit.json` in `dir`: the package's file name.
fn save(about: &About, file: &Path, dir: &Path) -> std::io::Result<String> {
    let name = file_name(&about.version);
    let to = dir.join(&name);
    // A copy under another name first: a full disk leaves no half kit under the right one.
    let part = dir.join(format!("{name}.part"));
    let r = std::fs::copy(file, &part).and_then(|_| std::fs::rename(&part, &to));
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r?;
    std::fs::write(dir.join(ABOUT_FILE), serde_json::to_vec_pretty(about)?)?;
    Ok(name)
}
