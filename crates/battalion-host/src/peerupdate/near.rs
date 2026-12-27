// SPDX-License-Identifier: MPL-2.0
//! The computer the person sits at: what a paired computer runs, what this one's own update sources have for it, and the job that
//! brings it there (download, check, send, wait for the result). `os_peer_update` (`shell::cmds`) is its one command.

use super::*;
use crate::armory::osupdate::OsUpdate;
use crate::armory::sent::AppOffer;
use crate::peerlink::CallError;
use crate::peers::PeerView;
use crate::shell::ShellApi;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The near side's memory, per pairing: the offers of the last check and the job.
#[derive(Default)]
pub struct Table {
    offers: Mutex<HashMap<String, Offers>>,
    jobs: Mutex<HashMap<String, Job>>,
}

#[derive(Clone, Default)]
struct Offers {
    /// What the far side ran when this was read (an offer is for a version and a platform).
    read_for: String,
    os: Option<OsUpdate>,
    /// Why there is no OS offer, when a source could not be used.
    note: Option<String>,
    apps: HashMap<String, AppOffer>,
}

/// One update, as the page shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub what: What,
    /// The app's name, or BattalionOS.
    pub name: String,
    pub version: String,
    pub step: Step,
    /// 0 to 100 while downloading or sending.
    pub percent: Option<u64>,
    pub text: String,
    pub rolled_back: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Downloading,
    Sending,
    Applying,
    Done,
    Failed,
}

impl Step {
    pub fn ended(self) -> bool {
        matches!(self, Step::Done | Step::Failed)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}
fn err(code: &str, msg: impl Into<String>) -> CallError {
    CallError { code: code.into(), message: msg.into() }
}

impl Table {
    /// The pairing is gone: its offers and its job go too.
    pub fn forget(&self, id: &str) {
        lock(&self.offers).remove(id);
        lock(&self.jobs).remove(id);
    }
    /// The job of pairing `id`, running or last run.
    pub fn job(&self, id: &str) -> Option<Job> {
        lock(&self.jobs).get(id).cloned()
    }
    fn set(&self, id: &str, j: Job) {
        // A pairing removed meanwhile stays gone.
        if let Some(slot) = lock(&self.jobs).get_mut(id) {
            *slot = j;
        }
    }
}

const OS_NAME: &str = "BattalionOS";

/// `step: "state"`: what `peer` runs, what this computer has for it, and the job. `check`: read the update sources now (network);
/// else the offers of the last check. A computer too old for this answers `{old: true, command}`.
pub fn state(api: &ShellApi, peer: &PeerView, apps: &[String], check: bool) -> Result<Value, CallError> {
    let t = &api.core.peer_updates.near;
    let job = t.job(&peer.id);
    let far = match api.core.peer_links.call(&peer.id, STATE, json!({"apps": apps})) {
        Ok(v) => v,
        Err(e) if e.code == "unsupported" => {
            // Only a page that asked to check waits for the sources; the command then names the newest bundle.
            let offer = if check { os_offer(api, crate::osupdate::SERVER_PLATFORM_KEY, "0.0.0").ok().and_then(|(o, _)| o) } else { None };
            return Ok(json!({"old": true, "note": e.message, "command": by_hand(offer.as_ref()), "job": job}));
        }
        // It restarts while an update is applied: the job says what is going on.
        Err(e) if job.as_ref().is_some_and(|j| !j.step.ended()) => return Ok(json!({"away": true, "note": e.message, "job": job})),
        Err(e) => return Err(e),
    };
    let text = |k: &str| far.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let key = format!("{} {} {}", text("platform"), text("version"), far["apps"]);
    let known = lock(&t.offers).get(&peer.id).filter(|o| o.read_for == key).cloned();
    let offers = match known {
        Some(o) if !check => o,
        None if !check => Offers::default(),
        _ => {
            let o = read_offers(api, &far, key);
            lock(&t.offers).insert(peer.id.clone(), o.clone());
            o
        }
    };
    let app_list: Vec<Value> = far["apps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            let o = a["id"].as_str().and_then(|id| offers.apps.get(id));
            json!({"id": a["id"], "installed": a["installed"], "version": a["version"], "offer": o.map(|o| json!({"version": o.version, "name": o.name}))})
        })
        .collect();
    let can = far["canUpdate"] == json!(true);
    Ok(json!({
        "old": false,
        "version": far["version"],
        "platform": far["platform"],
        "canUpdate": can,
        "how": far["how"],
        // An installer server without the apply step: the installer once, by hand.
        "command": (!can && far["how"] == "installer").then(|| by_hand(offers.os.as_ref())),
        "offer": offers.os.as_ref().map(|u| json!({"version": u.version, "notes": u.notes})),
        "note": offers.note,
        "apps": app_list,
        "job": job,
    }))
}

