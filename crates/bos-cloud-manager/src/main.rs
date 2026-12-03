// SPDX-License-Identifier: MPL-2.0
//! `bos-cloud-manager`: the headless Cloud Manager (design `docs/plans/CLOUD-MANAGER.md`, sections 1.1, 3.2, 5 and
//! slice B2). It runs as the container `battalion-cloud-manager`, the only holder of the host's Docker socket, with its
//! state in the volume `battalion-manager-state` at `/state`.
//!
//! ```text
//! bos-cloud-manager serve  [--state DIR] [--config FILE] [--admin-key LINE] [--admin-name NAME] [--new-pair-code]
//!                          [--new-control-key]
//!                          [--listen IP:PORT] [--docker PATH | --no-docker] [--takeover]
//!                          [--name CONTAINER] [--takeover-tx TX]
//! bos-cloud-manager watchdog --tx TX [--state DIR] [--name CONTAINER] [--docker PATH]
//! bos-cloud-manager check-state [--state DIR]
//! bos-cloud-manager recover --new-pair-code [--state DIR]
//! bos-cloud-manager hello  [--addr IP:PORT] [--timeout-ms N]
//! bos-cloud-manager helper snapshot     --out DIR --volume NAME=DIR... [--meta JSON] [--level N]
//! bos-cloud-manager helper restore      --from DIR --volume NAME=DIR...
//! bos-cloud-manager helper write-secret --dir DIR --name NAME [--max-secret-bytes N]   (value on stdin)
//! bos-cloud-manager version
//! ```
//!
//! Exit codes: 0 ok, 1 failed, 2 usage, 3 another manager already serves this state volume.

mod config;
mod helper;
mod http;
mod manager;
mod release;
mod selfdocker;
mod state;
mod takeover;
#[cfg(feature = "test-client")]
mod client;

use battalion_docker::{DockerConfig, DockerRuntime, Endpoint};
use battalion_host::lock::LockError;
use battalion_services_api::command::PairingState;
use battalion_services_api::names::MANAGER_CONTAINER;
use battalion_services_api::ContainerRuntime;
use battalion_services_auth::{DeviceSigned, Settings as AuthSettings, SystemClock};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

/// One log line on stderr (the container log). Never a secret, a key or a token.
pub fn log(msg: &str) {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    eprintln!("{ms} bos-cloud-manager: {msg}");
}

const USAGE: &str = "usage: bos-cloud-manager <serve|hello|recover|helper|watchdog|check-state|version> [options] (see the crate docs)";
const DEFAULT_STATE: &str = "/state";
const DEFAULT_PROBE_TIMEOUT_MS: u64 = 3000;
/// The admin's name when `--admin-key` comes without `--admin-name`.
const DEFAULT_ADMIN_NAME: &str = "admin";
/// Per-request timeout of the takeover's Docker calls (bollard's unit: seconds).
const SELF_DOCKER_TIMEOUT_SECS: u64 = 120;

fn usage(msg: &str) -> ExitCode {
    eprintln!("{msg}\n{USAGE}");
    ExitCode::from(2)
}

fn fail(msg: &str) -> ExitCode {
    log(msg);
    ExitCode::from(1)
}

