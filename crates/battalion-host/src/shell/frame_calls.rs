// SPDX-License-Identifier: MPL-2.0
//! The native calls an app's page may ask the OS for from its frame (BOS-25): pick a folder or a file, open a link in the system
//! browser, open and close a sign-in window. Pure rules, tested without a window: which manifest permission each needs, which
//! addresses may open, which window label the sign-in window gets. The app is always the frame that asked (never an argument).

use battalion_app_api::manifest::{CollectionAccess, CollectionSpec};

/// COLL-SYNC-2: the `collections` of a manifest.
pub type Collections = std::collections::BTreeMap<String, CollectionSpec>;

/// The page-facing command names (frozen in docs/commands.md, "Added by BOS-25").
pub const PICK_FOLDER: &str = "os_pick_folder";
pub const PICK_FILE: &str = "os_pick_file";
pub const OPEN_EXTERNAL: &str = "os_open_external";
pub const LOGIN_WINDOW_OPEN: &str = "os_login_window_open";
pub const LOGIN_WINDOW_CLOSE: &str = "os_login_window_close";
/// AND-4: a notice on the app's own notification channel (`notifications`), and a QR code scanned by the OS (`scan.code`).
pub const NOTIFY: &str = "os_notify";
pub const SCAN_CODE: &str = "os_scan_code";
/// PHONE-1: the page asks the phone to place a call (`phone.call`). The OS always shows its OWN confirm sheet first; the page
/// never dials. Phone only: the desktop answers [`PHONE_ONLY`].
pub const PHONE_CALL: &str = "os_phone_call";
/// PHONE-1: the desktop's plain answer to `os_phone_call`.
pub const PHONE_ONLY: &str = "calls are only on the phone [not_available]";

/// OS-WINDOW-1 (WM-2): the page-facing window call names (frozen in docs/commands.md). WEB-1B: named here with the permission rule
/// that reads them; the desktop's window engine (`battalion-desktop/src/win_calls.rs`) re-exports them.
pub mod win_calls {
    pub const OPEN: &str = "os_win_open";
    pub const CLOSE: &str = "os_win_close";
    pub const MINIMIZE: &str = "os_win_minimize";
    pub const RESTORE: &str = "os_win_restore";
    pub const MAXIMIZE: &str = "os_win_maximize";
    pub const FOCUS: &str = "os_win_focus";
    pub const SNAP: &str = "os_win_snap";
    pub const SET: &str = "os_win_set";
    pub const LIST: &str = "os_win_list";
    /// Every page-facing window call (frozen in docs/commands.md). The shell serves each as `os_frame_win_<x>`.
    pub const COMMANDS: &[&str] = &[OPEN, CLOSE, MINIMIZE, RESTORE, MAXIMIZE, FOCUS, SNAP, SET, LIST];
}

/// The one manifest permission each call needs; `None` = not a native call (refused by the caller).
pub fn permission_for(cmd: &str) -> Option<&'static str> {
    use battalion_app_api::manifest::{PERM_FILES_USER, PERM_LOGIN_WINDOW, PERM_NETWORK, PERM_NOTIFICATIONS, PERM_PHONE_CALL, PERM_SCAN_CODE, PERM_WINDOW};
    match cmd {
        PHONE_CALL => Some(PERM_PHONE_CALL),
        PICK_FOLDER | PICK_FILE => Some(PERM_FILES_USER),
        OPEN_EXTERNAL => Some(PERM_NETWORK),
        LOGIN_WINDOW_OPEN | LOGIN_WINDOW_CLOSE => Some(PERM_LOGIN_WINDOW),
        NOTIFY => Some(PERM_NOTIFICATIONS),
        SCAN_CODE => Some(PERM_SCAN_CODE),
        // WM-2 (OS-WINDOW-1 2.7): every window call needs `window`.
        c if win_calls::COMMANDS.contains(&c) => Some(PERM_WINDOW),
        // FS-API-1: list, stat, read and watch under the OS root need `files.read`; FS-API-2: the write side needs `files.write`.
        c if crate::fs::permission_for(c).is_some() => crate::fs::permission_for(c),
        _ => None,
    }
}

/// Is app `id` (its manifest's `permissions`) allowed `cmd`? The refusal names the permission to add.
pub fn require(id: &str, permissions: &[String], cmd: &str) -> Result<(), String> {
    let need = permission_for(cmd).ok_or_else(|| format!("'{cmd}' is not a native call"))?;
    if permissions.iter().any(|p| p == need) {
        Ok(())
    } else {
        Err(format!("app '{id}' has no '{need}' permission in its manifest, so '{cmd}' is refused [permission]"))
    }
}