/// The newest OS package this computer's own channel has for `platform`, newer than `current`, and what could not be read.
fn os_offer(api: &ShellApi, platform: &str, current: &str) -> Result<(Option<OsUpdate>, Option<String>), String> {
    let os = api.hooks().os_packages().ok_or("this computer has no update source for BattalionOS")?;
    let feed = OsFeed { platform: platform.to_string(), ..os.feed };
    let c = api.core.armory.os_offer_for(&feed, os.prerelease_list.as_deref(), current).map_err(|e| e.to_string())?;
    Ok((c.offer, Some(c.problems.join("; ")).filter(|p| !p.is_empty())))
}

fn read_offers(api: &ShellApi, far: &Value, read_for: String) -> Offers {
    let mut o = Offers { read_for, ..Offers::default() };
    let (platform, version) = (far["platform"].as_str().unwrap_or_default(), far["version"].as_str().unwrap_or("0.0.0"));
    // Only a server takes its OS this way; a desktop or a phone has its own updater.
    if platform == crate::osupdate::SERVER_PLATFORM_KEY {
        match os_offer(api, platform, version) {
            Ok((offer, note)) => (o.os, o.note) = (offer, note),
            Err(e) => o.note = Some(e),
        }
        o.note = o.note.map(|n| crate::osupdate::short_error(&n));
    }
    let app_platform = far["appPlatform"].as_str().unwrap_or_default();
    for a in far["apps"].as_array().into_iter().flatten() {
        let Some(id) = a["id"].as_str() else { continue };
        if let Ok(Some(offer)) = api.core.armory.offer_for(id, app_platform) {
            if a["version"].as_str().is_none_or(|v| newer(&offer.version, v)) {
                o.apps.insert(id.to_string(), offer);
            }
        }
    }
    o
}

/// The one command that updates a server by hand (it also brings what updates need from then on). The installer is published
/// beside the bundle; a bundle from a local folder is copied there by the person.
pub fn by_hand(offer: Option<&OsUpdate>) -> String {
    let plain = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~:/%+=@".contains(&b));
    match offer {
        Some(u) if u.url.starts_with("https://") && plain(&u.url) => {
            let base = u.url.rsplit_once('/').map_or("", |(b, _)| b);
            let sha = if u.sha256.len() == 64 && plain(&u.sha256) { format!(" --sha256 {}", u.sha256) } else { String::new() };
            format!("curl -fsSL {base}/install.sh | sudo sh -s -- --bundle {}{sha}", u.url)
        }
        Some(u) if valid_version(&u.version) => format!("sudo sh install.sh --bundle bos-server-{}-linux-x86_64.tar.gz", u.version),
        _ => "sudo sh install.sh --bundle bos-server-<version>-linux-x86_64.tar.gz".into(),
    }
}

enum Package {
    Os(OsFeed, Box<OsUpdate>),
    App(Box<AppOffer>),
}

/// `step: "start"`: bring `what` on `peer` to the version the last check offered. The job runs on its own thread; `state` tells it.
pub fn start(api: &ShellApi, peer: &PeerView, what: What) -> Result<Value, CallError> {
    let t = &api.core.peer_updates.near;
    let offers = lock(&t.offers).get(&peer.id).cloned().unwrap_or_default();
    let nothing = || err("no_offer", "there is no newer version to send: check again first");
    let (name, version, platform, sigs, pkg) = match &what {
        What::Os => {
            let os = api.hooks().os_packages().ok_or_else(nothing)?;
            let u = offers.os.ok_or_else(nothing)?;
            let feed = OsFeed { platform: crate::osupdate::SERVER_PLATFORM_KEY.into(), ..os.feed };
            (OS_NAME.to_string(), u.version.clone(), feed.platform.clone(), SentSigs::of_os(&u), Package::Os(feed, Box::new(u)))
        }
        What::App { app } => {
            let o = offers.apps.get(app).cloned().ok_or_else(nothing)?;
            (o.name.clone(), o.version.clone(), o.platform.clone(), o.sigs.clone(), Package::App(Box::new(o)))
        }
    };
    let me = api.arc().ok_or_else(|| err("not_available", "this computer is shutting down"))?;
    let job = Job { what: what.clone(), name: name.clone(), version: version.clone(), step: Step::Downloading, percent: None, text: format!("Getting {name} {version}."), rolled_back: false };
    {
        let mut jobs = lock(&t.jobs);
        if jobs.get(&peer.id).is_some_and(|j| !j.step.ended()) {
            return Err(err("busy", format!("{} is being updated already", peer.name)));
        }
        jobs.insert(peer.id.clone(), job.clone());
    }
    let sender = Sender { api: me, peer: peer.clone(), job: job.clone() };
    let begin = Begin { what, version, platform, size: 0, sha256: String::new(), sigs };
    if std::thread::Builder::new().name("bos-peer-update".into()).spawn(move || sender.run(pkg, begin)).is_err() {
        lock(&t.jobs).remove(&peer.id);
        return Err(err("io", "the update could not start"));
    }
    Ok(json!({"job": job}))
}

