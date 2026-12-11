// SPDX-License-Identifier: MPL-2.0
//! `bos-server [--home <dir>] [--listen <addr>]`: the OS core with no window, serving `/v1` (see the crate doc).
//!
//! The home is `--home`, else `BATTALION_HOME` (the volume, `/data` in the image). One server per home: a second start on the
//! same home is refused. `--listen` replaces os.json `web.listen` for this start.
//!
//! WEB-3, first run (doc 3.5): when the owner has no sign-in method, `BOS_OWNER_PASSWORD_FILE` sets their password, or, with
//! `--first-run` (or os.json `web.firstRunSetup`), a one-time setup token is written and the server waits for it.

use battalion_server::{login_on, start_core, Gateway, WebSettings};

fn main() {
    if let Err(e) = run() {
        eprintln!("bos-server: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut home: Option<String> = None;
    let mut listen: Option<String> = None;
    let mut first_run = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--home" => home = Some(args.next().ok_or("--home needs a folder")?),
            "--listen" => listen = Some(args.next().ok_or("--listen needs an address")?),
            "--first-run" => first_run = true,
            "-h" | "--help" => {
                println!("bos-server [--home <dir>] [--listen <addr>] [--first-run]");
                return Ok(());
            }
            other => return Err(format!("unknown argument '{other}' (bos-server --help)")),
        }
    }
    let home = home.or_else(|| std::env::var("BATTALION_HOME").ok().filter(|h| !h.trim().is_empty())).ok_or("name the home: --home <dir> or BATTALION_HOME")?;
    let paths = battalion_host::Paths::new(home);
    paths.ensure().map_err(|e| format!("the home cannot be prepared: {e}"))?;
    // One OS per home: the lock is held for the life of the process (the OS releases it when the process ends).
    let _one = battalion_host::Lock::try_acquire(&paths.root().join("run").join("bos-server.lock")).map_err(|e| format!("another bos-server holds this home ({e})"))?;
    let mut settings = WebSettings::load(&paths);
    if let Some(l) = listen {
        settings.listen = l;
    }
    let pw_file = std::env::var(battalion_server::firstrun::OWNER_PASSWORD_FILE).ok();
    battalion_server::firstrun::prepare(&paths, first_run || settings.first_run_setup, pw_file.as_deref(), settings.token_bytes)?;
    // A waiting setup token counts as login on: nothing but the setup is served until it is used.
    let login = login_on(&paths) || battalion_server::firstrun::pending(&paths);
    // Refuse a bad listen address before anything starts.
    battalion_server::check_listen(&settings.listen, login)?;
    let booted = start_core(paths);
    let gateway = Gateway::start(booted.shell.clone(), settings, login).map_err(|e| format!("the gateway did not start: {e}"))?;
    battalion_host::oslog::line(format!("bos-server: serving http://{} (login {})", gateway.addr(), if login { "on" } else { "off" }));
    eprintln!("bos-server: serving http://{}", gateway.addr());
    let _caps = booted.caps;
    gateway.wait();
    Ok(())
}
