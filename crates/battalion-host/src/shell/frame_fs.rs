// SPDX-License-Identifier: MPL-2.0
//! WEB-1B: the state behind a frame's file calls (`os_frame_fs`) and "open with", moved from `battalion-desktop/src/commands.rs`
//! (where it was process statics) with no change of behaviour: every app's file watches and the one poller that looks at them,
//! the remote watches (FS-REMOTE-2), the cross-root jobs (FS-REMOTE-3) and the files "open with" handed to apps (OPEN-WITH-1).
//! A watch's change, a job's progress and a file handed over are shell events ([`ShellApi::emit`]), as they were Tauri emits.

use super::{events, ShellApi};
use crate::paths::Paths;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

type R<T> = Result<T, String>;

/// The frames' file state of one OS (one per [`ShellApi`]).
#[derive(Default)]
pub(crate) struct FrameState {
    /// FS-API-1: every app's file watches; one poller thread looks at them every `fs.watchPollMs` while any exist.
    /// WEB-FIX-2: kept per person (uid -> that person's scoped home, their watches): a second web user's watches are read from
    /// THEIR Files root, never the host session's.
    watches: Mutex<Option<HashMap<String, (Paths, crate::fs::Watches)>>>,
    poller: AtomicBool,
    /// LOCK-PERSON-1: in `remote`, `jobs` and `opens` an app is one person's ([`mine`]): another person's copy of it reaches none.
    /// FS-REMOTE-2: every app's open remote watches: app id -> [(watch id, stream)]. Dropping one ends its stream. PAIR-3: a
    /// peer root's watch ([`crate::roots::PeerWatch`]) is kept here too.
    remote: Mutex<Option<HashMap<String, Vec<(String, Box<dyn Send>)>>>>,
    remote_seq: AtomicU64,
    /// FS-REMOTE-3: every app's running cross-root jobs that have a page-given `job` id: (app id, job) -> its cancel flag.
    jobs: Mutex<Option<HashMap<(String, String), Arc<AtomicBool>>>>,
    /// OPEN-WITH-1: the files "open with" handed to apps in this OS session (pending paths, one-file grants).
    pub(crate) opens: Mutex<Option<crate::openwith::Opens>>,
    /// PAIR-3: the apps that listed roots, per person (uid -> app ids): each is told when one of that person's peer roots
    /// changes status. An app leaves it when its frame closes.
    root_listeners: Mutex<HashMap<String, std::collections::HashSet<String>>>,
    /// PAIR-3: the link table's status hook is set (once).
    peer_hook: AtomicBool,
}