/// COLL-SYNC-2: may app `id`, which lacks the whole-root permission for `cmd`, make this file call because of the
/// collections it declares? Only under `Collections/<slug>/` of a declared slug, writes only with `readwrite`, only on the
/// local root, and never through a link. Every path passes [`crate::fs::check_rel`] first.
pub fn collection_call(id: &str, declared: &Collections, fs: &crate::fs::Fs, cmd: &str, args: &serde_json::Value) -> Result<(), String> {
    use crate::fs::{CANCEL, COPY, DELETE, LIST, MKDIR, READ, RENAME, STAT, TRASH, UNWATCH, WATCH, WRITE};
    let refused = |why: &str| format!("app '{id}' may use files only under its declared collections: {why}, so '{cmd}' is refused [permission]");
    if declared.is_empty() {
        return Err(refused("it declares none"));
    }
    for key in ["root", "toRoot"] {
        match args.get(key) {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::String(r)) if r == crate::roots::LOCAL => {}
            Some(_) => return Err(refused("another file root")),
        }
    }
    // (the argument that holds the path, whether the call changes it)
    let paths: &[(&str, bool)] = match cmd {
        // They end the app's own watch or job and name no path.
        UNWATCH | CANCEL => return Ok(()),
        LIST | STAT | READ | WATCH => &[("path", false)],
        WRITE | MKDIR | TRASH | DELETE => &[("path", true)],
        RENAME => &[("from", true), ("to", true)],
        COPY => &[("from", false), ("to", true)],
        _ => return Err(refused("not a call on a collection")),
    };
    for &(key, write) in paths {
        let path = match args.get(key) {
            Some(serde_json::Value::String(p)) => p.as_str(),
            _ => return Err(refused("no path")),
        };
        let segs = crate::fs::check_rel(path, fs.settings.max_path_chars).map_err(|e| format!("{e} [{}]", e.code()))?;
        let top = segs.first() == Some(&crate::collections::FOLDER);
        // `mkdir` of the folders on the way: a store makes each one and takes "exists" for an answer.
        let parent = cmd == MKDIR && top && segs.len() <= 2;
        let access = match segs.get(1) {
            Some(slug) if top => declared.get(*slug).map(|c| c.access),
            None if parent => declared.values().map(|c| c.access).find(|a| *a == CollectionAccess::ReadWrite).or_else(|| declared.values().map(|c| c.access).next()),
            _ => None,
        };
        let Some(access) = access else { return Err(refused("the path is outside them")) };
        if crate::collections::first_link(fs, &segs).is_some() {
            return Err(refused("the path goes through a link"));
        }
        if parent && fs.resolve(path).is_ok_and(|p| p.is_dir()) {
            continue; // nothing is made: the call answers "exists"
        }
        if write && access != CollectionAccess::ReadWrite {
            return Err(refused("the collection is read only"));
        }
        // The collection folder itself is made, listed and watched, never written over, moved or removed.
        if write && cmd != MKDIR && segs.len() < 3 {
            return Err(refused("the collection folder itself cannot be changed"));
        }
        // A copy reads through links, so a folder that holds one is not copied.
        if cmd == COPY && key == "from" && holds_link(&fs.resolve(path).map_err(|e| e.to_string())?, fs.settings.copy_max_entries) {
            return Err(refused("the folder holds a link"));
        }
    }
    Ok(())
}

/// A link anywhere below `dir`, or more entries than `max` (then it cannot be told, so it counts as one).
fn holds_link(dir: &std::path::Path, max: usize) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            seen += 1;
            let Ok(m) = std::fs::symlink_metadata(e.path()) else { return true };
            if seen > max || crate::fs::is_link(&m) {
                return true;
            }
            if m.is_dir() {
                stack.push(e.path());
            }
        }
    }
    false
}

/// COLL-SYNC-12: the collections a file call changes inside (`Collections/<slug>/<something>` on the local root, as the
/// write side names it: `path` of write, mkdir, trash and delete, `from` and `to` of rename, `to` of copy). The phone marks
/// each one changed (`pcsync::local_change`) once the call succeeded, so its debounced round carries the edit to the PC.
pub fn changed_collections(cmd: &str, args: &serde_json::Value) -> Vec<String> {
    use crate::fs::{COPY, DELETE, MKDIR, RENAME, TRASH, WRITE};
    let keys: &[&str] = match cmd {
        WRITE | MKDIR | TRASH | DELETE => &["path"],
        RENAME => &["from", "to"],
        COPY => &["to"],
        _ => return Vec::new(),
    };
    for key in ["root", "toRoot"] {
        match args.get(key) {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::String(r)) if r == crate::roots::LOCAL => {}
            Some(_) => return Vec::new(),
        }
    }
    let mut out: Vec<String> = Vec::new();
    for key in keys {
        let Some(path) = args.get(*key).and_then(serde_json::Value::as_str) else { continue };
        let segs: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty() && *s != ".").collect();
        if segs.len() >= 3 && segs[0] == crate::collections::FOLDER && crate::collsync::safe_slug(segs[1]) && !out.iter().any(|s| s == segs[1]) {
            out.push(segs[1].to_string());
        }
    }
    out
}