/// `--key value` options; flags have no value. Repeated keys keep every value in order.
struct Args {
    pairs: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(raw: &[String], flags: &[&str]) -> Result<Args, String> {
        let mut pairs = Vec::new();
        let mut it = raw.iter();
        while let Some(a) = it.next() {
            let Some(key) = a.strip_prefix("--") else { return Err(format!("unexpected argument: {a}")) };
            if flags.contains(&key) {
                pairs.push((key.to_string(), None));
            } else {
                let v = it.next().ok_or_else(|| format!("--{key} needs a value"))?;
                pairs.push((key.to_string(), Some(v.clone())));
            }
        }
        Ok(Args { pairs })
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.pairs.iter().rev().find(|(key, _)| key == k).and_then(|(_, v)| v.as_deref())
    }
    fn all(&self, k: &str) -> Vec<&str> {
        self.pairs.iter().filter(|(key, _)| key == k).filter_map(|(_, v)| v.as_deref()).collect()
    }
    fn flag(&self, k: &str) -> bool {
        self.pairs.iter().any(|(key, v)| key == k && v.is_none())
    }
    fn check(&self, allowed: &[&str]) -> Result<(), String> {
        match self.pairs.iter().find(|(k, _)| !allowed.contains(&k.as_str())) {
            Some((k, _)) => Err(format!("unknown option --{k}")),
            None => Ok(()),
        }
    }
    fn num<T: std::str::FromStr>(&self, k: &str) -> Result<Option<T>, String> {
        self.get(k).map(|v| v.parse::<T>().map_err(|_| format!("--{k} must be a number"))).transpose()
    }
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let Some((cmd, rest)) = raw.split_first() else { return usage("no command") };
    match cmd.as_str() {
        "serve" => serve(rest),
        "hello" => hello(rest),
        "recover" => recover(rest),
        "helper" => helper_cmd(rest),
        "watchdog" => watchdog(rest),
        "check-state" => check_state(rest),
        #[cfg(feature = "test-client")]
        "client" => client::run(rest),
        "version" | "--version" => {
            println!("{}", manager::VERSION);
            ExitCode::SUCCESS
        }
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => usage(&format!("unknown command: {other}")),
    }
}

