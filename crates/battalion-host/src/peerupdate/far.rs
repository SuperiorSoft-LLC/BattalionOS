// SPDX-License-Identifier: MPL-2.0
//! The computer being updated: the four calls of its `update` capability (module text of [`super`]). The grant and the person were
//! checked by `peerlink::serve_call`; here the person also needs the right the same change needs on this computer.

use super::*;
use crate::peerlink::CallError;
use crate::shell::{access, ShellApi, ShellCtx};
use serde_json::{json, Value};
use std::io::{Seek, SeekFrom, Write};
use std::sync::Mutex;
use std::time::Duration;

/// How long a request may wait for the apply step before it counts as not started.
const PICKUP: Duration = Duration::from_secs(60);
/// The most app ids one state call looks at.
const MAX_APPS: usize = 16;
/// Kept free beside the package itself.
const DISK_MARGIN: u64 = 256 << 20;

/// The far side's memory: the app install running or last run. (A transfer is on disk, so it outlives a restart.)
#[derive(Default)]
pub struct Table {
    app: Mutex<Option<Run>>,
    /// One begin, chunk or apply at a time.
    gate: Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn err(code: &str, msg: impl Into<String>) -> CallError {
    CallError { code: code.into(), message: msg.into() }
}
fn io(e: std::io::Error) -> CallError {
    err("io", format!("the update could not be stored on that computer: {e}"))
}

pub fn serve(api: &ShellApi, id: &str, ctx: &ShellCtx, cmd: &str, args: &Value) -> Result<Value, CallError> {
    match cmd {
        STATE => state(api, args),
        BEGIN => begin(api, ctx, args),
        CHUNK => chunk(api, ctx, args),
        APPLY => apply(api, id, ctx, args),
        _ => Err(err("unsupported", crate::peers::not_callable(cmd))),
    }
}

/// The right the same change needs on this computer: updating the OS, or installing an app for everyone here.
fn may(ctx: &ShellCtx, what: &What) -> Result<(), CallError> {
    let ok = match what {
        What::Os => access::authorize_os(&ctx.label, &ctx.principal, "os_update_install").is_ok(),
        What::App { .. } => ctx.principal.holds("os.apps.install"),
    };
    if ok { Ok(()) } else { Err(err("permission", "the person who paired may not update that computer")) }
}

fn state(api: &ShellApi, args: &Value) -> Result<Value, CallError> {
    let want: Vec<&str> = args.get("apps").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).take(MAX_APPS).collect()).unwrap_or_default();
    let installed = api.core.armory.installed().map_err(|e| err("io", format!("the installed apps cannot be read: {e}")))?;
    let apps: Vec<Value> = want
        .into_iter()
        .filter(|a| access::app_label(a).is_ok())
        .map(|a| match installed.iter().find(|i| i.id == a) {
            Some(i) => json!({"id": a, "installed": true, "version": i.version}),
            None => json!({"id": a, "installed": false}),
        })
        .collect();
    let os = api.hooks().os_packages();
    Ok(json!({
        "name": api.core.peers.own_name(),
        "version": os.as_ref().map(|o| o.version.clone()),
        "platform": os.as_ref().map(|o| o.feed.platform.clone()),
        "appPlatform": crate::supervisor::platform_key(),
        "canUpdate": os.as_ref().is_some_and(|o| o.apply.is_some()),
        "how": os.as_ref().map_or("self", |o| o.how),
        "apps": apps,
        "osRun": os.as_ref().and_then(|o| os_run(api, o)),
        "appRun": lock(&api.core.peer_updates.far.app).clone(),
    }))
}

/// The OS update's state: a request nobody picked up yet, else what the apply step last wrote.
fn os_run(api: &ShellApi, os: &OsPackages) -> Option<Run> {
    let seam = os.apply.as_ref()?;
    let d = dir(&api.core.paths);
    if let Some(b) = crate::store::read_json::<Begin>(&d.join(REQUEST_FILE)).ok().flatten() {
        let waited = std::fs::metadata(d.join(REQUEST_FILE)).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).unwrap_or_default();
        let mut run = Run { id: b.sha256, version: b.version, from: os.version.clone(), text: "Waiting for the update step to start.".into(), ..Run::default() };
        if waited > PICKUP {
            run.phase = Phase::Failed;
            run.text = "The update step did not start on that computer. Run its installer once by hand. Nothing was changed.".into();
        }
        return Some(run);
    }
    crate::store::read_json::<Run>(&seam.state_file).ok().flatten()
}

fn busy(api: &ShellApi) -> bool {
    lock(&api.core.peer_updates.far.app).as_ref().is_some_and(|r| !r.phase.ended())
        || api.hooks().os_packages().and_then(|o| os_run(api, &o)).is_some_and(|r| !r.phase.ended())
}