struct Sender {
    api: Arc<ShellApi>,
    peer: PeerView,
    job: Job,
}

impl Sender {
    fn run(mut self, pkg: Package, begin: Begin) {
        let file = self.api.core.paths.staging().join(format!("peer-{}.pkg", self.peer.id));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.work(&pkg, begin, &file))).unwrap_or_else(|_| Err("the update stopped unexpectedly on this computer".into()));
        let _ = std::fs::remove_file(&file);
        // What runs there may have changed: the next check reads the offers again.
        lock(&self.api.core.peer_updates.near.offers).remove(&self.peer.id);
        match r {
            Ok(end) => {
                self.job.rolled_back = end.rolled_back;
                let done = end.phase == Phase::Done;
                // An app by its name, not the id the other computer knows it by.
                let text = if done && matches!(self.job.what, What::App { .. }) { format!("{} {} is installed on {}.", self.job.name, self.job.version, self.peer.name) } else { end.text };
                self.show(if done { Step::Done } else { Step::Failed }, None, text);
            }
            Err(text) => self.show(Step::Failed, None, text),
        }
        crate::oslog::line(format!("peers: {} {} on {}: {}", self.job.name, self.job.version, self.peer.id, self.job.text));
    }

    fn show(&mut self, step: Step, percent: Option<u64>, text: impl Into<String>) {
        (self.job.step, self.job.percent, self.job.text) = (step, percent, text.into());
        self.api.core.peer_updates.near.set(&self.peer.id, self.job.clone());
    }

    fn work(&mut self, pkg: &Package, mut b: Begin, file: &Path) -> Result<Run, String> {
        let label = format!("{} {}", self.job.name, self.job.version);
        let armory = self.api.core.armory.clone();
        match pkg {
            Package::Os(feed, u) => armory.os_fetch_package(feed, u, file, &mut |got, total| {
                let pc = (total > 0).then(|| got * 100 / total);
                self.show(Step::Downloading, pc, format!("Getting {label}."));
            }),
            Package::App(o) => armory.fetch_offer(o, file),
        }
        .map_err(|e| format!("{label} could not be downloaded here: {e}. Nothing was changed on {}.", self.peer.name))?;
        b.size = std::fs::metadata(file).map_err(|e| e.to_string())?.len();
        b.sha256 = sha256_file(file).map_err(|e| e.to_string())?;
        self.send(&b, file, &label)?;
        self.show(Step::Applying, None, format!("{} checks and applies {label}.", self.peer.name));
        match self.api.core.peer_links.call(&self.peer.id, APPLY, json!({"id": b.sha256})) {
            Ok(_) => {}
            // The answer was lost on the way: what happened is read below.
            Err(e) if cut(&e) => {}
            Err(e) => return Err(self.refusal(&e)),
        }
        self.outcome(&b, &label)
    }

    /// A refusal by the other computer, in a sentence.
    fn refusal(&self, e: &CallError) -> String {
        match e.code.as_str() {
            "permission" => format!("{} does not let this computer update it (Settings > Paired computers > Can update this computer, on it).", self.peer.name),
            _ => format!("{} refused the update: {}.", self.peer.name, e.message.trim_end_matches('.')),
        }
    }

    /// Send the package. A link that drops is waited for (`peers.updateResumeMs`), then the transfer goes on where it stopped.
    fn send(&mut self, b: &Begin, file: &Path, label: &str) -> Result<(), String> {
        use base64::Engine;
        use std::io::{Seek, SeekFrom};
        let s = self.api.core.peers.settings().clone();
        let links = self.api.core.peer_links.clone();
        let mut f = std::fs::File::open(file).map_err(|e| e.to_string())?;
        let mut cut_at: Option<Instant> = None;
        // A piece is a third larger as text and must fit one frame.
        let mut buf = vec![0u8; s.update_chunk_bytes.min(s.max_frame_bytes / 2).max(1)];
        let text = format!("Sending {label} to {}.", self.peer.name);
        'transfer: loop {
            let mut have = match links.call(&self.peer.id, BEGIN, serde_json::to_value(b).map_err(|e| e.to_string())?) {
                Ok(v) => v.get("have").and_then(Value::as_u64).unwrap_or(0),
                Err(e) if cut(&e) => {
                    self.wait_for_link(&mut cut_at, label)?;
                    continue;
                }
                Err(e) => return Err(self.refusal(&e)),
            };
            while have < b.size {
                self.show(Step::Sending, Some(have * 100 / b.size), text.clone());
                f.seek(SeekFrom::Start(have)).map_err(|e| e.to_string())?;
                let n = f.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    return Err("the downloaded package changed on this computer; try again".into());
                }
                match links.call(&self.peer.id, CHUNK, json!({"id": b.sha256, "offset": have, "data": base64::engine::general_purpose::STANDARD.encode(&buf[..n])})) {
                    Ok(v) => {
                        have = v.get("have").and_then(Value::as_u64).unwrap_or(have + n as u64);
                        cut_at = None;
                    }
                    Err(e) if cut(&e) || e.code == "offset" || e.code == "no_transfer" => {
                        self.wait_for_link(&mut cut_at, label)?;
                        continue 'transfer;
                    }
                    Err(e) => return Err(self.refusal(&e)),
                }
            }
            return Ok(());
        }
    }

    fn wait_for_link(&mut self, cut_at: &mut Option<Instant>, label: &str) -> Result<(), String> {
        let s = self.api.core.peers.settings().clone();
        let since = *cut_at.get_or_insert_with(Instant::now);
        if since.elapsed() >= Duration::from_millis(s.update_resume_ms) {
            return Err(format!("The connection to {} was lost while sending {label}. Nothing was changed there. Try again: it goes on where it stopped.", self.peer.name));
        }
        if self.api.core.peers.get(&self.peer.id).is_none() {
            return Err(format!("{} is no longer paired", self.peer.name));
        }
        let percent = self.job.percent;
        self.show(Step::Sending, percent, format!("Waiting for {} to come back.", self.peer.name));
        self.nudge();
        std::thread::sleep(Duration::from_millis(s.update_poll_ms.max(1)));
        Ok(())
    }

    /// No socket: dial now instead of at the end of the backoff.
    fn nudge(&self) {
        let links = &self.api.core.peer_links;
        if !links.is_online(&self.peer.id) {
            links.reconnect(&self.peer.id);
        }
    }

    /// Ask until the other computer says how it ended. It restarts meanwhile, so an unanswered call is only a reason to ask again.
    fn outcome(&mut self, b: &Begin, label: &str) -> Result<Run, String> {
        let s = self.api.core.peers.settings().clone();
        let until = Instant::now() + Duration::from_millis(s.update_wait_ms);
        let key = if b.what == What::Os { "osRun" } else { "appRun" };
        while Instant::now() < until {
            match self.api.core.peer_links.call(&self.peer.id, STATE, json!({})) {
                Ok(v) => {
                    if let Some(run) = v.get(key).and_then(|r| serde_json::from_value::<Run>(r.clone()).ok()).filter(|r| r.id == b.sha256) {
                        if run.phase.ended() {
                            return Ok(run);
                        }
                        let text = format!("{}: {}", self.peer.name, run.text);
                        if text != self.job.text {
                            self.show(Step::Applying, None, text);
                        }
                    }
                }
                Err(e) if cut(&e) => {
                    self.show(Step::Applying, None, format!("{} restarts for {label}. Waiting for it to come back.", self.peer.name));
                    self.nudge();
                }
                Err(e) => return Err(self.refusal(&e)),
            }
            if self.api.core.peers.get(&self.peer.id).is_none() {
                return Err(format!("{} is no longer paired; how the update ended is not known here", self.peer.name));
            }
            std::thread::sleep(Duration::from_millis(s.update_poll_ms.max(1)));
        }
        Err(format!("{} did not say how the update ended. Check that it is on; if it does not come back, look at its log there (journalctl -u bos-update).", self.peer.name))
    }
}