fn serve(raw: &[String]) -> ExitCode {
    const FLAGS: &[&str] = &["no-docker", "takeover", "new-pair-code", "new-control-key"];
    const OPTS: &[&str] = &["state", "config", "admin-key", "admin-name", "listen", "docker", "no-docker", "takeover", "new-pair-code", "new-control-key", "name", "takeover-tx"];
    let args = match Args::parse(raw, FLAGS).and_then(|a| a.check(OPTS).map(|_| a)) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    // `--listen IP:PORT`; default 127.0.0.1 and the `port` setting (18995). A non-loopback address is refused.
    let listen: Option<SocketAddr> = match args.get("listen").map(str::parse).transpose() {
        Ok(a) => a,
        Err(_) => return usage("--listen must be IP:PORT (a loopback address, e.g. 127.0.0.1:18995)"),
    };
    // The install config: the file, then the flags over it. The bootstrap token can only come from the file.
    let file = match args.get("config") {
        Some(p) => match config::load(std::path::Path::new(p)) {
            Ok(c) => c,
            Err(e) => return fail(&format!("cannot use the config {p}: {e}")),
        },
        None => config::ServeConfig::default(),
    };
    let cfg = config::merge(file, &config::Flags { admin_key: args.get("admin-key").map(str::to_string), admin_name: args.get("admin-name").map(str::to_string) });

    let state_arg = args.get("state").unwrap_or(DEFAULT_STATE).to_string();
    let root = PathBuf::from(&state_arg);
    let mut state = match state::StateDir::open(&root) {
        Ok(s) => s,
        Err(e) => return fail(&format!("cannot open the state volume {}: {e}", root.display())),
    };
    let settings = match state.settings() {
        Ok(s) => s,
        Err(e) => return fail(&format!("cannot read manager.json: {e}")),
    };
    // The self-update (section 7.6): this manager's own containers, by name.
    let name = args.get("name").unwrap_or(MANAGER_CONTAINER).to_string();
    let takeover_tx = args.get("takeover-tx").map(str::to_string);
    let updater = if args.flag("no-docker") {
        None
    } else {
        match selfdocker::SelfDocker::connect(args.get("docker"), &name, SELF_DOCKER_TIMEOUT_SECS) {
            Ok(rt) => Some(manager::Updater {
                root: root.clone(),
                name: name.clone(),
                state_arg: state_arg.clone(),
                rt: Box::new(rt),
                settings: takeover_settings(&settings),
                release_key: settings.release_key.clone(),
                pending: std::sync::Mutex::new(None),
            }),
            Err(e) => {
                log(&format!("self-update unavailable: {e}"));
                None
            }
        }
    };
    // A new manager of a takeover waits for the old one to let go before it touches the serving lock.
    let mut proceeding: Option<takeover::Record> = None;
    if let Some(tx) = &takeover_tx {
        takeover::point(&root, "new.start");
        let Some(u) = &updater else { return fail("--takeover-tx needs the Docker socket") };
        match takeover::await_release(&u.ctx(), tx) {
            Ok(takeover::Wait::Proceed(r)) => {
                log(&format!("takeover {tx}: the old manager let go; taking over"));
                proceeding = Some(r);
            }
            Ok(takeover::Wait::Committed(_)) => log(&format!("takeover {tx}: already committed; serving")),
            Ok(takeover::Wait::Abandon(why)) => return fail(&format!("takeover {tx}: giving up ({why})")),
            Err(e) => return fail(&format!("takeover {tx}: cannot read the record: {e}")),
        }
    }
    let deadline_left = |r: &takeover::Record| Duration::from_millis(r.deadline.saturating_sub(takeover::now_ms()));
    // `--takeover` waits for the serving lock; a takeover in progress waits until its deadline; a plain start fails at once.
    let wait = match &proceeding {
        Some(r) => deadline_left(r),
        None if args.flag("takeover") => Duration::from_millis(settings.takeover_wait_ms),
        None => Duration::ZERO,
    };
    match state.hold_serve_lock(wait) {
        Ok(()) => {}
        Err(LockError::Busy) => {
            log("another manager already serves this state volume");
            return ExitCode::from(3);
        }
        Err(LockError::Io(e)) => return fail(&format!("cannot take the serving lock: {e}")),
    }
    if proceeding.is_some() {
        takeover::point(&root, "new.locked");
    }
    if let Err(e) = state.sweep() {
        log(&format!("cannot sweep temp files: {e}"));
    }
    let addr = listen.unwrap_or(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), settings.port));
    // Refuse a non-loopback address before touching anything else. Taking over, the old manager's socket may close a
    // moment after its lock is dropped: retry until the deadline.
    let server = loop {
        match http::bind(addr) {
            Ok(s) => break s,
            Err(http::BindError::Io(e)) if proceeding.as_ref().is_some_and(|r| !deadline_left(r).is_zero()) => {
                log(&format!("takeover: {addr} not free yet ({e}); retrying"));
                std::thread::sleep(Duration::from_millis(settings.poll_ms));
            }
            Err(e) => return fail(&e.to_string()),
        }
    };
    if proceeding.is_some() {
        takeover::point(&root, "new.bound");
    }
    let instance = match state.manager() {
        Ok(m) => m.instance_id,
        Err(e) => return fail(&format!("cannot read manager.json: {e}")),
    };
    if let Err(e) = state.set_dial_home(cfg.api_url.as_deref(), cfg.server_id.as_deref()) {
        return fail(&format!("cannot save the dial-home settings: {e}"));
    }
    // The WebServices control key: pinned at first start; a different one later only with --new-control-key.
    if let Some(key) = cfg.control_public_key.as_deref() {
        match state.pin_control_key(key, args.flag("new-control-key")) {
            Ok(_) => {}
            Err(state::PinError::Pinned(_)) => log("REFUSED: the config's controlPublicKey differs from the pinned one; the pinned key is kept (restart with --new-control-key from the host shell to replace it)"),
            Err(state::PinError::Io(e)) => return fail(&format!("cannot pin the control key: {e}")),
        }
    }
    let control_key = match state.control_key() {
        Ok(k) => k,
        Err(e) => return fail(&format!("cannot read manager.json: {e}")),
    };
    let mut devices = match DeviceSigned::open(&root, &instance, auth_settings(), Arc::new(SystemClock)) {
        Ok(d) => d,
        Err(e) => return fail(&format!("cannot open the device set: {e}")),
    };
    if let Some(k) = control_key {
        devices = match devices.with_api_key(&k) {
            Ok(d) => d,
            Err(e) => return fail(&format!("the pinned control key is unusable: {e}")),
        };
    }
    let devices = Arc::new(devices);
    // Pairing (design section 4.2): a pinned admin, or a one-time code printed once.
    match (&cfg.admin_key, &cfg.admin_name) {
        (Some(key), name) => match devices.pin_admin(key, name.as_deref().unwrap_or(DEFAULT_ADMIN_NAME), None) {
            Ok(d) => log(&format!("admin device {} ({}) pinned", d.id, d.name)),
            Err(r) => return fail(&format!("--admin-key refused: {}", r.message())),
        },
        (None, _) => match devices.open_pair_code(args.flag("new-pair-code")) {
            Ok(Some(code)) => log(&format!("pairing code (valid {} min, one attempt): {code}", auth_settings().pair_code_ttl_ms / 60_000)),
            Ok(None) if devices.pairing_state() == PairingState::Unpaired => log("unpaired; the pairing code was already shown (restart with --new-pair-code for a new one)"),
            Ok(None) => {}
            Err(e) => return fail(&format!("cannot make a pairing code: {e}")),
        },
    }
    // Phase B keeps the token in memory only; the dial-home that spends it (and drops it) is phase D.
    let bootstrap = cfg.bootstrap_token;
    if bootstrap.is_some() {
        log("bootstrap token received (kept in memory; used by the dial-home in phase D)");
    }
    let runtime: Option<Box<dyn ContainerRuntime>> = if args.flag("no-docker") {
        None
    } else {
        let endpoint = args.get("docker").map(|p| Endpoint::Path(p.to_string())).unwrap_or(Endpoint::Local);
        match DockerRuntime::connect(&DockerConfig { endpoint, ..Default::default() }) {
            Ok(rt) => {
                if let Err(e) = rt.ping() {
                    // Not fatal: `hello` still answers, `status` says Docker is unreachable.
                    log(&format!("Docker is not reachable yet: {e}"));
                }
                Some(Box::new(rt))
            }
            Err(e) => {
                log(&format!("Docker client failed to start: {e}"));
                None
            }
        }
    };
    if let (Some(r), Some(u)) = (&proceeding, &updater) {
        // The self-check: the state was read above (manager.json, the device set); the runtime answers and lists.
        let check = u.rt.ping().and_then(|_| runtime.as_ref().ok_or_else(|| "no container runtime".to_string())?.info().map(|_| ()).map_err(|e| e.to_string()));
        if let Err(e) = check {
            return fail(&format!("takeover {}: self-check failed: {e}", r.tx));
        }
        takeover::point(&root, "new.checked");
        match takeover::commit(&u.ctx(), &r.tx) {
            Ok(_) => log(&format!("takeover {}: committed; this manager ({}) now serves", r.tx, r.version)),
            Err(e) => return fail(&format!("takeover {}: not committed ({e})", r.tx)),
        }
    }
    // Whoever holds the serving lock settles an open takeover and writes its audit line (the audit chain is ours).
    if let Some(u) = &updater {
        let ctx = u.ctx();
        match takeover::reconcile(&ctx, takeover_tx.as_deref()) {
            Ok(takeover::Outcome::Audit { outcome, record }) => {
                let e = battalion_services_auth::audit::Entry { at: takeover::now_ms(), actor: "manager".into(), op: "manager.update".into(), subject: release::MANAGER_ID.into(), plan_sha256: Some(record.manifest_sha256.clone()), outcome: outcome.into(), ..Default::default() };
                match devices.audit(e) {
                    Ok(()) => {
                        log(&format!("takeover {}: {outcome} ({})", record.tx, record.reason.as_deref().unwrap_or(&record.version)));
                        if let Err(e) = takeover::mark_audited(&ctx, &record.tx) {
                            log(&format!("takeover {}: cannot mark audited: {e}", record.tx));
                        }
                    }
                    Err(e) => log(&format!("takeover {}: audit failed: {e}", record.tx)),
                }
            }
            Ok(takeover::Outcome::Nothing) => {}
            Err(e) => log(&format!("takeover: cannot settle the record: {e}")),
        }
    }
    let mut mgr = manager::Manager::new(state, runtime, devices);
    if let Some(u) = updater {
        mgr = mgr.with_updater(u);
    }
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        if let Err(e) = signal_hook::flag::register(sig, stop.clone()) {
            return fail(&format!("cannot register signal handler: {e}"));
        }
    }
    log(&format!("serving {} on http://{addr} (instance {instance}, state {})", manager::VERSION, root.display()));
    let handed_over = loop {
        http::serve(&server, &mgr, settings.max_body_bytes, Duration::from_millis(settings.poll_ms), &stop);
        let Some(tx) = mgr.handover() else { break false };
        let u = mgr.updater().expect("a handover needs the updater");
        match takeover::release(&u.ctx(), &tx) {
            Ok(true) => break true,
            Ok(false) => mgr.clear_handover(),
            Err(e) => {
                log(&format!("takeover {tx}: release failed: {e}; still serving"));
                mgr.clear_handover();
            }
        }
    };
    drop(bootstrap);
    if handed_over {
        // Close the listener, then drop the serving lock (with the state): the new manager takes both.
        drop(server);
        drop(mgr);
        log("handed over to the new manager; exiting");
        return ExitCode::SUCCESS;
    }
    log("stopped");
    ExitCode::SUCCESS
}

