// SPDX-License-Identifier: MPL-2.0
//! PERSONAL-APPS-1: `bos-app`, the agent's way to hand a running BattalionOS an app. It only WRITES a request into the
//! OS's inbox (`<home>/inbox/<rid>.json`) and waits for the OS's answer; it never installs anything itself.
//!
//! ```text
//! bos-app [--home <dir>] personal <folder> --agent <name> [--wait <s>]   a personal app: the OS asks the user (Install / Decline)
//! bos-app [--home <dir>] install|update <folder> [--wait <s>]            developer build of the OS only (scripts/bos-dev.ps1)
//! bos-app [--home <dir>] rollback|uninstall|open <id> [--wait <s>]       developer build of the OS only
//! bos-app [--home <dir>] status <rid> [--wait <s>]                       the answer to an earlier request
//! bos-app [--home <dir>] action <app id> <action> [--args <json> | --args-file <path>] --agent <name> [--wait <s>]
//!                                                                          CAL-AGENT-1: ask an app to run one of its actions
//!                                                                          (a write waits for the user's approval)
//! bos-app [--home <dir>] sign <file> --name <what> --version <v> --agent <name> [--key <key name>] [--wait <s>]
//!                                                                          KEYS-UI-1: ask for a signature; the owner allows
//!                                                                          it in Settings. The answer holds the signature
//!                                                                          (`result.signature`), never the key
//! bos-app [--home <dir>] users migrate [--revert]                         UR-2: move the owner's data under users/owner/
//!                                                                          (or back); refused while BattalionOS runs
//! bos-app [--home <dir>] users reset-login <user id>                      UR-7: forgotten password: login off, that user
//!                                                                          signed in automatically at the next start; no
//!                                                                          secret is shown or changed
//! ```
//! `--home`: the OS data folder (default: BATTALION_HOME, else the installed OS's). One JSON line is printed: the
//! answer, or `{"state":"waiting",...}`. Exit 0 = approved / done, 2 = still waiting (or no OS read it yet), 1 = declined,
//! refused or failed, 64 = bad use.