/// Everything that can be refused before a byte is sent.
fn acceptable(api: &ShellApi, b: &Begin) -> Result<(), CallError> {
    if b.sha256.len() != 64 || !b.sha256.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) || !valid_version(&b.version) {
        return Err(err("bad_args", "that is not an update package's description"));
    }
    let max = api.core.peers.settings().update_max_bytes;
    if b.size == 0 || b.size > max {
        return Err(err("too_large", format!("the package is {} bytes; that computer takes at most {max}", b.size)));
    }
    let (mine, have) = match &b.what {
        What::Os => {
            let os = api.hooks().os_packages().filter(|o| o.apply.is_some()).ok_or_else(|| err("not_available", "that computer cannot update its BattalionOS this way"))?;
            (os.feed.platform, Some(os.version))
        }
        What::App { app } => {
            access::app_label(app).map_err(|_| err("bad_args", "that is not an app id"))?;
            let have = api.core.armory.installed().ok().and_then(|l| l.into_iter().find(|i| &i.id == app)).map(|i| i.version);
            (crate::supervisor::platform_key(), have)
        }
    };
    if b.platform != mine {
        return Err(err("wrong_platform", format!("the package is for {}; that computer is {mine}", b.platform)));
    }
    if let Some(v) = have.filter(|v| !newer(&b.version, v)) {
        return Err(err("not_newer", format!("{v} runs there already; {} is not newer", b.version)));
    }
    Ok(())
}

fn begin(api: &ShellApi, ctx: &ShellCtx, args: &Value) -> Result<Value, CallError> {
    let b: Begin = serde_json::from_value(args.clone()).map_err(|_| err("bad_args", "that is not an update package's description"))?;
    may(ctx, &b.what)?;
    acceptable(api, &b)?;
    let _one = lock(&api.core.peer_updates.far.gate);
    if busy(api) {
        return Err(err("busy", "an update is running on that computer already"));
    }
    let d = dir(&api.core.paths);
    std::fs::create_dir_all(&d).map_err(io)?;
    // A request nobody picked up (the apply step was missing) ends here; this package replaces it.
    let _ = std::fs::remove_file(d.join(REQUEST_FILE));
    let file = d.join(PACKAGE_FILE);
    // The same package as before: go on where it stopped. Another one replaces what was there.
    let same = crate::store::read_json::<Begin>(&d.join(INCOMING_FILE)).ok().flatten().is_some_and(|old| old.sha256 == b.sha256 && old.size == b.size);
    let mut have = if same { std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0) } else { 0 };
    if !same || have > b.size {
        have = 0;
        std::fs::File::create(&file).map_err(io)?;
    }
    if let Some(s) = crate::diskspace::disk_space(&d) {
        if s.free < (b.size - have).saturating_add(DISK_MARGIN) {
            return Err(err("no_space", "that computer has too little free disk space for the update"));
        }
    }
    crate::store::write_json(&d.join(INCOMING_FILE), &b).map_err(io)?;
    Ok(json!({"id": b.sha256, "have": have}))
}

/// SEC-LAND-1: delete what a transfer left in staging once nothing was added to it for `peers.updateKeepMs` (a day). Looked at on
/// every round of the link loop. A package waiting for the apply step is that step's.
pub fn drop_stale(api: &ShellApi) {
    let d = dir(&api.core.paths);
    if !d.is_dir() {
        return;
    }
    let _one = lock(&api.core.peer_updates.far.gate);
    if d.join(REQUEST_FILE).exists() || busy(api) {
        return;
    }
    let keep = Duration::from_millis(api.core.peers.settings().update_keep_ms);
    // A clock set back makes a file look new: it then stays until the clock passes it.
    let age = |p: &Path| std::fs::symlink_metadata(p).and_then(|m| m.modified()).ok().map(|t| t.elapsed().unwrap_or_default());
    let old = |p: &Path| age(p).is_none_or(|a| a >= keep);
    let (package, incoming) = (d.join(PACKAGE_FILE), d.join(INCOMING_FILE));
    // `begin` writes the one and each piece the other: a transfer taken up again after days is not stale.
    let mut gone: Vec<PathBuf> = if old(&package) && old(&incoming) { vec![package.clone(), incoming.clone()] } else { vec![] };
    // An app package whose install was cut off.
    gone.extend(std::fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| *p != package && *p != incoming && old(p)));
    for f in gone {
        if std::fs::remove_file(&f).is_ok() {
            crate::oslog::line(format!("peers: deleted an unfinished update package ({})", f.display()));
        }
    }
}

/// The transfer `args.id` names; anything else was replaced or never begun.
fn incoming(d: &Path, args: &Value) -> Result<Begin, CallError> {
    let id = args.get("id").and_then(Value::as_str).unwrap_or_default();
    crate::store::read_json::<Begin>(&d.join(INCOMING_FILE)).ok().flatten().filter(|b| b.sha256 == id).ok_or_else(|| err("no_transfer", "that transfer is not known there any more: start it again"))
}