fn takeover_settings(s: &state::Settings) -> takeover::Settings {
    takeover::Settings { window_ms: s.takeover_window_ms, lock_ms: s.takeover_lock_ms, poll_ms: s.poll_ms }
}

/// `watchdog --tx TX [--state DIR] [--name NAME] [--docker PATH]`: started by the old manager from its own image during
/// a takeover; rolls back if the new manager does not commit in time (section 7.6 step 5). Exit 0 once settled.
fn watchdog(raw: &[String]) -> ExitCode {
    let args = match Args::parse(raw, &[]).and_then(|a| a.check(&["tx", "state", "name", "docker"]).map(|_| a)) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    let Some(tx) = args.get("tx") else { return usage("watchdog needs --tx") };
    let root = PathBuf::from(args.get("state").unwrap_or(DEFAULT_STATE));
    let name = args.get("name").unwrap_or(MANAGER_CONTAINER);
    let settings = match state::read_settings(&root) {
        Ok(s) => s,
        Err(e) => return fail(&format!("watchdog: cannot read manager.json: {e}")),
    };
    let rt = match selfdocker::SelfDocker::connect(args.get("docker"), name, SELF_DOCKER_TIMEOUT_SECS) {
        Ok(rt) => rt,
        Err(e) => return fail(&format!("watchdog: {e}")),
    };
    let ctx = takeover::Ctx { root, name: name.to_string(), rt: &rt, settings: takeover_settings(&settings) };
    log(&format!("watchdog for takeover {tx}: watching"));
    match takeover::watch(&ctx, tx) {
        Ok(()) => {
            log(&format!("watchdog for takeover {tx}: settled; exiting"));
            ExitCode::SUCCESS
        }
        Err(e) => fail(&format!("watchdog for takeover {tx}: {e}")),
    }
}

