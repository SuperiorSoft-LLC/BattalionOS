// SPDX-License-Identifier: MPL-2.0
//! `bos-cloud-manager`: the headless Cloud Manager (design `docs/plans/CLOUD-MANAGER.md`, sections 1.1, 3.2, 5 and
//! slice B2). It runs as the container `battalion-cloud-manager`, the only holder of the host's Docker socket, with its
//! state in the volume `battalion-manager-state` at `/state`.
//!
//! ```text
//! bos-cloud-manager serve  [--state DIR] [--addr IP] [--port N] [--docker PATH | --no-docker] [--takeover]
//! bos-cloud-manager hello  [--addr IP:PORT] [--timeout-ms N]
//! bos-cloud-manager helper snapshot     --out DIR --volume NAME=DIR... [--meta JSON] [--level N]
//! bos-cloud-manager helper restore      --from DIR --volume NAME=DIR...
//! bos-cloud-manager helper write-secret --dir DIR --name NAME [--max-secret-bytes N]   (value on stdin)
//! bos-cloud-manager version
//! ```
//!
//! Exit codes: 0 ok, 1 failed, 2 usage, 3 another manager already serves this state volume.

mod helper;
mod http;
mod manager;
mod state;

use battalion_docker::{DockerConfig, DockerRuntime, Endpoint};
use battalion_host::lock::LockError;
use battalion_services_api::ContainerRuntime;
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

const USAGE: &str = "usage: bos-cloud-manager <serve|hello|helper|version> [options] (see the crate docs)";
const DEFAULT_STATE: &str = "/state";
const DEFAULT_PROBE_TIMEOUT_MS: u64 = 3000;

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
        "helper" => helper_cmd(rest),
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
    let args = match Args::parse(raw, &["no-docker", "takeover"]).and_then(|a| a.check(&["state", "addr", "port", "docker", "no-docker", "takeover"]).map(|_| a)) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    let ip: IpAddr = match args.get("addr").map(str::parse).transpose() {
        Ok(ip) => ip.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        Err(_) => return usage("--addr must be an IP address"),
    };
    let port_arg: Option<u16> = match args.num("port") {
        Ok(p) => p,
        Err(e) => return usage(&e),
    };
    let root = PathBuf::from(args.get("state").unwrap_or(DEFAULT_STATE));
    let mut state = match state::StateDir::open(&root) {
        Ok(s) => s,
        Err(e) => return fail(&format!("cannot open the state volume {}: {e}", root.display())),
    };
    let settings = match state.settings() {
        Ok(s) => s,
        Err(e) => return fail(&format!("cannot read manager.json: {e}")),
    };
    // `--takeover` (the self-update of section 7.6) waits for the old manager to let go; a plain start fails at once.
    let wait = if args.flag("takeover") { Duration::from_millis(settings.takeover_wait_ms) } else { Duration::ZERO };
    match state.hold_serve_lock(wait) {
        Ok(()) => {}
        Err(LockError::Busy) => {
            log("another manager already serves this state volume");
            return ExitCode::from(3);
        }
        Err(LockError::Io(e)) => return fail(&format!("cannot take the serving lock: {e}")),
    }
    let addr = SocketAddr::new(ip, port_arg.unwrap_or(settings.port));
    // Refuse a non-loopback address before touching Docker.
    let server = match http::bind(addr) {
        Ok(s) => s,
        Err(e) => return fail(&e.to_string()),
    };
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
    let instance = state.manager().map(|m| m.instance_id).unwrap_or_default();
    let mgr = manager::Manager::new(state, runtime, Box::new(manager::Unpaired));
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        if let Err(e) = signal_hook::flag::register(sig, stop.clone()) {
            return fail(&format!("cannot register signal handler: {e}"));
        }
    }
    log(&format!("serving {} on http://{addr} (instance {instance}, state {})", manager::VERSION, root.display()));
    http::serve(&server, &mgr, settings.max_body_bytes, Duration::from_millis(settings.poll_ms), &stop);
    log("stopped");
    ExitCode::SUCCESS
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
