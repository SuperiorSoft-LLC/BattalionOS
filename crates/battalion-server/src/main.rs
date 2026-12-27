// SPDX-License-Identifier: MPL-2.0
//! `bos-server [--home <dir>] [--listen <addr>]`: the OS core with no window, serving `/v1` (see the crate doc).
//!
//! The home is `--home`, else `BATTALION_HOME` (the volume, `/data` in the image). One server per home: a second start on the
//! same home is refused. `--listen` replaces os.json `web.listen` and `--web-root` os.json `web.root` for this start (the image passes both).
//!
//! WEB-3, first run (doc 3.5): when the owner has no sign-in method, `BOS_OWNER_PASSWORD_FILE` sets their password, or, with
//! `--first-run` (or os.json `web.firstRunSetup`), the server waits for the first person to create the account (SETUP-2).
//!
//! WEB-APPS-1: `--bundled <dir>` names the folder of the apps the server carries (`<id>-<version>-linux-x86_64.bosapp` + `.minisig`,
//! the image's `/usr/share/bos/bundled`): at every start each one that is missing, broken or older is installed from it, as the
//! desktop does with the `bundled\` folder beside its exe.

use battalion_server::{login_on, start_core, Gateway, WebSettings};

fn main() {
    // SRV-WORKER-1: an app worker (this same program, started by the OS as `<exe> --bos-app-worker <library>` to run one app's
    // process part) runs that library and nothing else, as on the desktop; before any argument parsing.
    if let Some(code) = battalion_host::worker::run_if_worker() {
        std::process::exit(code);
    }
    if let Err(e) = run() {
        eprintln!("bos-server: {e}");
        std::process::exit(1);
    }
}

/// One server per home: the lock is held for the life of the process (the OS releases it when the process ends).
fn hold_home(paths: &battalion_host::Paths) -> Result<battalion_host::Lock, String> {
    battalion_host::Lock::try_acquire(&paths.server_lock()).map_err(|e| format!("another bos-server holds this home ({e})"))
}