fn clean(s: &str) -> bool {
    !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// After `prefix`, a non-empty host (not another slash).
fn web_with_host(lower: &str, prefix: &str) -> bool {
    lower.starts_with(prefix) && lower.len() > prefix.len() && !lower[prefix.len()..].starts_with('/')
}

/// A link the system browser may open: `http`, `https` or `mailto` only, no spaces or control characters, at most 2048 bytes.
pub fn external_link(url: &str) -> Result<String, String> {
    let u = url.trim();
    if u.is_empty() || u.len() > 2048 || !clean(u) {
        return Err("not a link that can be opened".into());
    }
    let lower = u.to_ascii_lowercase();
    if web_with_host(&lower, "http://") || web_with_host(&lower, "https://") || (lower.starts_with("mailto:") && lower.len() > "mailto:".len()) {
        Ok(u.to_string())
    } else {
        Err("only http, https and mailto links open in the browser".into())
    }
}

/// An address the sign-in window may load: `http` or `https` with a host.
pub fn login_url(url: &str) -> Result<String, String> {
    let u = url.trim();
    if u.len() > 2048 || !clean(u) {
        return Err("not a web address".into());
    }
    let lower = u.to_ascii_lowercase();
    if web_with_host(&lower, "http://") || web_with_host(&lower, "https://") {
        Ok(u.to_string())
    } else {
        Err("only web addresses open in the sign-in window".into())
    }
}

/// The label of the sign-in window of app `id`. It is not `main`, `login` or `app-*`, so it has no capability and no command.
pub fn login_label(id: &str) -> String {
    format!("frame-login-{id}")
}

/// The app id of a sign-in window label, if it is one.
pub fn login_label_app(label: &str) -> Option<&str> {
    label.strip_prefix("frame-login-").filter(|i| battalion_app_api::manifest::valid_id(i))
}

/// A dialog title: at most 120 characters, no control characters; empty becomes `fallback`.
pub fn dialog_title(title: Option<&str>, fallback: &str) -> String {
    let t: String = title.unwrap_or("").chars().filter(|c| !c.is_control()).take(120).collect();
    if t.trim().is_empty() {
        fallback.to_string()
    } else {
        t
    }
}

/// The permission a phone never grants, whatever the manifest says: Android does not let an app start a program it downloaded.
pub const PHONE_NEVER: &str = "process.spawn";

/// AND-4: the calls a phone serves natively (the Android side runs them in the app's own slot): the call name the slot knows.
pub fn phone_call_name(cmd: &str) -> Option<&'static str> {
    match cmd {
        PICK_FOLDER => Some("pick_folder"),
        PICK_FILE => Some("pick_file"),
        OPEN_EXTERNAL => Some("open_external"),
        NOTIFY => Some("notify"),
        SCAN_CODE => Some("scan_code"),
        PHONE_CALL => Some("phone_call"),
        // AND-6: the sign-in window of an app is a sign-in view over the app's own slot.
        LOGIN_WINDOW_OPEN => Some("login_open"),
        LOGIN_WINDOW_CLOSE => Some("login_close"),
        _ => None,
    }
}

/// Short single-line text: control characters dropped, at most `max` characters.
fn short(v: Option<&serde_json::Value>, max: usize) -> String {
    v.and_then(|v| v.as_str()).unwrap_or("").chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

/// AND-4: the check of a phone call of app `id` (its manifest `permissions`): the permission, then the arguments, made safe for
/// the slot. Returns `{call, args}` for the Android side. `process.spawn` (and any call that would need it) is always refused.
pub fn phone_call(id: &str, permissions: &[String], cmd: &str, args: &serde_json::Value) -> Result<serde_json::Value, String> {
    use serde_json::json;
    if cmd == PHONE_NEVER || cmd.contains("spawn") {
        return Err("starting a program is never allowed on a phone (Android does not let an app run a program it downloaded)".into());
    }
    let call = phone_call_name(cmd).ok_or_else(|| format!("'{cmd}' is not available on this device [not_available]"))?;
    require(id, permissions, cmd)?;
    let args = match cmd {
        PICK_FOLDER => json!({"title": dialog_title(args.get("title").and_then(|t| t.as_str()), "Choose a folder")}),
        PICK_FILE => json!({"title": dialog_title(args.get("title").and_then(|t| t.as_str()), "Choose a file")}),
        LOGIN_WINDOW_OPEN => json!({"url": login_url(args.get("url").and_then(|u| u.as_str()).ok_or("os_login_window_open needs a url")?)?}),
        OPEN_EXTERNAL => json!({"url": external_link(args.get("url").and_then(|u| u.as_str()).ok_or("os_open_external needs a url")?)?}),
        // REF-NOTE-1: the same check as the desktop (`notice`): `text` or `body`, `tag` and `route` all reach the slot.
        NOTIFY => {
            let n = notice(args)?;
            json!({"title": n.title, "text": n.text, "tag": n.tag, "route": n.route})
        }
        // PHONE-1: a checked number and the words of the confirm sheet. Nothing here can skip the sheet: the slot shows it for
        // every `phone_call`, and any other argument (`confirm: false`, ...) is dropped.
        PHONE_CALL => {
            let c = call_request(args)?;
            json!({"number": c.number, "label": c.label, "onBehalfOf": c.on_behalf_of})
        }
        _ => json!({}),
    };
    Ok(json!({"call": call, "args": args}))
}

/// PHONE-1: the digits a phone number may have (E.164 allows 15; at least 3, e.g. a short service number).
pub const PHONE_DIGITS: std::ops::RangeInclusive<usize> = 3..=15;

/// PHONE-1: a phone number made safe to dial: an optional leading `+`, then digits only. Spaces and `-` `.` `(` `)` `/` are
/// dropped and a `tel:` prefix is allowed. Letters, `*`, `#`, `,`, `;` (codes, pauses, USSD) and anything else are refused, as
/// are an empty number, a `+` not at the start, and a digit count outside [`PHONE_DIGITS`].
pub fn phone_number(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    let t = match t.get(..4) {
        Some(p) if p.eq_ignore_ascii_case("tel:") => &t[4..],
        _ => t,
    };
    if t.is_empty() {
        return Err("os_phone_call needs a number [bad_args]".into());
    }
    if t.len() > 64 {
        return Err("that is not a phone number (too long) [bad_args]".into());
    }
    let mut out = String::new();
    for (i, c) in t.chars().enumerate() {
        match c {
            '0'..='9' => out.push(c),
            '+' if i == 0 => out.push('+'),
            ' ' | '-' | '.' | '(' | ')' | '/' => {}
            _ => return Err(format!("that is not a phone number ('{}' is not allowed; digits, spaces and a leading + only) [bad_args]", c.escape_default())),
        }
    }
    let digits = out.trim_start_matches('+').len();
    if !PHONE_DIGITS.contains(&digits) {
        return Err(format!("that is not a phone number ({digits} digits; {} to {} expected) [bad_args]", PHONE_DIGITS.start(), PHONE_DIGITS.end()));
    }
    Ok(out)
}

/// PHONE-1: a checked call request: the number to dial, the name the confirm sheet shows (`label`, up to 60), and who the app
/// asks for (`onBehalfOf`, up to 60, e.g. an agent). The sheet names the app itself from the OS's own record, never from these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallRequest {
    pub number: String,
    pub label: Option<String>,
    pub on_behalf_of: Option<String>,
}