/// `check-state [--state DIR]`: what an operator (or the crash test) checks after a takeover: the instance, a hash of
/// the device set, the audit chain and the takeover record. Read only.
fn check_state(raw: &[String]) -> ExitCode {
    let args = match Args::parse(raw, &[]).and_then(|a| a.check(&["state"]).map(|_| a)) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    let root = PathBuf::from(args.get("state").unwrap_or(DEFAULT_STATE));
    let read = |f: &str| std::fs::read(root.join(f)).ok();
    let manager: Option<state::ManagerFile> = read("manager.json").and_then(|b| serde_json::from_slice(&b).ok());
    let devices = read("devices.json").map(|b| battalion_services_api::sha256_hex(&b));
    let audit = match battalion_services_auth::audit::verify(&root) {
        Ok(n) => serde_json::json!({"ok": true, "lines": n}),
        Err(e) => serde_json::json!({"ok": false, "error": format!("{e:?}")}),
    };
    let record: Option<takeover::Record> = read(takeover::RECORD).and_then(|b| serde_json::from_slice(&b).ok());
    let out = serde_json::json!({
        "instanceId": manager.as_ref().map(|m| m.instance_id.clone()),
        "devicesSha256": devices,
        "audit": audit,
        "takeover": record.as_ref().map(|r| serde_json::json!({"tx": r.tx, "phase": r.phase, "audited": r.audited, "cleaned": r.cleaned, "reason": r.reason})),
    });
    println!("{out}");
    if manager.is_some() && audit["ok"] == true {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// DeviceSigned's numbers: the design's defaults (`services.*`).
fn auth_settings() -> AuthSettings {
    AuthSettings::default()
}

/// Host shell only (`docker exec battalion-cloud-manager /bos-cloud-manager recover --new-pair-code`, design 4.4):
/// clears the device set and prints a fresh pairing code once. Restart the manager afterwards so it reloads the set.
fn recover(raw: &[String]) -> ExitCode {
    let args = match Args::parse(raw, &["new-pair-code"]).and_then(|a| a.check(&["new-pair-code", "state"]).map(|_| a)) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    if !args.flag("new-pair-code") {
        return usage("recover needs --new-pair-code");
    }
    let root = PathBuf::from(args.get("state").unwrap_or(DEFAULT_STATE));
    match DeviceSigned::recover(&root, &auth_settings(), &SystemClock) {
        Ok(code) => {
            log(&format!("device set cleared; pairing code (one attempt): {code}; restart the manager to load it"));
            ExitCode::SUCCESS
        }
        Err(e) => fail(&format!("recover failed: {e}")),
    }
}

fn hello(raw: &[String]) -> ExitCode {
    let args = match Args::parse(raw, &[]).and_then(|a| a.check(&["addr", "timeout-ms"]).map(|_| a)) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    let default = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), battalion_services_api::names::DEFAULT_MANAGER_PORT);
    let addr: SocketAddr = match args.get("addr").map(str::parse).transpose() {
        Ok(a) => a.unwrap_or(default),
        Err(_) => return usage("--addr must be IP:PORT"),
    };
    let timeout = match args.num::<u64>("timeout-ms") {
        Ok(t) => Duration::from_millis(t.unwrap_or(DEFAULT_PROBE_TIMEOUT_MS)),
        Err(e) => return usage(&e),
    };
    match http::probe_hello(addr, timeout) {
        Ok(body) => {
            println!("{body}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

fn helper_cmd(raw: &[String]) -> ExitCode {
    let Some((mode, rest)) = raw.split_first() else { return usage("helper needs a mode: snapshot, restore or write-secret") };
    let args = match Args::parse(rest, &[]) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    let volumes = || args.all("volume").into_iter().map(helper::parse_volume).collect::<std::io::Result<Vec<_>>>();
    let mut s = helper::HelperSettings::default();
    let result = match mode.as_str() {
        "snapshot" => (|| {
            args.check(&["out", "volume", "meta", "level"]).map_err(io_usage)?;
            let out = args.get("out").ok_or_else(|| io_usage("--out is required".into()))?;
            if let Some(l) = args.num::<i32>("level").map_err(io_usage)? {
                s.level = l;
            }
            let meta = match args.get("meta") {
                Some(m) => match serde_json::from_str::<serde_json::Value>(m) {
                    Ok(serde_json::Value::Object(o)) => o,
                    _ => return Err(io_usage("--meta must be a JSON object".into())),
                },
                None => Default::default(),
            };
            let vols = volumes()?;
            if vols.is_empty() {
                return Err(io_usage("at least one --volume is required".into()));
            }
            let m = helper::snapshot(std::path::Path::new(out), &vols, meta, &s)?;
            println!("{m}");
            Ok(())
        })(),
        "restore" => (|| {
            args.check(&["from", "volume"]).map_err(io_usage)?;
            let from = args.get("from").ok_or_else(|| io_usage("--from is required".into()))?;
            let vols = volumes()?;
            if vols.is_empty() {
                return Err(io_usage("at least one --volume is required".into()));
            }
            helper::restore(std::path::Path::new(from), &vols)
        })(),
        "write-secret" => (|| {
            args.check(&["dir", "name", "max-secret-bytes"]).map_err(io_usage)?;
            let dir = args.get("dir").ok_or_else(|| io_usage("--dir is required".into()))?;
            let name = args.get("name").ok_or_else(|| io_usage("--name is required".into()))?;
            if let Some(m) = args.num::<usize>("max-secret-bytes").map_err(io_usage)? {
                s.max_secret_bytes = m;
            }
            helper::write_secret(std::path::Path::new(dir), name, &mut std::io::stdin().lock(), &s)
        })(),
        other => return usage(&format!("unknown helper mode: {other}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput && e.to_string().starts_with("usage: ") => usage(&e.to_string()),
        Err(e) => fail(&format!("helper {mode}: {e}")),
    }
}

fn io_usage(msg: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("usage: {msg}"))
}