use battalion_host::armory::personal::valid_rid;
use battalion_host::Paths;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn usage() -> ! {
    eprintln!("usage: bos-app [--home <dir>] personal <folder> --agent <name> [--wait <s>]\n       bos-app [--home <dir>] sign <file> --name <what> --version <v> --agent <name> [--key <key name>] [--wait <s>]\n       bos-app [--home <dir>] action <app id> <action> [--args <json> | --args-file <path>] --agent <name> [--wait <s>]\n       bos-app [--home <dir>] install|update <folder> | rollback|uninstall|open <id> | status <rid> [--wait <s>]\n       bos-app [--home <dir>] users migrate [--revert]\n       bos-app [--home <dir>] users reset-login <user id>");
    std::process::exit(64)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut home, mut agent, mut wait, mut purge) = (None::<String>, None::<String>, None::<f64>, false);
    let (mut act_args, mut act_file) = (None::<String>, None::<String>);
    let mut revert = false;
    let (mut name, mut version, mut key) = (None::<String>, None::<String>, None::<String>);
    let mut pos = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--home" => home = args.next(),
            "--agent" => agent = args.next(),
            "--wait" => wait = args.next().and_then(|w| w.parse().ok()),
            "--purge-state" => purge = true,
            "--revert" => revert = true,
            "--args" => act_args = args.next(),
            "--name" => name = args.next(),
            "--version" => version = args.next(),
            "--key" => key = args.next(),
            "--args-file" => act_file = args.next(),
            "-h" | "--help" => usage(),
            _ => pos.push(a),
        }
    }
    let paths = match home {
        Some(h) => Paths::new(h),
        None => Paths::from_env().unwrap_or_else(|| {
            eprintln!("bos-app: no OS data folder (set BATTALION_HOME or pass --home)");
            std::process::exit(64)
        }),
    };
    // UR-2: `users migrate [--revert]` acts on the home itself, under os.lock; it writes no inbox request.
    if pos.first().map(String::as_str) == Some("users") && pos.get(1).map(String::as_str) == Some("reset-login") {
        // UR-7: the recovery is run by the OS account that owns the home (the trust root on a desktop). It turns login off.
        let (Some(who), 3) = (pos.get(2), pos.len()) else { usage() };
        let Ok(uid) = battalion_host::UserId::new(who) else { usage() };
        use battalion_host::auth::{self, Reset};
        match auth::reset_login(&paths, &uid) {
            Ok(Reset::Done { uid, was_on }) => println!("{}", serde_json::json!({"state": "done", "user": uid, "loginWasOn": was_on, "login": false})),
            Ok(Reset::NothingToDo) => println!("{}", serde_json::json!({"state": "done", "login": false, "note": "this home was never migrated; login is off"})),
            Err(e) => {
                println!("{}", serde_json::json!({"state": "failed", "error": e.to_string()}));
                std::process::exit(1)
            }
        }
        std::process::exit(0);
    }
    if pos.first().map(String::as_str) == Some("users") {
        if pos.get(1).map(String::as_str) != Some("migrate") || pos.len() > 2 {
            usage()
        }
        use battalion_host::usermigrate::{self, Outcome};
        let out = usermigrate::cli(&paths, revert);
        println!("{}", out.to_json());
        std::process::exit(match out {
            Outcome::Migrated { .. } | Outcome::Reverted { .. } | Outcome::AlreadyDone | Outcome::NotMigrated => 0,
            Outcome::Busy => 2,
            _ => 1,
        });
    }
    let inbox = battalion_host::armory::personal::inbox_dir(&paths);
    let (op, arg) = match (pos.first(), pos.get(1)) {
        (Some(o), Some(a)) => (o.clone(), a.clone()),
        _ => usage(),
    };
    let rid = if op == "status" {
        if !valid_rid(&arg) {
            usage()
        }
        arg.clone()
    } else {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let rid = format!("r{}-{}", t.as_millis(), std::process::id());
        let mut req = serde_json::json!({"schema": 1, "op": op});
        match op.as_str() {
            "personal" | "install" | "update" => {
                let f = std::path::absolute(PathBuf::from(&arg)).unwrap_or_else(|_| PathBuf::from(&arg));
                req["folder"] = f.display().to_string().into();
                if op == "personal" {
                    match &agent {
                        Some(a) => req["agent"] = a.clone().into(),
                        None => {
                            eprintln!("bos-app: personal needs --agent <name> (shown to the user in the prompt)");
                            std::process::exit(64)
                        }
                    }
                }
            }
            "action" => {
                let Some(action) = pos.get(2) else { usage() };
                req["id"] = arg.clone().into();
                req["action"] = action.clone().into();
                let text = match (&act_args, &act_file) {
                    (Some(_), Some(_)) => usage(),
                    (Some(t), None) => Some(t.clone()),
                    (None, Some(f)) => Some(std::fs::read_to_string(f).unwrap_or_else(|e| {
                        eprintln!("bos-app: cannot read {f}: {e}");
                        std::process::exit(64)
                    })),
                    (None, None) => None,
                };
                if let Some(t) = text {
                    req["args"] = serde_json::from_str::<serde_json::Value>(&t).unwrap_or_else(|e| {
                        eprintln!("bos-app: the action arguments are not JSON: {e}");
                        std::process::exit(64)
                    });
                }
                match &agent {
                    Some(a) => req["agent"] = a.clone().into(),
                    None => {
                        eprintln!("bos-app: action needs --agent <name> (shown to the user when the action changes something)");
                        std::process::exit(64)
                    }
                }
            }
            "sign" => {
                let (Some(n), Some(v), Some(a)) = (&name, &version, &agent) else {
                    eprintln!("bos-app: sign needs --name, --version and --agent (shown to the owner)");
                    std::process::exit(64)
                };
                let f = std::path::absolute(PathBuf::from(&arg)).unwrap_or_else(|_| PathBuf::from(&arg));
                req["folder"] = f.display().to_string().into();
                req["agent"] = a.clone().into();
                req["args"] = serde_json::json!({"name": n, "version": v, "key": key});
            }
            "rollback" | "uninstall" | "open" => {
                req["id"] = arg.clone().into();
                if purge {
                    req["purgeState"] = true.into();
                }
            }
            _ => usage(),
        }
        // REF-WR-1: the shared atomic write (temp sibling, fsync, rename); the OS never reads half a request.
        if let Err(e) = battalion_host::store::write_atomic(&inbox.join(format!("{rid}.json")), req.to_string().as_bytes()) {
            eprintln!("bos-app: cannot write the request into {}: {e}", inbox.display());
            std::process::exit(1)
        }
        rid
    };
    // A personal app waits for a person: without --wait, return as soon as the OS shows the prompt.
    let return_at_prompt = op == "personal" && wait.is_none();
    let wait = Duration::from_secs_f64(wait.unwrap_or(if op == "personal" || op == "status" { 10.0 } else { 120.0 }));
    let started = Instant::now();
    let result_path = battalion_host::armory::personal::result_path(&paths, &rid);
    loop {
        let r: Option<serde_json::Value> = std::fs::read_to_string(&result_path).ok().and_then(|t| serde_json::from_str(&t).ok());
        let state = r.as_ref().and_then(|v| v.get("state")).and_then(|s| s.as_str()).unwrap_or("").to_string();
        let final_ = !state.is_empty() && state != "waiting";
        let shown = state == "waiting" && return_at_prompt;
        if final_ || shown || started.elapsed() >= wait {
            let out = r.unwrap_or_else(|| serde_json::json!({"schema": 1, "rid": rid, "state": "waiting", "message": "no BattalionOS has read the request yet (is it running?); ask again with: bos-app status <rid>"}));
            println!("{out}");
            std::process::exit(match state.as_str() {
                "approved" | "done" => 0,
                "" | "waiting" => 2,
                _ => 1,
            });
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}