/// PHONE-1: the checked request of `os_phone_call` (`number`, `label?`, `onBehalfOf?`).
pub fn call_request(args: &serde_json::Value) -> Result<CallRequest, String> {
    let number = phone_number(args.get("number").and_then(|n| n.as_str()).unwrap_or(""))?;
    let label = Some(short(args.get("label"), 60)).filter(|l| !l.is_empty());
    let on_behalf_of = Some(short(args.get("onBehalfOf"), 60)).filter(|l| !l.is_empty());
    Ok(CallRequest { number, label, on_behalf_of })
}

/// BOS-NOTIFY-1: the notices one app may show on the desktop in a minute; more are refused (a page cannot flood the person).
pub const NOTIFY_PER_MINUTE: usize = 10;

/// BOS-NOTIFY-1: a desktop notice of an app, made safe: `title` (up to 80), `text` (up to 400), `tag` (a repeat with the same tag
/// replaces the shown one; up to 64 of `A-Za-z0-9_.:-`) and `route` (handed back to the page on a click; up to 512).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub text: String,
    pub tag: Option<String>,
    pub route: Option<String>,
}

/// The checked notice of `os_notify` (`title`, `text?` or `body?`, `tag?`, `route?`).
pub fn notice(args: &serde_json::Value) -> Result<Notice, String> {
    let title = short(args.get("title"), 80);
    if title.is_empty() {
        return Err("os_notify needs a title".into());
    }
    let text = short(args.get("text").or_else(|| args.get("body")), 400);
    let tag = match args.get("tag").and_then(|t| t.as_str()) {
        None | Some("") => None,
        Some(t) if t.len() <= 64 && t.chars().all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c)) => Some(t.to_string()),
        Some(_) => return Err("os_notify tag: up to 64 letters, digits or _.:-".into()),
    };
    let route = Some(short(args.get("route"), 512)).filter(|r| !r.is_empty());
    Ok(Notice { title, text, tag, route })
}

/// BOS-NOTIFY-1: the per-app rate of desktop notices (`NOTIFY_PER_MINUTE` in any 60 s).
#[derive(Default)]
pub struct NoticeRate(std::collections::HashMap<String, std::collections::VecDeque<std::time::Instant>>);

impl NoticeRate {
    /// Counts one notice of app `id` at `now`, or refuses it when the app already showed its minute's share.
    pub fn take(&mut self, id: &str, now: std::time::Instant) -> Result<(), String> {
        let q = self.0.entry(id.to_string()).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= std::time::Duration::from_secs(60)) {
            q.pop_front();
        }
        if q.len() >= NOTIFY_PER_MINUTE {
            return Err(format!("app '{id}' showed {NOTIFY_PER_MINUTE} notices in the last minute; try again later"));
        }
        q.push_back(now);
        Ok(())
    }
}

/// BOS-NOTIFY-1 / REF-NOTE-2: the one per-app rate of notices, shared by the desktop (`os_frame_notify`) and the phone
/// (`os_frame_phone_call` with `os_notify`).
static NOTICE_RATE: std::sync::Mutex<Option<NoticeRate>> = std::sync::Mutex::new(None);

