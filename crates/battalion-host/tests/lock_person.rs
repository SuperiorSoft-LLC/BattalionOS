// SPDX-License-Identifier: MPL-2.0
//! LOCK-PERSON-1 (docs/user-roles.md "Another person signs in"): the owner locks, Sam signs in at the same screen. Nothing of the
//! owner's answers to Sam: not their windows, badges, opened files, file watches, prompts, schedules or terminals. The owner's work goes
//! on, and is all there when they sign in again. On a server both are signed in at once, and the same holds.

mod common;

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::caps::{Caller, Capability};
use battalion_host::shell::boot::{boot, Boot, Prompts};
use battalion_host::shell::{access, HostKind, Pick, ShellApi, ShellCtx, ShellError, ShellHooks};
use battalion_host::{Paths, Principal, Transport, UserId};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, MutexGuard};

const APP: &str = "notes";
const PW: [(&str, &str); 2] = [("owner", "owner-password-1"), ("sam", "sam-password-1")];

/// The screen's lock is one flag per process: one test at a time.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let g = ONE.lock().unwrap_or_else(|p| p.into_inner());
    access::set_shell_locked(false);
    g
}

/// A desktop's screen: what it was asked to bring into view.
#[derive(Clone, Default)]
struct Screen(Arc<Mutex<Vec<String>>>);

