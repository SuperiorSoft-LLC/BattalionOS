// SPDX-License-Identifier: MPL-2.0
//! `bos-server [--home <dir>] [--listen <addr>]`: the OS core with no window, serving `/v1` (see the crate doc).
//!
//! The home is `--home`, else `BATTALION_HOME` (the volume, `/data` in the image). One server per home: a second start on the
//! same home is refused. `--listen` replaces os.json `web.listen` for this start.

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
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--home" => home = Some(args.next().ok_or("--home needs a folder")?),
            "--listen" => listen = Some(args.next().ok_or("--listen needs an address")?),
            "-h" | "--help" => {
                println!("bos-server [--home <dir>] [--listen <addr>]");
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
    let login = login_on(&paths);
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
