// SPDX-License-Identifier: MPL-2.0
//! Test fixture: a tiny stand-in for the BattalionOS program. It answers to the worker argument
//! exactly like the real OS (`battalion_host::worker::run_if_worker`) and can run a supervisor, so
//! tests can kill "the OS" by pid and see what happens to its apps. Not part of any package.
//!
//!   bos-fixture-os serve <home> <app-id>...   starts the apps, prints `UP <id> <pid>` per app, then
//!                                             reads stdin: `exit` stops the apps cleanly and ends;
//!                                             end of file just ends the process (like a crash).
//!   bos-fixture-os boot <home>                starts as the desktop does (`os_recover_at_start`, `os_resume_apps`), prints
//!                                             `FAIL <id> <why>` and `READY <pid>`, then reads stdin, one answer line each:
//!                                             `start <id>`, `status <id>`, `install <package>` (installs or updates an app),
//!                                             and the ends `update` (the OS update's stop), `session-end` and `exit`.

use battalion_host::armory::{Armory, FolderOptions};
use battalion_host::supervisor::{Settings, Supervisor};
use battalion_host::Paths;
use std::io::BufRead;

fn main() {
    if let Some(code) = battalion_host::worker::run_if_worker() {
        std::process::exit(code);
    }
    let a: Vec<String> = std::env::args().collect();
    if a.get(1).map(String::as_str) == Some("boot") && a.len() == 3 {
        return boot(Paths::new(&a[2]));
    }
    if a.get(1).map(String::as_str) != Some("serve") || a.len() < 4 {
        eprintln!("bos-fixture-os serve <home> <app-id>...");
        std::process::exit(2);
    }
    let paths = Paths::new(&a[2]);
    let sup = Supervisor::with_worker_exe(paths, Settings::default(), std::env::current_exe().unwrap());
    for id in &a[3..] {
        match sup.start(id) {
            Ok(s) => println!("UP {id} {}", s.pid.unwrap_or(0)),
            Err(e) => println!("FAIL {id} {e}"),
        }
    }
    println!("READY {}", std::process::id());
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        if line.trim() == "exit" {
            for (id, e) in sup.stop_all() {
                println!("STOPFAIL {id} {e}");
            }
            println!("EXITED");
            return;
        }
    }
    std::process::exit(0);
}

/// One answer line: `OK <text>` or `ERR <why>`.
fn answer<T: std::fmt::Display, E: std::fmt::Display>(r: Result<T, E>) {
    match r {
        Ok(t) => println!("OK {t}"),
        Err(e) => println!("ERR {}", e.to_string().replace(['\r', '\n'], " ")),
    }
}

fn boot(paths: Paths) {
    paths.ensure().unwrap();
    let sup = Supervisor::with_worker_exe(paths.clone(), Settings::load(&paths), std::env::current_exe().unwrap());
    let settings = battalion_host::armory::Settings::load(&paths);
    let fetcher = std::sync::Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5_000, allow_loopback_http: false });
    let a = Armory::with_parts(paths, sup, "1.0.0", settings, fetcher);
    a.os_recover_at_start();
    for (id, e) in a.os_resume_apps() {
        println!("FAIL {id} {e}");
    }
    println!("READY {}", std::process::id());
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let (cmd, arg) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        match cmd {
            "start" => answer(a.supervisor().start(arg).map(|s| s.state)),
            "status" => answer(a.supervisor().status(arg).map(|s| format!("{} {}", s.state, s.pid.unwrap_or(0)))),
            "install" => answer(a.install_from_path(std::path::Path::new(arg), &FolderOptions { allow_unsigned: true, replace_catalog: true }).map(|i| i.version)),
            "update" => return answer(a.os_stop_for_update().map(|l| l.join(" "))),
            "session-end" => return println!("OK {:?}", a.end_unasked()),
            "exit" => return println!("OK {:?}", a.exit_os()),
            _ => println!("ERR unknown command"),
        }
    }
    std::process::exit(0);
}