impl Screen {
    fn log(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl ShellHooks for Screen {
    fn host_kind(&self) -> HostKind {
        HostKind::Desktop
    }
    fn win_shared_screen(&self) -> bool {
        true
    }
    fn bring_to_front(&self) {
        self.0.lock().unwrap().push("front".into());
    }
    fn pick(&self, _label: &str, _what: &Pick) -> Result<Option<String>, ShellError> {
        self.0.lock().unwrap().push("pick".into());
        Ok(None)
    }
    fn open_external(&self, _url: &str) -> Result<bool, String> {
        self.0.lock().unwrap().push("browser".into());
        Ok(true)
    }
    fn show_login(&self, _cover: bool) -> Result<(), String> {
        Ok(())
    }
}

struct Server;
impl ShellHooks for Server {}

struct Os {
    _dir: common::TestDir,
    api: Arc<ShellApi>,
    desktop: bool,
}

/// Login on, the owner and Sam with passwords, one app with every permission these tests use.
fn os(tag: &str, hooks: Box<dyn ShellHooks>) -> Os {
    let dir = common::TestDir::new(&format!("bos-lockperson-{tag}"));
    let paths = Paths::new(dir.path().join("os"));
    paths.ensure().unwrap();
    common::test_home::pin_files_root(&paths.os_json(), &dir.path().join("owner-files"));
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    battalion_host::usermgmt::add(&paths, "sam", "Sam", "user", 7).unwrap();
    for (u, pw) in PW {
        auth::enroll(&paths, &Providers::shipped(), &UserId::new(u).unwrap(), PASSWORD, &Credential::secret(pw)).unwrap();
    }
    auth::set_login(&paths, &Providers::shipped(), true).unwrap();
    let vdir = paths.version_dir(APP, "1.0.0").unwrap();
    std::fs::create_dir_all(vdir.join("ui")).unwrap();
    std::fs::write(vdir.join("ui/index.html"), "<!doctype html>").unwrap();
    let m = json!({"manifest": 1, "id": APP, "name": "Notes", "version": "1.0.0", "contract": {"min": 1, "max": 1}, "ui": {"entry": "ui/index.html"},
        "permissions": ["window", "files.user", "files.read", "network", "notifications", "schedule", "net.user-origins"], "fileTypes": [{"label": "Text", "extensions": ["txt"]}]});
    std::fs::write(vdir.join("app.json"), m.to_string()).unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    battalion_host::store::write_json(&paths.current_json(APP).unwrap(), &cur).unwrap();
    let desktop = hooks.win_shared_screen();
    let booted = boot(paths, Boot { os_version: "0.2.0".into(), module_key: String::new(), trust_os_key: None, serve_caps: false, extra_caps: None, prompts: Prompts::default(), hooks });
    access::set_shell_locked(false);
    let os = Os { _dir: dir, api: booted.shell, desktop };
    for (u, text) in [("owner", "the owner's"), ("sam", "Sam's")] {
        let files = battalion_host::fs::open_for(&os.who(u).scoped(&os.api.core.paths)).unwrap();
        std::fs::write(files.root().join("plan.txt"), text).unwrap();
    }
    os
}

impl Os {
    fn who(&self, uid: &str) -> Principal {
        let p = self.api.core.paths.system();
        Principal::of(&battalion_host::userreg::load_users(&p).unwrap(), &battalion_host::userreg::load_roles(&p).unwrap(), &UserId::new(uid).unwrap(), PASSWORD).unwrap()
    }
    fn at(&self, uid: &str, label: &str, transport: Transport, cmd: &str, args: Value) -> Result<Value, ShellError> {
        self.api.call(&ShellCtx { principal: self.who(uid), label: label.into(), transport }, cmd, args)
    }
    /// `uid`'s desktop window.
    fn main(&self, uid: &str, cmd: &str, args: Value) -> Result<Value, ShellError> {
        self.at(uid, access::MAIN, Transport::Local, cmd, args)
    }
    /// `uid`'s browser.
    fn web(&self, uid: &str, cmd: &str, args: Value) -> Result<Value, ShellError> {
        self.at(uid, access::MAIN, Transport::Remote, cmd, args)
    }
    fn sign_in(&self, uid: &str) {
        let pw = PW.iter().find(|p| p.0 == uid).unwrap().1;
        self.at("owner", access::LOGIN, Transport::Local, "os_login_submit", json!({"user": uid, "password": pw})).unwrap();
    }
    /// Lock, then `uid` signs in.
    fn lock_then(&self, uid: &str) {
        self.api.lock_session().unwrap();
        self.sign_in(uid);
    }
}

fn wids(list: &Value) -> Vec<String> {
    list.as_array().unwrap().iter().map(|w| w["wid"].as_str().unwrap().to_string()).collect()
}

const OPEN_WIN: &str = "os_frame_win_open";

fn win(key: &str) -> Value {
    json!({"id": APP, "args": {"key": key, "kind": "float", "title": "Secret plan", "route": "/secret"}})
}

#[test]
fn a_persons_windows_are_not_the_next_ones_and_come_back() {
    let _one = one_at_a_time();
    let os = os("windows", Box::new(Screen::default()));
    os.sign_in("owner");
    let a = os.main("owner", OPEN_WIN, win("popout.1")).unwrap()["wid"].as_str().unwrap().to_string();

    os.lock_then("sam");
    let list = |u| os.main(u, "os_frame_win_list", json!({"id": APP, "args": {}})).unwrap();
    assert_eq!(list("sam"), json!([]), "Sam sees none of the owner's windows");
    // The same app, the same key: a window of Sam's own, not the owner's brought forward.
    let b = os.main("sam", OPEN_WIN, json!({"id": APP, "args": {"key": "popout.1", "kind": "float"}})).unwrap()["wid"].as_str().unwrap().to_string();
    let mine = list("sam");
    assert_eq!((wids(&mine), &mine[0]["title"], &mine[0]["route"]), (vec![b.clone()], &json!(""), &Value::Null), "nothing of the owner's window in it");
    // Whatever Sam names, it is a window of Sam's: the owner's is still there when they are back.
    let _ = os.main("sam", "os_frame_win_set", json!({"id": APP, "args": {"wid": a, "title": "Sam was here"}}));
    let _ = os.main("sam", "os_frame_win_close", json!({"id": APP, "args": {"wid": a}}));

    os.lock_then("owner");
    let back = list("owner");
    assert_eq!(wids(&back), vec![a], "the owner's windows are as they were");
    assert_eq!((&back[0]["route"], &back[0]["title"]), (&json!("/secret"), &json!("Secret plan")));
}

/// What still runs in the owner's windows while Sam is here works with the owner's files, and brings nothing into Sam's view.
#[test]
fn a_window_of_someone_who_is_away_works_for_them_and_shows_nothing() {
    let _one = one_at_a_time();
    let screen = Screen::default();
    let os = os("away", Box::new(screen.clone()));
    os.sign_in("owner");
    os.lock_then("sam");
    let popped = |cmd: &str, args: Value| os.at("owner", "win-notes-1", Transport::Local, cmd, args);
    let read = popped("os_frame_fs", json!({"id": APP, "cmd": "os_fs_read", "args": {"path": "plan.txt", "encoding": "utf8"}})).unwrap();
    assert!(read.to_string().contains("the owner's"), "{read}");
    for (cmd, args) in [("os_frame_pick_file", json!({"id": APP})), ("os_frame_pick_folder", json!({"id": APP})), ("os_frame_open_external", json!({"id": APP, "url": "https://example.com"}))] {
        assert_eq!(popped(cmd, args).map_err(|e| e.code), Err("locked".to_string()), "{cmd}");
    }
    // Their desktop window waits as it does while the screen is locked.
    for (cmd, args) in [("os_list_apps", Value::Null), ("os_users_list", Value::Null), (OPEN_WIN, win("popout.2")), ("os_lock", Value::Null)] {
        assert_eq!(os.main("owner", cmd, args).map_err(|e| e.code), Err("locked".to_string()), "{cmd}");
    }
    assert!(!access::shell_locked(), "nobody who is away locks Sam out");
    assert_eq!(screen.log(), Vec::<String>::new());
    // Back: all of it answers again.
    os.lock_then("owner");
    popped("os_frame_pick_file", json!({"id": APP})).unwrap();
    os.main("owner", "os_list_apps", Value::Null).unwrap();
}

/// Both hosts: one after the other at a desktop's screen, both at once in two browsers of a server.
fn both(test: impl Fn(&Os, &dyn Fn(&str, &str, Value) -> Result<Value, ShellError>, &dyn Fn(&str))) {
    let _one = one_at_a_time();
    let d = os("screen", Box::new(Screen::default()));
    d.sign_in("owner");
    test(&d, &|u, c, a| d.main(u, c, a), &|u| d.lock_then(u));
    access::set_shell_locked(false);
    let s = os("server", Box::new(Server));
    test(&s, &|u, c, a| s.web(u, c, a), &|_| {});
}

#[test]
fn a_badge_is_its_persons() {
    both(|os, call, turn| {
        call("owner", "os_frame_badge", json!({"id": APP, "text": "7 new"})).unwrap();
        turn("sam");
        call("sam", "os_frame_badge", json!({"id": APP, "text": "1 new"})).unwrap();
        turn("owner");
        // The same again changes nothing, so nothing is told: Sam's did not replace it.
        let told = Arc::new(Mutex::new(0));
        let t = told.clone();
        os.api.events().listen(Arc::new(move |e| *t.lock().unwrap() += usize::from(e.kind == "os://badge")));
        call("owner", "os_frame_badge", json!({"id": APP, "text": "7 new"})).unwrap();
        assert_eq!(*told.lock().unwrap(), 0);
    });
}

#[test]
fn a_file_opened_with_an_app_is_handed_to_its_person_only() {
    both(|_, call, turn| {
        call("owner", "os_frame_open_with", json!({"id": APP, "args": {"path": "plan.txt", "appId": APP}})).unwrap();
        turn("sam");
        assert_eq!(call("sam", "os_frame_open_file_take", json!({"id": APP})).unwrap(), json!([]), "Sam's app is not told what the owner opened");
        turn("owner");
        assert_eq!(call("owner", "os_frame_open_file_take", json!({"id": APP})).unwrap(), json!(["plan.txt"]));
    });
}

#[test]
fn closing_an_app_ends_only_that_persons_file_watches() {
    both(|_, call, turn| {
        let w = call("owner", "os_frame_fs", json!({"id": APP, "cmd": "os_fs_watch", "args": {"path": ""}})).unwrap();
        turn("sam");
        call("sam", "os_frame_fs_close", json!({"id": APP})).unwrap();
        turn("owner");
        call("owner", "os_frame_fs", json!({"id": APP, "cmd": "os_fs_unwatch", "args": {"watch": w["watch"]}})).expect("the owner's watch went on");
    });
}

#[test]
fn a_schedule_is_its_persons() {
    both(|_, call, turn| {
        let cap = |u: &str, cmd: &str, args: Value| call(u, "os_frame_cap", json!({"id": APP, "cmd": cmd, "args": args}));
        cap("owner", "schedule.every", json!({"name": "backup", "minutes": 60})).unwrap();
        turn("sam");
        assert_eq!(cap("sam", "schedule.list", json!({})).unwrap()["schedules"], json!([]));
        assert_eq!(cap("sam", "schedule.cancel", json!({"name": "backup"})).unwrap()["cancelled"], false);
        turn("owner");
        assert_eq!(cap("owner", "schedule.list", json!({})).unwrap()["schedules"][0]["name"], "backup");
    });
}

#[test]
fn a_prompt_is_answered_by_its_person_only() {
    both(|os, call, turn| {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        os.api.events().listen(Arc::new(move |e| {
            if e.kind == "os://net-origin-request" {
                let _ = tx.lock().unwrap().send(e.data["rid"].as_str().unwrap().to_string());
            }
        }));
        let (api, who) = (os.api.clone(), os.who("owner"));
        let at_screen = os.desktop;
        let asks = std::thread::spawn(move || {
            let ctx = ShellCtx { principal: who, label: access::MAIN.into(), transport: if at_screen { Transport::Local } else { Transport::Remote } };
            api.call(&ctx, "os_frame_cap", json!({"id": APP, "cmd": "net.request_origin", "args": {"url": "https://example.com"}}))
        });
        let rid = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        turn("sam");
        let _ = call("sam", "os_net_origin_answer", json!({"rid": rid, "allow": true}));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!asks.is_finished(), "Sam's answer is not the owner's");
        turn("owner");
        call("owner", "os_net_origin_answer", json!({"rid": rid, "allow": false})).unwrap();
        let _ = asks.join().unwrap();
    });
}

/// REVIEW-NEXT-2 D4: a job's request for a signature is told to the person at the screen, and only when they may answer it.
#[test]
fn a_signing_request_is_told_to_who_may_answer_it() {
    let _one = one_at_a_time();
    let screen = Screen::default();
    let os = os("signreq", Box::new(screen.clone()));
    let heard: Arc<Mutex<Vec<(bool, bool)>>> = Arc::default();
    let h = heard.clone();
    os.api.events().listen(Arc::new(move |e| {
        if e.kind == "os://signing-request" {
            h.lock().unwrap().push((e.for_shell_user(access::MAIN, Some("owner")), e.for_shell_user(access::MAIN, Some("sam"))));
        }
    }));
    os.lock_then("sam");
    os.api.sign_offered(&os.api.core.principal(), "r1");
    assert!(heard.lock().unwrap().is_empty(), "a plain user is asked nothing");
    assert!(!screen.log().contains(&"front".to_string()));
    os.lock_then("owner");
    os.api.sign_offered(&os.api.core.principal(), "r1");
    assert_eq!(*heard.lock().unwrap(), vec![(true, false)]);
    assert!(screen.log().contains(&"front".to_string()));
}

/// NEXT-BASE-1: a paired phone answers the owner's prompt while Sam is at the screen: the owner's window is told to close it, Sam's is not.
#[test]
fn a_prompt_a_phone_answered_closes_for_its_person_only() {
    both(|os, _call, turn| {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        os.api.events().listen(Arc::new(move |e| {
            if matches!(e.kind.as_str(), "os://net-origin-request" | "os://net-origin-answered") {
                let hears = |uid: &str| e.for_shell_user(access::MAIN, Some(uid));
                let _ = tx.lock().unwrap().send((e.kind.clone(), e.data["rid"].as_str().unwrap().to_string(), hears("owner"), hears("sam")));
            }
        }));
        let (api, who) = (os.api.clone(), os.who("owner"));
        let at_screen = os.desktop;
        let asks = std::thread::spawn(move || {
            let ctx = ShellCtx { principal: who, label: access::MAIN.into(), transport: if at_screen { Transport::Local } else { Transport::Remote } };
            api.call(&ctx, "os_frame_cap", json!({"id": APP, "cmd": "net.request_origin", "args": {"url": "https://example.com"}}))
        });
        let wait = std::time::Duration::from_secs(10);
        let (_, rid, ..) = rx.recv_timeout(wait).unwrap();
        turn("sam");
        assert!(os.api.net_prompt_answer(None, &rid, false));
        assert_eq!(rx.recv_timeout(wait).unwrap(), ("os://net-origin-answered".to_string(), rid, true, false));
        let _ = asks.join().unwrap();
        turn("owner");
    });
}

#[test]
fn an_app_closes_its_own_persons_terminals_only() {
    let d = common::TestDir::new("bos-lockperson-term");
    let paths = Paths::new(d.path().join("os"));
    paths.ensure().unwrap();
    let t = battalion_host::terminal::Terminals::new(paths.clone(), battalion_host::terminal::TerminalSettings::load(&paths));
    let cap = battalion_host::terminal::TerminalCap::new(t.clone(), Arc::new(|_| Ok(())));
    let caller = |u: &str| Caller { id: APP.into(), permissions: vec!["terminal".into()], user: UserId::new(u).unwrap() };
    let args = if cfg!(windows) { json!({"command": "cmd.exe", "args": ["/d", "/k"]}) } else { json!({"command": "sh"}) };
    let id = cap.call(&caller("owner"), "terminal.open", &args).unwrap()["terminal"].as_u64().unwrap();
    let e = cap.call(&caller("sam"), "terminal.close", &json!({"terminal": id})).expect_err("Sam's copy of the app ended the owner's terminal");
    assert_eq!(e.code, "not_found");
    assert_eq!(cap.call(&caller("owner"), "terminal.close", &json!({"terminal": id})).unwrap()["closed"], true);
}

/// On one screen two people's windows never share a label, and a window says whose it is.
#[test]
fn a_windows_label_names_its_person() {
    for (base, uid, label) in [("main", "owner", "main"), ("main", "sam", "main:sam"), ("win-notes-1", "sam", "win-notes-1:sam"), ("app-notes", "sam", "app-notes:sam"), ("login", "sam", "login")] {
        assert_eq!(access::person_label(base, uid), label);
    }
    let of = |l: &str| access::person_of_label(l).map(|(b, u)| (b.to_string(), u.as_str().to_string()));
    assert_eq!(of("main"), Some(("main".into(), "owner".into())));
    assert_eq!(of("win-notes-1:sam"), Some(("win-notes-1".into(), "sam".into())));
    for bad in ["main:", "main:../x", "main:owner", "main:a:b"] {
        assert_eq!(of(bad), None, "{bad}");
    }
    assert!(access::close_hides_window("main") && access::close_hides_window("main:sam") && !access::close_hides_window("win-notes-1:sam"));
}