/// FS-REMOTE-3: the longest `job` id a page may give.
const XFER_JOB_MAX_CHARS: usize = 64;
/// FS-REMOTE-3: the least time between two progress events of one job (the last one is always sent).
const XFER_PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// The key of person `uid`'s app `id` (neither holds a `/`).
pub(crate) fn mine(uid: &str, id: &str) -> String {
    format!("{uid}/{id}")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl ShellApi {
    /// FS-API-1: start the one poller (once): every `fs.watchPollMs` it reads the signed-in user's Files root (UR-FIX-2: looked up
    /// each round, per person (WEB-FIX-2: each watch is read from its own caller's root)) and tells the shell each change (`os://frame-fs-changed`).
    pub(crate) fn fs_poller(&self) {
        if self.core.frame.poller.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(me) = self.arc() else { return };
        let me = Arc::downgrade(&me);
        std::thread::spawn(move || loop {
            let Some(api) = me.upgrade() else { return };
            let homes: Vec<(String, Paths)> = lock(&api.core.frame.watches).get_or_insert_with(Default::default).iter().map(|(u, (p, _))| (u.clone(), p.clone())).collect();
            let wait = homes.iter().filter_map(|(_, p)| crate::fs::open_for(p).ok()).map(|f| f.settings.watch_poll_ms).min().unwrap_or(1000).max(50);
            drop(api);
            std::thread::sleep(std::time::Duration::from_millis(wait));
            let Some(api) = me.upgrade() else { return };
            for (uid, home) in homes {
                let Ok(fs) = crate::fs::open_for(&home) else { continue };
                let changes = match lock(&api.core.frame.watches).get_or_insert_with(Default::default).get_mut(&uid) {
                    Some((_, w)) => w.poll(&fs),
                    None => continue,
                };
                for (id, watch, c) in changes {
                    api.emit_user(&uid, events::FRAME_FS_CHANGED, json!({"id": id, "watch": watch, "path": c["path"], "change": c["change"]}));
                }
            }
        });
    }

    /// `os_fs_watch` / `os_fs_unwatch` on the local root, else the call itself.
    pub(crate) fn local_fs_call(&self, user: &crate::UserId, home: &Paths, fs: &crate::fs::Fs, id: &str, cmd: &'static str, args: &Value) -> R<Value> {
        use crate::fs::{UNWATCH, WATCH};
        let err = |e: crate::fs::FsError| format!("{e} [{}]", e.code());
        let mut ws = lock(&self.core.frame.watches);
        let ws = &mut ws.get_or_insert_with(Default::default).entry(user.as_str().to_string()).or_insert_with(|| (home.clone(), Default::default())).1;
        match cmd {
            WATCH => {
                let path = args.get("path").and_then(Value::as_str).unwrap_or("");
                let w = ws.add(fs, id, path).map_err(err)?;
                Ok(json!({"watch": w}))
            }
            UNWATCH => {
                let w = args.get("watch").and_then(Value::as_str).ok_or("os_fs_unwatch needs a watch [bad_args]")?;
                ws.remove(id, w).map_err(err)?;
                Ok(Value::Null)
            }
            _ => fs.call(cmd, args).map_err(err),
        }
    }

    /// FS-REMOTE-2: end app `id`'s remote watch `w`; false when it has none of that id.
    pub(crate) fn remote_unwatch(&self, uid: &str, id: &str, w: &str) -> bool {
        let mut m = lock(&self.core.frame.remote);
        let Some(list) = m.get_or_insert_with(Default::default).get_mut(&mine(uid, id)) else { return false };
        let before = list.len();
        list.retain(|(wid, _)| wid != w);
        before != list.len()
    }

    /// PAIR-3: app `id` of person `uid` listed roots: it is told `os://frame-fs-changed` `{id, root, status}` each time one of
    /// that person's peer roots changes status (the Files sidebar shows Offline at once). The link's hook is set once.
    pub(crate) fn listen_roots(&self, uid: &str, id: &str) {
        lock(&self.core.frame.root_listeners).entry(uid.to_string()).or_default().insert(id.to_string());
        if self.core.frame.peer_hook.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(me) = self.arc() else { return };
        let me = Arc::downgrade(&me);
        self.core.peer_links.on_status(Arc::new(move |peer, status| {
            let Some(api) = me.upgrade() else { return };
            let Some(p) = api.core.peers.get(peer) else { return };
            let apps: Vec<String> = lock(&api.core.frame.root_listeners).get(&p.uid).map(|s| s.iter().cloned().collect()).unwrap_or_default();
            for app in apps {
                api.emit_user(&p.uid, events::FRAME_FS_CHANGED, json!({"id": app, "root": peer, "status": status}));
            }
        }));
    }

    /// PAIR-QA: pairing `root` of person `uid` was unpaired here. The apps of that person that listed roots are told
    /// `{id, root, status: "unpaired"}` (Files reads the roots again, and the computer leaves its sidebar at once). The link's
    /// status hook cannot: it finds the person from the pairing record, which is already gone.
    pub(crate) fn tell_root_removed(&self, uid: &str, root: &str) {
        let apps: Vec<String> = lock(&self.core.frame.root_listeners).get(uid).map(|s| s.iter().cloned().collect()).unwrap_or_default();
        for app in apps {
            self.emit_user(uid, events::FRAME_FS_CHANGED, json!({"id": app, "root": root, "status": crate::peerlink::Status::Unpaired}));
        }
    }

    /// FS-REMOTE-2: a file call of app `id` on a remote root (`args.root` names one of `roots`). The call is made by the host,
    /// with the token it reads; the page gets the answer or the same `<text> [<code>]` refusal. A watch's changes come as the
    /// same `os://frame-fs-changed` event, with `root`. At most `fs.watchMax` remote watches an app. PAIR-3: a peer root the
    /// same way, over its link.
    pub(crate) fn remote_fs(&self, uid: &str, paths: &Paths, roots: &crate::roots::Roots, id: &str, cmd: &'static str, args: &Value) -> R<Value> {
        use crate::fs::{UNWATCH, WATCH};
        use crate::roots::Target;
        let target = roots.target(args).map_err(|e| e.to_string())?;
        let root_id = match &target {
            Target::Remote(r) => r.id.clone(),
            Target::Peer(p) => p.id.clone(),
            Target::Local => return Err("no such root [no_root]".into()),
        };
        match cmd {
            WATCH => {
                let max = crate::fs::Settings::load(paths).watch_max;
                let held = lock(&self.core.frame.remote).get_or_insert_with(Default::default).get(&mine(uid, id)).map_or(0, Vec::len);
                if held >= max {
                    let e = crate::fs::FsError::TooManyWatches(max);
                    return Err(format!("{e} [{}]", e.code()));
                }
                let key = mine(uid, id);
                let wid = format!("r{}", self.core.frame.remote_seq.fetch_add(1, Ordering::Relaxed) + 1);
                let path = args.get("path").and_then(Value::as_str).unwrap_or("").to_string();
                let (ev, app_id, w2, root, uid) = (self.events().clone(), id.to_string(), wid.clone(), root_id, uid.to_string());
                let on_change = move |c: Value| {
                    ev.publish_shell_user(&uid, None, events::FRAME_FS_CHANGED, json!({"id": app_id, "watch": w2, "root": root, "path": c["path"], "change": c["change"]}));
                };
                let stream: Box<dyn Send> = match &target {
                    Target::Remote(r) => Box::new(r.watch(&path, on_change).map_err(|e| e.to_string())?),
                    Target::Peer(p) => Box::new(p.watch(&path, on_change).map_err(|e| e.to_string())?),
                    Target::Local => unreachable!("checked above"),
                };
                lock(&self.core.frame.remote).get_or_insert_with(Default::default).entry(key).or_default().push((wid.clone(), stream));
                Ok(json!({"watch": wid}))
            }
            UNWATCH => {
                let w = args.get("watch").and_then(Value::as_str).ok_or("os_fs_unwatch needs a watch [bad_args]")?;
                if self.remote_unwatch(uid, id, w) {
                    Ok(Value::Null)
                } else {
                    let e = crate::fs::FsError::NoSuchWatch;
                    Err(format!("{e} [{}]", e.code()))
                }
            }
            _ => match &target {
                Target::Remote(r) => r.call(cmd, args).map_err(|e| e.to_string()),
                Target::Peer(p) => p.call(cmd, args).map_err(|e| e.to_string()),
                Target::Local => unreachable!("checked above"),
            },
        }
    }

    /// FS-REMOTE-3: `os_fs_cancel {job}`: stop app `id`'s running job; its own call then fails with `cancelled`.
    pub(crate) fn cancel_job(&self, uid: &str, id: &str, args: &Value) -> R<Value> {
        let job = args.get("job").and_then(Value::as_str).ok_or("os_fs_cancel needs a job [bad_args]")?;
        let m = lock(&self.core.frame.jobs);
        match m.as_ref().and_then(|m| m.get(&(mine(uid, id), job.to_string()))) {
            Some(flag) => {
                flag.store(true, Ordering::SeqCst);
                Ok(Value::Null)
            }
            None => Err("no such job [bad_args]".into()),
        }
    }

    /// FS-REMOTE-3: `os_fs_copy` / `os_fs_rename` from `root` to another `toRoot`, done by the host in chunks (`xfer`). With a
    /// `job` id the page gets `os_fs_progress` events (on the fs event channel) and may `os_fs_cancel` it.
    pub(crate) fn cross_root(&self, uid: &str, paths: &Paths, roots: &crate::roots::Roots, id: &str, cmd: &'static str, args: &Value) -> R<Value> {
        use crate::roots::Target;
        use crate::xfer::{transfer, End, Limits, LocalEnd};
        let mv = crate::xfer::is_move(cmd).unwrap_or(false);
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("{k} must be a string [bad_args]"));
        let (from, to) = (s("from")?, s("to")?);
        let job = match args.get("job") {
            None | Some(Value::Null) => None,
            Some(Value::String(j)) if !j.is_empty() && j.chars().count() <= XFER_JOB_MAX_CHARS => Some(j.clone()),
            Some(_) => return Err(format!("job must be a string of 1 to {XFER_JOB_MAX_CHARS} characters [bad_args]")),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(j) = &job {
            let mut m = lock(&self.core.frame.jobs);
            let m = m.get_or_insert_with(Default::default);
            if m.contains_key(&(mine(uid, id), j.clone())) {
                return Err(format!("job '{j}' is already running [bad_args]"));
            }
            m.insert((mine(uid, id), j.clone()), cancel.clone());
        }
        let key = job.clone().map(|j| (mine(uid, id), j));
        let out = (|| -> R<Value> {
            let settings = crate::fs::Settings::load(paths);
            let local = crate::fs::open_for(paths).map_err(|e| format!("{e} [{}]", e.code()))?;
            let le = LocalEnd(&local);
            let end = |v: Value| -> R<&dyn End> {
                let t: Target<'_> = roots.target(&json!({"root": v})).map_err(|e| e.to_string())?;
                Ok(t.end().unwrap_or(&le as &dyn End))
            };
            let src = end(args.get("root").cloned().unwrap_or(Value::Null))?;
            let dst = end(args.get("toRoot").cloned().unwrap_or(Value::Null))?;
            let mut last = std::time::Instant::now() - XFER_PROGRESS_EVERY;
            let mut on_progress = |p: &crate::xfer::Progress| {
                let Some(j) = &job else { return };
                let done = p.entries == p.total_entries && p.bytes == p.total_bytes;
                if done || last.elapsed() >= XFER_PROGRESS_EVERY {
                    last = std::time::Instant::now();
                    self.emit_user(uid, events::FRAME_FS_CHANGED, json!({"id": id, "job": j, "progress": p.to_json()}));
                }
            };
            transfer(src, &from, dst, &to, mv, Limits::from_settings(&settings), &cancel, &mut on_progress).map_err(|e| e.to_string())
        })();
        if let Some(k) = key {
            if let Some(m) = lock(&self.core.frame.jobs).as_mut() {
                m.remove(&k);
            }
        }
        out
    }

    /// FS-API-2: drop every file watch of person `uid`'s app `id` (its frame closed or the app stopped). No-op without watches.
    pub fn drop_fs_watches(&self, uid: &str, id: &str) {
        if let Some((_, ws)) = lock(&self.core.frame.watches).as_mut().and_then(|m| m.get_mut(uid)) {
            ws.clear_app(id);
        }
        let key = mine(uid, id);
        // FS-REMOTE-2: its remote watch streams end too.
        if let Some(m) = lock(&self.core.frame.remote).as_mut() {
            m.remove(&key);
        }
        // PAIR-3: it is no longer told about peer root status.
        if let Some(apps) = lock(&self.core.frame.root_listeners).get_mut(uid) {
            apps.remove(id);
        }
        // FS-REMOTE-3: its running cross-root jobs stop (each removes its own temp; no source is touched).
        self.stop_jobs(|app| app == key);
    }

    fn stop_jobs(&self, whose: impl Fn(&str) -> bool) {
        if let Some(m) = lock(&self.core.frame.jobs).as_ref() {
            m.iter().filter(|((app, _), _)| whose(app)).for_each(|(_, flag)| flag.store(true, Ordering::SeqCst));
        }
    }

    /// LOCK-PERSON-1: person `uid` is gone from this host: their watches, jobs and opened files end.
    pub(crate) fn frame_person_gone(&self, uid: &str) {
        let key = mine(uid, "");
        let f = &self.core.frame;
        lock(&f.watches).as_mut().map(|m| m.remove(uid));
        lock(&f.remote).as_mut().map(|m| m.retain(|k, _| !k.starts_with(&key)));
        lock(&f.root_listeners).remove(uid);
        lock(&f.opens).as_mut().map(|o| o.forget(&key));
        self.stop_jobs(|app| app.starts_with(&key));
    }

    /// OPEN-WITH-1: the "open with" table, under its lock.
    pub(crate) fn opens(&self) -> std::sync::MutexGuard<'_, Option<crate::openwith::Opens>> {
        lock(&self.core.frame.opens)
    }

    /// OPEN-WITH-1: the installed manifest of every installed app, by name (an app whose manifest no longer loads is left out).
    fn installed_manifests(&self) -> Vec<battalion_app_api::Manifest> {
        let list = self.core.armory.installed().unwrap_or_default();
        let mut out: Vec<_> = list.iter().filter_map(|a| super::manifest::manifest_of(&self.core.paths, &a.id).ok()).collect();
        out.sort_by_key(|m| m.name.to_lowercase());
        out
    }

    /// MOD-OPENWITH-1: the apps the `openwith.decide` call weighs: id, name, whether it has a page, the file types it declares.
    pub(crate) fn open_apps(&self) -> Value {
        json!(self
            .installed_manifests()
            .iter()
            .map(|m| json!({"id": m.id, "name": m.name, "ui": m.ui.is_some(), "fileTypes": m.file_types.iter().map(|t| json!({"label": t.label, "extensions": t.extensions, "mime": t.mime})).collect::<Vec<_>>()}))
            .collect::<Vec<_>>())
    }

    /// OPEN-WITH-1: hand file `rel` to app `target`: queue it, grant that one file when the app lacks files.read, open the app's
    /// view (`os://app-open`) and tell its frame (`os://open-file` `{id, path}`).
    pub(crate) fn deliver_open(&self, uid: &str, target: &str, rel: &str) -> R<Value> {
        let perms = super::manifest::permissions_of(&self.core.paths, target)?;
        let has_read = perms.iter().any(|p| p == crate::fs::PERMISSION);
        self.opens().get_or_insert_with(Default::default).deliver(&mine(uid, target), rel, has_read);
        self.emit_user(uid, events::APP_OPEN, target);
        self.emit_user(uid, events::OPEN_FILE, json!({"id": target, "path": rel}));
        Ok(json!({"opened": target, "path": rel}))
    }
}