/// The link dropped, or the answer did not come: not a refusal.
fn cut(e: &CallError) -> bool {
    matches!(e.code.as_str(), "unreachable" | "timeout")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_by_hand_names_the_published_bundle_and_never_odd_characters() {
        let sha = "a".repeat(64);
        let mut u = OsUpdate { version: "0.2.23".into(), url: "https://x.example/r/v0.2.23/bos-server-0.2.23-linux-x86_64.tar.gz".into(), sha256: sha.clone(), ..Default::default() };
        assert_eq!(by_hand(Some(&u)), format!("curl -fsSL https://x.example/r/v0.2.23/install.sh | sudo sh -s -- --bundle https://x.example/r/v0.2.23/bos-server-0.2.23-linux-x86_64.tar.gz --sha256 {sha}"));
        u.url = "https://x.example/a;rm -rf /".into();
        assert_eq!(by_hand(Some(&u)), "sudo sh install.sh --bundle bos-server-0.2.23-linux-x86_64.tar.gz");
        u.url = "file:///C:/repo/os/b.tar.gz".into();
        assert_eq!(by_hand(Some(&u)), "sudo sh install.sh --bundle bos-server-0.2.23-linux-x86_64.tar.gz");
        u.version = "1 $(x)".into();
        assert!(by_hand(Some(&u)).contains("<version>") && by_hand(None).contains("<version>"));
    }
}