fn run() -> Result<(), String> {
    if std::env::args().nth(1).as_deref() == Some("load") {
        return load();
    }
    // PEER-UPDATE-1: apply an update a paired computer sent (its own unit runs this, not the server).
    if std::env::args().nth(1).as_deref() == Some("update-apply") {
        return battalion_server::osapply::main(std::env::args().skip(2));
    }
    if std::env::args().nth(1).as_deref() == Some("kit-check") {
        return battalion_server::osapply::kit_check(std::env::args().skip(2));
    }
    let mut home: Option<String> = None;
    let mut listen: Option<String> = None;
    let mut first_run = false;
    let mut web_root: Option<String> = None;
    let mut bundled: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--home" => home = Some(args.next().ok_or("--home needs a folder")?),
            "--listen" => listen = Some(args.next().ok_or("--listen needs an address")?),
            "--web-root" => web_root = Some(args.next().ok_or("--web-root needs a folder")?),
            "--first-run" => first_run = true,
            "--bundled" => bundled = Some(args.next().ok_or("--bundled needs a folder")?),
            "-h" | "--help" => {
                println!("bos-server [--home <dir>] [--listen <addr>] [--web-root <dir>] [--first-run] [--bundled <dir>]\nbos-server load --users <n> --duration <30s|10m|2h> [--home <dir>]   (a build with --features load)\nbos-server update-apply --home <dir> --prefix <dir> --health <url> --service <unit>   (the unit install.sh writes runs it)\nbos-server kit-check <kit.tar.gz> <kit.json>   (is this a whole, signed server kit?)\n\nBOS_TRUSTED_PROXIES_FILE=<file>   the addresses of the proxies in front, one a line, followed while it runs");
                return Ok(());
            }
            other => return Err(format!("unknown argument '{other}' (bos-server --help)")),
        }
    }
    let home = home.or_else(|| std::env::var("BATTALION_HOME").ok().filter(|h| !h.trim().is_empty())).ok_or("name the home: --home <dir> or BATTALION_HOME")?;
    let paths = battalion_host::Paths::new(home);
    paths.ensure().map_err(|e| format!("the home cannot be prepared: {e}"))?;
    // WEB-8: an older server refuses a newer home (state/home-version) before it touches anything.
    battalion_server::homeversion::guard(&paths.state_dir().join("home-version"), battalion_server::OS_VERSION)?;
    // One OS per home: the lock is held for the life of the process (the OS releases it when the process ends).
    let _one = hold_home(&paths)?;
    let mut settings = WebSettings::load(&paths);
    if let Some(l) = listen {
        settings.listen = l;
    }
    if let Some(r) = web_root {
        settings.root = r;
    }
    // SEC-FRONT-ADDRESS: where install.sh's bos-front-address service keeps the address of the https front, as it is now.
    if let Some(f) = std::env::var(battalion_server::TRUSTED_PROXIES_FILE).ok().filter(|f| !f.trim().is_empty()) {
        settings.trusted_proxies_file = f;
    }
    let pw_file = std::env::var(battalion_server::firstrun::OWNER_PASSWORD_FILE).ok();
    let owner_user = std::env::var(battalion_server::firstrun::OWNER_USER).ok();
    battalion_server::firstrun::prepare(&paths, first_run || settings.first_run_setup, pw_file.as_deref(), owner_user.as_deref())?;
    // A waiting first-run setup counts as login on: nothing but the setup is served until it is used.
    let login = login_on(&paths) || battalion_server::firstrun::pending(&paths);
    // Refuse a bad listen address before anything starts.
    battalion_server::check_listen(&settings.listen, login)?;
    if let Some(b) = bundled {
        battalion_host::shell::set_bundled_dir(b.into());
    }
    // ARMORY-SRV-1: the desktop's default store (packaging/first-run.json) while os.json names no source; before the Armory reads it.
    match battalion_server::seed_default_sources(&paths) {
        Ok(true) => battalion_host::oslog::line("bos-server: default Armory sources written to os.json".to_string()),
        Ok(false) => {}
        Err(e) => eprintln!("bos-server: Armory sources: {e}"),
    }
    let link_paths = paths.clone();
    let booted = start_core(paths);
    // RUNNING-TRUTH-1: nothing of the last run is running: say so before anything is served or updated.
    battalion_server::recover_apps(&booted.shell);
    // BOS-SRV-SOURCES-1: follow os.json `armory.sources`, the local repos and the remote catalogs live, as the desktop does.
    battalion_server::start_sources(&booted.shell);
    // MOD-HEADLESS-1: a build with the wasm runtime syncs the module feeds on a timer, as the desktop does.
    if cfg!(feature = "wasm") {
        battalion_server::start_module_feeds(&booted.shell);
    }
    // ENGINE-ACTIONS-1: an agent's app actions are answered by the app's engine, with no window open.
    battalion_server::start_action_inbox(&booted.shell);
    // WEB-APPS-1: the carried apps, before the gateway serves (a failure is logged; the others still install).
    booted.shell.ensure_bundled(&booted.shell.signed_in_uid());
    // WEB-7: a server samples by default; os.json `telemetry.enabled: false` turns it off. (The desktop passes false.)
    booted.shell.telemetry().start(true);
    let gateway = Gateway::start(booted.shell.clone(), settings, login).map_err(|e| format!("the gateway did not start: {e}"))?;
    battalion_host::oslog::line(format!("bos-server: serving http://{} (login {})", gateway.addr(), if login { "on" } else { "off" }));
    eprintln!("bos-server: serving http://{}", gateway.addr());
    // APPS-COME-BACK-1, on a server: the apps that ran run again, with nobody opening them.
    if let Err(e) = battalion_server::resume_apps(&booted.shell) {
        battalion_host::oslog::line(format!("bos-server: the apps that ran are not started again: {e}"));
    }
    // SETUP-2: while the first-run setup waits, the address to open to create the account (each start, until it is made).
    let public_url = std::env::var(battalion_server::firstrun::PUBLIC_URL).ok();
    battalion_server::firstrun::announce(&link_paths, &gateway.addr().to_string(), public_url.as_deref());
    let _caps = booted.caps;
    gateway.wait();
    Ok(())
}

/// `bos-server load --users N --duration 10m [--home <dir>]`: the load driver (feature `load`).
#[cfg(feature = "load")]
fn load() -> Result<(), String> {
    use battalion_server::load::{make_home, parse_duration, run, LoadOptions};
    let mut o = LoadOptions::default();
    let mut home: Option<std::path::PathBuf> = None;
    let mut args = std::env::args().skip(2);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--users" => o.users = args.next().and_then(|v| v.parse().ok()).ok_or("--users needs a number")?,
            "--duration" => o.duration = parse_duration(&args.next().ok_or("--duration needs a time (30s, 10m, 2h)")?)?,
            "--home" => home = Some(args.next().ok_or("--home needs a folder")?.into()),
            other => return Err(format!("unknown argument '{other}' (bos-server --help)")),
        }
    }
    // A test home of its own: never the real one. Without --home, a fresh folder under the temp dir (left for the operator to look at).
    let home = home.unwrap_or_else(|| std::env::temp_dir().join(format!("bos-load-{}", std::process::id())));
    let paths = battalion_host::Paths::new(home);
    paths.ensure().map_err(|e| format!("the test home cannot be prepared: {e}"))?;
    let _one = hold_home(&paths)?;
    let people = make_home(&paths, &o)?;
    println!("{}", run(paths, people, &o)?);
    Ok(())
}

#[cfg(not(feature = "load"))]
fn load() -> Result<(), String> {
    Err("this build has no load driver: build bos-server with --features load".into())
}