fn chunk(api: &ShellApi, ctx: &ShellCtx, args: &Value) -> Result<Value, CallError> {
    use base64::Engine;
    let _one = lock(&api.core.peer_updates.far.gate);
    let d = dir(&api.core.paths);
    let b = incoming(&d, args)?;
    may(ctx, &b.what)?;
    let data = args.get("data").and_then(Value::as_str).and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok()).ok_or_else(|| err("bad_args", "a piece of the package is not readable"))?;
    let mut f = std::fs::OpenOptions::new().write(true).open(d.join(PACKAGE_FILE)).map_err(io)?;
    let have = f.metadata().map_err(io)?.len();
    if args.get("offset").and_then(Value::as_u64) != Some(have) {
        // A piece whose answer was lost: the sender asks `begin` again and goes on from `have`.
        return Err(err("offset", format!("that computer has {have} bytes")));
    }
    if have + data.len() as u64 > b.size {
        return Err(err("too_large", "more bytes than the package has"));
    }
    f.seek(SeekFrom::End(0)).map_err(io)?;
    f.write_all(&data).map_err(io)?;
    Ok(json!({"have": have + data.len() as u64}))
}

fn apply(api: &ShellApi, peer: &str, ctx: &ShellCtx, args: &Value) -> Result<Value, CallError> {
    let _one = lock(&api.core.peer_updates.far.gate);
    let d = dir(&api.core.paths);
    let b = incoming(&d, args)?;
    may(ctx, &b.what)?;
    acceptable(api, &b)?;
    if busy(api) {
        return Err(err("busy", "an update is running on that computer already"));
    }
    let file = d.join(PACKAGE_FILE);
    let have = std::fs::metadata(&file).map_err(io)?.len();
    if have != b.size {
        return Err(err("incomplete", format!("{have} of {} bytes arrived", b.size)));
    }
    let drop_it = |e: CallError| {
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_file(d.join(INCOMING_FILE));
        crate::oslog::line(format!("peers: refused the update {} from paired computer {peer}: {}", b.version, e.message));
        e
    };
    if sha256_file(&file).map_err(io)? != b.sha256 {
        return Err(drop_it(err("update_refused", "the package did not arrive whole; nothing was changed")));
    }
    let who = ctx.principal.uid.as_str().to_string();
    match &b.what {
        What::Os => {
            let os = api.hooks().os_packages().ok_or_else(|| err("not_available", "that computer cannot update its BattalionOS this way"))?;
            crate::armory::osupdate::verify_os_package(&api.core.paths, &os.feed, &b.sigs.to_os(&b.version), &file)
                .map_err(|e| drop_it(err("update_refused", format!("the package is not signed by a key that computer trusts ({e}); nothing was changed"))))?;
            // The apply step starts when this file is there, checks the package again and removes it.
            crate::store::write_json(&d.join(REQUEST_FILE), &b).map_err(io)?;
            let _ = std::fs::remove_file(d.join(INCOMING_FILE));
            crate::oslog::line(format!("peers: paired computer {peer} updates BattalionOS {} -> {} for '{who}'", os.version, b.version));
        }
        What::App { app } => {
            // A name of its own: the next transfer may start while this one installs.
            let pkg = d.join(format!("{app}.bosapp"));
            std::fs::rename(&file, &pkg).map_err(io)?;
            let _ = std::fs::remove_file(d.join(INCOMING_FILE));
            let run = Run { id: b.sha256.clone(), version: b.version.clone(), phase: Phase::Checking, text: format!("Installing {app} {}.", b.version), ..Run::default() };
            *lock(&api.core.peer_updates.far.app) = Some(run.clone());
            let (app, sigs, me) = (app.clone(), b.sigs.clone(), api.arc().ok_or_else(|| err("not_available", "that computer is shutting down"))?);
            let peer = peer.to_string();
            let work = move || {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| me.core.armory.install_sent(&pkg, &app, &sigs)));
                let _ = std::fs::remove_file(&pkg);
                let mut end = run;
                match r {
                    Ok(Ok((version, from))) => {
                        end.phase = Phase::Done;
                        end.text = format!("{app} {version} is installed.");
                        end.from = from.unwrap_or_default();
                        crate::oslog::line(format!("peers: paired computer {peer} installed {app} {version} for '{who}'"));
                        me.after_change(&who, crate::shell::change_of(&app, Some(end.from.as_str()).filter(|f| !f.is_empty()), Some(&version)));
                    }
                    Ok(Err(e)) => {
                        end.phase = Phase::Failed;
                        end.text = match &e {
                            crate::armory::ArmoryError::BadSignature(_) | crate::armory::ArmoryError::KeyChanged => format!("{app} was refused: it is not signed by a key that computer trusts ({e}). Nothing was changed."),
                            _ => format!("{app} was not installed: {e}"),
                        };
                        crate::oslog::line(format!("peers: {app} from paired computer {peer}: {e}"));
                        me.after_change(&who, crate::shell::Change::Failed { id: app.clone() });
                    }
                    Err(_) => {
                        end.phase = Phase::Failed;
                        end.text = format!("{app} was not installed: the install stopped unexpectedly.");
                    }
                }
                *lock(&me.core.peer_updates.far.app) = Some(end);
            };
            if std::thread::Builder::new().name("bos-peer-update".into()).spawn(work).is_err() {
                *lock(&api.core.peer_updates.far.app) = None;
                return Err(err("io", "that computer could not start the install"));
            }
        }
    }
    Ok(json!({"id": b.sha256, "started": true}))
}