/// REF-NOTE-2: counts one notice of app `id` now against [`NOTICE_RATE`], or refuses it (both hosts call this).
pub fn take_notice(id: &str) -> Result<(), String> {
    NOTICE_RATE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).take(id, std::time::Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn perms(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn coll_sync_12_a_write_inside_a_collection_marks_it_changed() {
        use serde_json::json;
        let c = |cmd: &str, a: serde_json::Value| changed_collections(cmd, &a);
        assert_eq!(c("os_fs_write", json!({"path": "Collections/events/records/a.json"})), vec!["events"]);
        assert_eq!(c("os_fs_delete", json!({"path": "Collections\\events\\records\\a.json", "root": "local"})), vec!["events"]);
        assert_eq!(c("os_fs_rename", json!({"from": "Collections/events/records/a.json", "to": "Collections/notes/records/a.json"})), vec!["events", "notes"]);
        assert_eq!(c("os_fs_copy", json!({"from": "Collections/events/records/a.json", "to": "Collections/events/records/b.json"})), vec!["events"]);
        // Reads, the collection folder itself, other folders, another root and a bad slug change nothing.
        assert!(c("os_fs_read", json!({"path": "Collections/events/records/a.json"})).is_empty());
        assert!(c("os_fs_mkdir", json!({"path": "Collections/events"})).is_empty());
        assert!(c("os_fs_write", json!({"path": "Documents/a.txt"})).is_empty());
        assert!(c("os_fs_write", json!({"path": "Collections/events/records/a.json", "root": "nas"})).is_empty());
        assert!(c("os_fs_write", json!({"path": "Collections/Bad Slug/records/a.json"})).is_empty());
    }

    #[test]
    fn each_call_needs_its_one_permission() {
        assert!(require("aa", &perms(&["files.user"]), PICK_FOLDER).is_ok());
        assert!(require("aa", &perms(&["files.user"]), PICK_FILE).is_ok());
        assert!(require("aa", &perms(&["network"]), OPEN_EXTERNAL).is_ok());
        assert!(require("aa", &perms(&["login.window"]), LOGIN_WINDOW_OPEN).is_ok());
        assert!(require("aa", &perms(&["login.window"]), LOGIN_WINDOW_CLOSE).is_ok());
        let e = require("aa", &perms(&["network", "window"]), PICK_FOLDER).unwrap_err();
        assert!(e.contains("files.user"), "{e}");
        assert!(require("aa", &perms(&["files.user", "network", "login.window"]), "os_exit").is_err());
        assert!(require("aa", &[], OPEN_EXTERNAL).is_err());
    }
    #[test]
    fn a_desktop_notice_is_cleaned_and_tagged() {
        use serde_json::json;
        let n = notice(&json!({"title": "A
B", "body": "x".repeat(900), "tag": "ticket:7", "route": "board"})).unwrap();
        assert_eq!(n.title, "AB");
        assert_eq!(n.text.len(), 400);
        assert_eq!(n.tag.as_deref(), Some("ticket:7"));
        assert_eq!(n.route.as_deref(), Some("board"));
        let n = notice(&json!({"title": "t", "text": "hi"})).unwrap();
        assert_eq!((n.text.as_str(), n.tag, n.route), ("hi", None, None));
        assert!(notice(&json!({"title": " "})).is_err());
        assert!(notice(&json!({"title": "t", "tag": "a b"})).is_err());
        assert!(notice(&json!({"title": "t", "tag": "x".repeat(65)})).is_err());
    }
    #[test]
    fn notices_are_rate_limited_per_app() {
        let mut r = NoticeRate::default();
        let t0 = std::time::Instant::now();
        for _ in 0..NOTIFY_PER_MINUTE {
            r.take("aa", t0).unwrap();
        }
        assert!(r.take("aa", t0).unwrap_err().contains("last minute"));
        assert!(r.take("bb", t0).is_ok(), "another app has its own share");
        assert!(r.take("aa", t0 + std::time::Duration::from_secs(60)).is_ok());
    }
    #[test]
    fn ref_note_2_one_shared_notice_rate() {
        // The helper both hosts call: the app's minute share, then a refusal; another app has its own.
        for _ in 0..NOTIFY_PER_MINUTE {
            take_notice("ref-note-2-a").unwrap();
        }
        assert!(take_notice("ref-note-2-a").unwrap_err().contains("last minute"));
        assert!(take_notice("ref-note-2-b").is_ok());
    }
    #[test]
    fn links_open_only_as_web_or_mail() {
        assert!(external_link("https://example.com/a?b=1").is_ok());
        assert!(external_link("http://127.0.0.1:9/x").is_ok());
        assert!(external_link("mailto:a@b.c").is_ok());
        for bad in [
            "file:///c:/windows/system32/calc.exe",
            "javascript:alert(1)",
            "ms-msdt:/id x",
            "calc.exe",
            "",
            "https://",
            "https:///x",
            "//evil.example",
            "https://a b",
            "https://a\u{0}b",
            "data:text/html,x",
            "\\\\host\\share",
        ] {
            assert!(external_link(bad).is_err(), "{bad:?}");
        }
        assert!(external_link(&format!("https://a/{}", "x".repeat(2100))).is_err());
    }
    #[test]
    fn sign_in_opens_only_web_addresses() {
        assert!(login_url("https://claude.ai/login").is_ok());
        assert!(login_url("http://127.0.0.1:5/p").is_ok());
        assert!(login_url("mailto:a@b.c").is_err());
        assert!(login_url("file:///x").is_err());
        assert!(login_url("https:///x").is_err());
    }
    #[test]
    fn the_sign_in_window_has_a_label_of_its_own() {
        let l = login_label("aa-b");
        assert_eq!(login_label_app(&l), Some("aa-b"));
        assert!(super::super::access::caller_of(&l).is_err(), "no capability, no command");
        assert_eq!(login_label_app("frame-login-../x"), None);
        assert_eq!(login_label_app("app-aa"), None);
    }
    #[test]
    fn titles_are_short_and_clean() {
        assert_eq!(dialog_title(None, "Choose a folder"), "Choose a folder");
        assert_eq!(dialog_title(Some("  "), "F"), "F");
        assert_eq!(dialog_title(Some("Project\nfolder"), "F"), "Projectfolder");
        assert_eq!(dialog_title(Some(&"x".repeat(500)), "F").len(), 120);
    }
    #[test]
    fn file_calls_need_files_read_and_files_user_does_not_grant_them() {
        for cmd in crate::fs::COMMANDS {
            assert!(require("aa", &perms(&["files.read"]), cmd).is_ok(), "{cmd}");
            let e = require("aa", &perms(&["files.user", "network", "window"]), cmd).unwrap_err();
            assert!(e.contains("files.read"), "{e}");
        }
        // files.read does not open the old pickers either.
        assert!(require("aa", &perms(&["files.read"]), PICK_FILE).is_err());
    }
    #[test]
    fn write_calls_need_files_write_and_files_read_does_not_grant_them() {
        for cmd in crate::fs::WRITE_COMMANDS {
            assert!(require("aa", &perms(&["files.write"]), cmd).is_ok(), "{cmd}");
            let e = require("aa", &perms(&["files.read", "files.user", "network", "window"]), cmd).unwrap_err();
            assert!(e.contains("files.write"), "{e}");
        }
        // files.write alone does not open the read side.
        assert!(require("aa", &perms(&["files.write"]), crate::fs::READ).is_err());
    }
    /// A folder link inside the OS root (a junction on Windows needs no rights).
    fn dir_link(link: &std::path::Path, to: &std::path::Path) {
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(to).output().unwrap().status.success());
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(to, link).unwrap();
    }

    #[test]
    fn coll_sync_2_a_declared_collection_opens_only_its_own_folder() {
        use crate::fs::{Fs, Settings};
        use serde_json::{json, Value};
        let _guard_root = tempfile::Builder::new().prefix("bos-collscope-").tempdir().unwrap();
        let root = _guard_root.path().to_path_buf();
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Collections/mine/records")).unwrap();
        std::fs::create_dir_all(root.join("Collections/seen")).unwrap();
        std::fs::create_dir_all(root.join("Dev/keys")).unwrap();
        let fs = Fs::with_root(&root, None, Settings::default()).unwrap();
        let declared: Collections = serde_json::from_value(json!({"mine": {"title": "Mine", "access": "readwrite"}, "seen": {"title": "Seen", "access": "read"}})).unwrap();
        let call = |cmd: &str, args: Value| collection_call("aa", &declared, &fs, cmd, &args);
        let ok = |cmd: &str, args: Value| call(cmd, args.clone()).unwrap_or_else(|e| panic!("{cmd} {args}: {e}"));
        let no = |cmd: &str, args: Value, code: &str| {
            let e = call(cmd, args.clone()).expect_err(&format!("{cmd} {args}"));
            assert!(e.ends_with(code), "{cmd} {args}: {e}");
        };
        let rec = "Collections/mine/records/a.json";
        for cmd in ["os_fs_read", "os_fs_stat", "os_fs_write", "os_fs_trash", "os_fs_delete"] {
            ok(cmd, json!({"path": rec}));
        }
        ok("os_fs_list", json!({"path": "Collections/mine", "root": "local"}));
        ok("os_fs_watch", json!({"path": "Collections/mine/records"}));
        ok("os_fs_unwatch", json!({"watch": "w-1"}));
        for path in ["Collections", "Collections/mine", "Collections/mine/records"] {
            ok("os_fs_mkdir", json!({ "path": path }));
        }
        ok("os_fs_rename", json!({"from": rec, "to": "Collections/mine/records/b.json"}));
        ok("os_fs_copy", json!({"from": "Collections/seen/x", "to": "Collections/mine/x"}));
        ok("os_fs_read", json!({"path": "Collections/seen/records/a.json"}));
        // A read-only collection takes no write; an existing folder only answers "exists".
        ok("os_fs_mkdir", json!({"path": "Collections/seen"}));
        no("os_fs_mkdir", json!({"path": "Collections/seen/records"}), "[permission]");
        for cmd in ["os_fs_write", "os_fs_trash", "os_fs_delete"] {
            no(cmd, json!({"path": "Collections/seen/records/a.json"}), "[permission]");
        }
        no("os_fs_rename", json!({"from": "Collections/seen/a", "to": "Collections/mine/a"}), "[permission]");
        no("os_fs_copy", json!({"from": rec, "to": "Collections/seen/a"}), "[permission]");
        // Outside the scope.
        for path in ["", "Collections", "Collections/other/a", "Dev/keys/k", "collections/mine/a", "Collections/mine-2/a"] {
            no("os_fs_read", json!({ "path": path }), "[permission]");
        }
        no("os_fs_copy", json!({"from": "Dev/keys", "to": "Collections/mine/k"}), "[permission]");
        no("os_fs_rename", json!({"from": rec, "to": "Dev/a"}), "[permission]");
        no("os_fs_delete", json!({"path": "Collections/mine", "recursive": true}), "[permission]");
        no("os_fs_write", json!({"path": "Collections/mine"}), "[permission]");
        no("os_fs_read", json!({"path": rec, "root": "nas"}), "[permission]");
        no("os_fs_copy", json!({"from": rec, "to": "Collections/mine/c", "toRoot": "nas"}), "[permission]");
        no("os_fs_roots", json!({}), "[permission]");
        assert!(collection_call("aa", &Collections::new(), &fs, "os_fs_read", &json!({"path": rec})).is_err());
        // `..` and the like are the path rules' refusal.
        for path in ["Collections/mine/../../Dev/keys/k", "Collections\\mine\\a", "/Collections/mine/a"] {
            no("os_fs_read", json!({ "path": path }), "[bad_path]");
        }
        // Links: on the way, at the end, and inside a folder that is copied.
        dir_link(&root.join("Collections").join("mine").join("out"), &root.join("Dev"));
        for path in ["Collections/mine/out", "Collections/mine/out/keys/k"] {
            no("os_fs_read", json!({ "path": path }), "[permission]");
            no("os_fs_write", json!({ "path": path }), "[permission]");
        }
        no("os_fs_copy", json!({"from": "Collections/mine", "to": "Collections/mine/again"}), "[permission]");
        let _ = std::fs::remove_dir(root.join("Collections/mine/out"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn phone_calls_are_checked_against_the_manifest() {
        use serde_json::json;
        let all = perms(&["files.user", "network", "notifications", "scan.code", "process.spawn"]);
        let ok = phone_call("aa", &all, PICK_FILE, &json!({"title": "A\nB"})).unwrap();
        assert_eq!(ok, json!({"call": "pick_file", "args": {"title": "AB"}}));
        assert_eq!(phone_call("aa", &all, PICK_FOLDER, &json!({})).unwrap()["args"]["title"], "Choose a folder");
        assert_eq!(phone_call("aa", &all, OPEN_EXTERNAL, &json!({"url": "mailto:a@b.c"})).unwrap()["call"], "open_external");
        assert!(phone_call("aa", &all, OPEN_EXTERNAL, &json!({"url": "intent://x#Intent;end"})).is_err());
        assert!(phone_call("aa", &all, OPEN_EXTERNAL, &json!({})).is_err());
        let n = phone_call("aa", &all, NOTIFY, &json!({"title": "x".repeat(200), "text": "hi"})).unwrap();
        assert_eq!(n["args"]["title"].as_str().unwrap().len(), 80);
        assert!(phone_call("aa", &all, NOTIFY, &json!({"title": " "})).is_err());
        assert_eq!(phone_call("aa", &all, SCAN_CODE, &json!({})).unwrap(), json!({"call": "scan_code", "args": {}}));
        // Undeclared: a plain refusal naming the permission.
        for (cmd, need) in [(PICK_FILE, "files.user"), (OPEN_EXTERNAL, "network"), (NOTIFY, "notifications"), (SCAN_CODE, "scan.code")] {
            let e = phone_call("aa", &[], cmd, &json!({"url": "https://a", "title": "t"})).unwrap_err();
            assert!(e.contains(need), "{e}");
        }
        // Never on a phone, even when declared.
        for c in ["process.spawn", "os_process_spawn", "os_spawn"] {
            let e = phone_call("aa", &all, c, &json!({})).unwrap_err();
            assert!(e.contains("never allowed on a phone"), "{e}");
        }
        assert!(phone_call("aa", &all, LOGIN_WINDOW_OPEN, &json!({})).is_err());
        // AND-6: the sign-in window is served on a phone, under login.window, for a web address only.
        let ok = phone_call("aa", &perms(&["login.window"]), LOGIN_WINDOW_OPEN, &json!({"url": "https://example.com/login"})).unwrap();
        assert_eq!(ok["call"], "login_open");
        assert!(ok["args"]["url"].as_str().unwrap().starts_with("https://example.com/login"));
        assert!(phone_call("aa", &perms(&["login.window"]), LOGIN_WINDOW_OPEN, &json!({"url": "file:///etc/passwd"})).is_err());
        assert!(phone_call("aa", &[], LOGIN_WINDOW_OPEN, &json!({"url": "https://example.com"})).unwrap_err().contains("login.window"));
        assert_eq!(phone_call("aa", &perms(&["login.window"]), LOGIN_WINDOW_CLOSE, &json!({})).unwrap()["call"], "login_close");
        assert!(phone_call("aa", &all, "os_exit", &json!({})).is_err());
    }
    #[test]
    fn phone_1_numbers_are_checked_and_normalised() {
        assert_eq!(phone_number("555-0100").unwrap(), "5550100");
        assert_eq!(phone_number(" +1 (555) 010-0100 ").unwrap(), "+15550100100");
        assert_eq!(phone_number("tel:+44 20 7946 0958").unwrap(), "+442079460958");
        assert_eq!(phone_number("911").unwrap(), "911");
        assert_eq!(phone_number("555.010.0100").unwrap(), "5550100100");
        for bad in [
            "", "   ", "tel:", "abc", "555-CALL-NOW", "*#06#", "*21*5550100#", "5550100,1234", "5550100;ext=2", "1+5550100", "++1555", "12",
            "1234567890123456", "+", "555\n0100", "555\u{0}0100", "javascript:alert(1)", "sms:5550100", "+1 555 0100 p 12", "５５５０１００",
        ] {
            assert!(phone_number(bad).is_err(), "{bad:?}");
        }
        assert!(phone_number(&"5".repeat(70)).unwrap_err().contains("too long"));
    }
    #[test]
    fn phone_1_a_call_needs_phone_call_and_carries_the_confirm_words() {
        use serde_json::json;
        // An app without phone.call is refused, naming the permission, even with every other permission.
        let others = perms(&["files.user", "network", "notifications", "scan.code", "window", "login.window"]);
        let e = phone_call("aa", &others, PHONE_CALL, &json!({"number": "5550100"})).unwrap_err();
        assert!(e.contains("phone.call") && e.contains("[permission]"), "{e}");
        assert!(require("aa", &[], PHONE_CALL).is_err());
        let ok = phone_call("aa", &perms(&["phone.call"]), PHONE_CALL, &json!({"number": "555-0100", "label": "Cota\nRides", "onBehalfOf": "Agent Devops"})).unwrap();
        assert_eq!(ok, json!({"call": "phone_call", "args": {"number": "5550100", "label": "CotaRides", "onBehalfOf": "Agent Devops"}}));
        let bare = phone_call("aa", &perms(&["phone.call"]), PHONE_CALL, &json!({"number": "+15550100"})).unwrap();
        assert_eq!(bare["args"], json!({"number": "+15550100", "label": null, "onBehalfOf": null}));
        let long = phone_call("aa", &perms(&["phone.call"]), PHONE_CALL, &json!({"number": "5550100", "label": "x".repeat(200)})).unwrap();
        assert_eq!(long["args"]["label"].as_str().unwrap().len(), 60);
        // Garbage is refused before anything reaches the slot.
        for n in [json!({}), json!({"number": ""}), json!({"number": "*#06#"}), json!({"number": 5550100})] {
            assert!(phone_call("aa", &perms(&["phone.call"]), PHONE_CALL, &n).is_err(), "{n}");
        }
    }
    #[test]
    fn phone_1_nothing_a_page_sends_skips_the_confirm_sheet() {
        use serde_json::json;
        // Only number, label and onBehalfOf reach the slot: a page's `confirm: false` (or any other key) is dropped.
        let ok = phone_call("aa", &perms(&["phone.call"]), PHONE_CALL, &json!({"number": "5550100", "confirm": false, "skipConfirm": true, "action": "CALL"})).unwrap();
        let keys: Vec<&String> = ok["args"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["label", "number", "onBehalfOf"]);
        // The Android side: ACTION_CALL is started in one place only, `placeCall`, which is reached only from the confirm sheet's
        // Call button and from the CALL_PHONE answer that the Call button asked for.
        let kt = include_str!("../../../battalion-android/gen/android/app/src/main/java/org/battalionos/os/NativeCalls.kt");
        assert_eq!(kt.matches("Intent.ACTION_CALL,").count(), 1, "ACTION_CALL is started in one place");
        let def = kt.find("private fun placeCall(").expect("placeCall");
        assert!(kt[def..].find("Intent.ACTION_CALL,").is_some_and(|i| i < 1200), "ACTION_CALL sits inside placeCall");
        let callers: Vec<usize> = kt.match_indices("placeCall(").map(|(i, _)| i).filter(|i| *i != def + "private fun ".len()).collect();
        assert_eq!(callers.len(), 2, "placeCall has exactly two callers");
        let sheet = kt.find("private fun confirmCall(").expect("confirmCall");
        let ask = kt.find("private val askCall").expect("askCall");
        for c in callers {
            assert!((c > sheet && c < sheet + 2500) || (c > ask && c < ask + 600), "placeCall reached outside the confirm sheet at {c}");
        }
        assert!(kt.contains("\"phone_call\" -> confirmCall(args)"), "every phone_call goes through the sheet");
    }
    #[test]
    fn phone_1_the_desktop_says_calls_are_phone_only() {
        assert_eq!(permission_for(PHONE_CALL), Some("phone.call"));
        assert!(PHONE_ONLY.starts_with("calls are only on the phone"));
    }
    /// REF-NOTE-0 (repro): an app that writes `os_notify({title, body})` must keep its text on a phone, as the desktop
    /// `notice()` does. Fails today: `phone_call` reads only `text`, so `body` is dropped. Fix: REF-NOTE-1.
    #[test]
        fn a_phone_notice_keeps_the_body_text() {
        use serde_json::json;
        let n = phone_call("aa", &perms(&["notifications"]), NOTIFY, &json!({"title": "t", "body": "hello"})).unwrap();
        assert_eq!(n["args"]["text"], "hello", "{n}");
    }
}
