// SPDX-License-Identifier: MPL-2.0
//! UNIFY-4 (`docs/unify.md` 2.1 #2, #9-12, #16-20): the commands that were DESKTOP_ONLY run in the shell table with a fake
//! `ShellHooks` standing in for the native step: `os_window_info`, `os_lock`, `os_login_users` / `_submit` / `_guest`, the frame
//! pickers, `os_install_from_folder`, `os_local_repo_link` and `os_frame_open_external`. The decision (who may, which user, what to
//! answer) is checked here; only the screen, the picker and the browser are the fake's. The default hooks are a server's.

mod common;

use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::caps::Event;
use battalion_host::shell::{access, CoreParts, HostKind, NoHooks, Pick, ShellApi, ShellCore, ShellCtx, ShellError, ShellHooks};
use battalion_host::{Paths, Principal, Transport, UserId};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const APP: &str = "pick-probe";
const BARE: &str = "bare-probe";

/// The owner's Files root is pinned next to the home, in the test's temp dir (WEB-FIX-13).
fn shell_with(paths: &Paths, hooks: Box<dyn ShellHooks>) -> Arc<ShellApi> {
    common::test_home::pin_files_root(&paths.os_json(), &paths.root().parent().unwrap().join("owner-files"));
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login, _) = auth::start(paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login,
        auth: Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault: battalion_host::keyvault::KeyVault::open(paths),
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(paths)),
        openwith: battalion_host::modules::openwith_slot(paths),
        catalog: battalion_host::modules::openwith_slot(paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), hooks)
}

/// A home with a users registry and two installed page apps: `APP` holds `files.user` and `network`, `BARE` neither.
fn home(t: &common::TestDir) -> Paths {
    let paths = Paths::new(t.path().join("os"));
    paths.ensure().unwrap();
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    for (id, perms) in [(APP, json!(["files.user", "network"])), (BARE, json!([]))] {
        let vdir = paths.version_dir(id, "1.0.0").unwrap();
        std::fs::create_dir_all(vdir.join("ui")).unwrap();
        std::fs::write(vdir.join("ui/index.html"), "<!doctype html>").unwrap();
        let manifest = json!({"manifest": 1, "id": id, "name": id, "version": "1.0.0", "contract": {"min": 1, "max": 1}, "ui": {"entry": "ui/index.html"}, "permissions": perms});
        std::fs::write(vdir.join("app.json"), manifest.to_string()).unwrap();
        let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
        battalion_host::store::write_json(&paths.current_json(id).unwrap(), &cur).unwrap();
    }
    paths
}

fn ctx(label: &str, principal: Principal, transport: Transport) -> ShellCtx {
    ShellCtx { principal, label: label.into(), transport }
}

fn local(label: &str) -> ShellCtx {
    ctx(label, Principal::owner(), Transport::Local)
}

/// The native step, recorded: what each hook was asked, and what it answers.
#[derive(Clone)]
struct Fake {
    kind: HostKind,
    log: Arc<Mutex<Vec<String>>>,
    picked: Option<String>,
    screen: bool,
}

impl Fake {
    fn new(kind: HostKind) -> Fake {
        Fake { kind, log: Arc::default(), picked: Some("/picked/path".into()), screen: true }
    }
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl ShellHooks for Fake {
    fn host_kind(&self) -> HostKind {
        self.kind
    }
    fn pick(&self, label: &str, what: &Pick) -> Result<Option<String>, ShellError> {
        self.log.lock().unwrap().push(format!("pick {label} {what:?}"));
        Ok(self.picked.clone())
    }
    fn open_external(&self, url: &str) -> Result<bool, String> {
        self.log.lock().unwrap().push(format!("open {url}"));
        Ok(true)
    }
    fn show_login(&self, cover: bool) -> Result<(), String> {
        self.log.lock().unwrap().push(format!("show_login {cover}"));
        if self.screen {
            Ok(())
        } else {
            Err("no screen [not_available]".into())
        }
    }
    fn login_done(&self) {
        self.log.lock().unwrap().push("login_done".into());
    }
}

/// The shell events heard (kind, payload).
fn heard(api: &ShellApi) -> Arc<Mutex<Vec<(String, Value)>>> {
    let out: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let h = out.clone();
    api.events().listen(Arc::new(move |e: &Event| h.lock().unwrap().push((e.kind.clone(), e.data.clone()))));
    out
}

#[test]
fn every_moved_command_is_in_the_table() {
    let names: Vec<&str> = ShellApi::commands().collect();
    for c in ["os_window_info", "os_lock", "os_login_users", "os_login_submit", "os_login_guest", "os_frame_pick_file", "os_frame_pick_folder", "os_install_from_folder", "os_local_repo_link", "os_frame_open_external"] {
        assert_eq!(names.iter().filter(|n| **n == c).count(), 1, "{c} must be in the shell table once");
    }
}

#[test]
fn os_window_info_names_the_calling_window_never_an_argument() {
    let t = common::TestDir::new("bos-unify4-winfo");
    let api = shell_with(&home(&t), Box::new(NoHooks));
    assert_eq!(api.call(&local(access::MAIN), "os_window_info", json!({"label": "app-x"})).unwrap(), json!({"label": "main", "app": null}));
    assert_eq!(api.call(&local("app-demo-app"), "os_window_info", Value::Null).unwrap(), json!({"label": "app-demo-app", "app": "demo-app"}));
    assert_eq!(api.call(&local(access::LOGIN), "os_window_info", Value::Null).unwrap()["app"], Value::Null);
    assert_eq!(api.call(&local("nobody"), "os_window_info", Value::Null).unwrap_err().code, "denied");
}

#[test]
fn the_frame_pickers_check_the_app_then_ask_the_hosts_picker() {
    let t = common::TestDir::new("bos-unify4-pick");
    let paths = home(&t);
    let fake = Fake::new(HostKind::Desktop);
    let api = shell_with(&paths, Box::new(fake.clone()));
    let main = local(access::MAIN);

    // Allowed: the host's picker over the calling window, with the default or the given title.
    assert_eq!(api.call(&main, "os_frame_pick_file", json!({"id": APP})).unwrap(), json!("/picked/path"));
    assert_eq!(api.call(&main, "os_frame_pick_folder", json!({"id": APP, "title": "Where?"})).unwrap(), json!("/picked/path"));
    let win = format!("win-{APP}-1");
    api.call(&local(&win), "os_frame_pick_file", json!({"id": APP})).unwrap();
    assert_eq!(
        fake.log(),
        vec![
            "pick main File { title: \"Choose a file\", filter: None }".to_string(),
            "pick main Folder { title: \"Where?\" }".to_string(),
            format!("pick {win} File {{ title: \"Choose a file\", filter: None }}"),
        ]
    );

    // Refused before the picker opens: an app without files.user, another app's window, an app window that is not the frame's.
    assert!(api.call(&main, "os_frame_pick_file", json!({"id": BARE})).is_err());
    assert_eq!(api.call(&local(&format!("win-{BARE}-1")), "os_frame_pick_file", json!({"id": APP})).unwrap_err().code, "denied");
    assert_eq!(api.call(&local("nobody"), "os_frame_pick_folder", json!({"id": APP})).unwrap_err().code, "denied");
    assert_eq!(fake.log().len(), 3, "no refused call reached the picker");

    // Cancelled: null.
    let cancel = Fake { picked: None, ..Fake::new(HostKind::Desktop) };
    assert_eq!(shell_with(&paths, Box::new(cancel)).call(&main, "os_frame_pick_file", json!({"id": APP})).unwrap(), Value::Null);

    // A server (the default hooks): the client picks.
    let server = shell_with(&paths, Box::new(NoHooks));
    for cmd in ["os_frame_pick_file", "os_frame_pick_folder"] {
        let e = server.call(&ctx(access::MAIN, Principal::owner(), Transport::Remote), cmd, json!({"id": APP})).unwrap_err();
        assert_eq!(e.code, battalion_host::shell::CLIENT_PICKS, "{cmd}: {e:?}");
    }
}

#[test]
fn open_external_checks_the_link_and_the_permission_then_the_host_or_the_client_opens_it() {
    let t = common::TestDir::new("bos-unify4-open");
    let paths = home(&t);
    let fake = Fake::new(HostKind::Desktop);
    let api = shell_with(&paths, Box::new(fake.clone()));
    let main = local(access::MAIN);
    assert_eq!(api.call(&main, "os_frame_open_external", json!({"id": APP, "url": "https://example.org/a"})).unwrap(), Value::Null);
    assert_eq!(fake.log(), vec!["open https://example.org/a".to_string()]);
    // A scheme other than http, https or mailto, and an app without `network`: refused, the browser never asked.
    assert!(api.call(&main, "os_frame_open_external", json!({"id": APP, "url": "javascript:alert(1)"})).is_err());
    assert!(api.call(&main, "os_frame_open_external", json!({"id": APP, "url": "file:///etc/passwd"})).is_err());
    assert!(api.call(&main, "os_frame_open_external", json!({"id": BARE, "url": "https://example.org/"})).is_err());
    assert_eq!(fake.log().len(), 1);
    // A server: the browser opens it.
    let server = shell_with(&paths, Box::new(NoHooks));
    let r = server.call(&ctx(access::MAIN, Principal::owner(), Transport::Remote), "os_frame_open_external", json!({"id": APP, "url": "mailto:a@example.org"})).unwrap();
    assert_eq!(r, json!({"client_opens": "mailto:a@example.org"}));
}

#[test]
fn install_from_folder_and_repo_link_use_the_hosts_picker_and_over_the_network_only_the_callers_files() {
    let t = common::TestDir::new("bos-unify4-install");
    let paths = home(&t);
    let main = local(access::MAIN);

    // No path: the host's picker (a package file with `file`). Cancelled: `{cancelled}`.
    let fake = Fake { picked: None, ..Fake::new(HostKind::Desktop) };
    let api = shell_with(&paths, Box::new(fake.clone()));
    assert_eq!(api.call(&main, "os_install_from_folder", json!({"file": true})).unwrap(), json!({"cancelled": true}));
    assert_eq!(api.call(&main, "os_install_from_folder", json!({})).unwrap(), json!({"cancelled": true}));
    assert_eq!(api.call(&main, "os_local_repo_link", json!({"name": "mine"})).unwrap(), json!({"cancelled": true}));
    let log = fake.log();
    assert!(log[0].contains("File { title: \"Install an app from a folder\", filter: Some((\"BattalionOS app package\", [\"bosapp\"])) }"), "{log:?}");
    assert!(log[1].contains("Folder { title: \"Install an app from a folder\" }"), "{log:?}");
    assert!(log[2].contains("Folder { title: \"Choose a local repo folder (with catalog.json)\" }"), "{log:?}");

    // The rights run first: an app window, a role without the right.
    assert_eq!(api.call(&local("app-demo-app"), "os_install_from_folder", json!({})).unwrap_err().code, "denied");
    let guest = Principal { uid: UserId::new("sam").unwrap(), role: "user".into(), rights: vec!["os.apps.use".into()], method: "test".into() };
    assert_eq!(api.call(&ctx(access::MAIN, guest, Transport::Local), "os_local_repo_link", json!({"name": "x", "path": "/x"})).unwrap_err().code, "denied");
    assert_eq!(fake.log().len(), 3);

    // A phone: a package from outside needs Developer installs (DEV-INSTALL-1), now by the host's kind rather than a cfg.
    let phone = shell_with(&paths, Box::new(Fake::new(HostKind::Mobile)));
    assert_eq!(phone.call(&main, "os_install_from_folder", json!({"path": "/x"})).unwrap_err().code, "developer_installs_off");

    // A server with no picker: the client picks (it uploads the package, WEB-6, and names it).
    let server = shell_with(&paths, Box::new(NoHooks));
    let sam = Principal { uid: UserId::new("sam").unwrap(), role: "admin".into(), rights: vec!["os.apps.install".into(), "os.trust".into()], method: "password".into() };
    let remote = ctx(access::MAIN, sam.clone(), Transport::Remote);
    assert_eq!(server.call(&remote, "os_install_from_folder", json!({})).unwrap_err().code, battalion_host::shell::CLIENT_PICKS);
    // Over the network a path is in the caller's own Files: one that leaves it, or names the server's own folders, is refused
    // by the Files rules before the Armory reads anything.
    let files = battalion_host::paths::UserPaths::new(paths.system(), sam.uid.clone()).files_dir();
    std::fs::create_dir_all(files.join("pkg")).unwrap();
    std::fs::write(files.join("pkg/app.json"), "not json").unwrap();
    for bad in ["../../etc", "..", paths.root().to_string_lossy().as_ref()] {
        let e = server.call(&remote, "os_install_from_folder", json!({"path": bad})).unwrap_err();
        assert!(!e.message.contains("app.json"), "{bad}: refused by the Files rules, not read: {e:?}");
        let e = server.call(&remote, "os_local_repo_link", json!({"name": "r", "path": bad})).unwrap_err();
        assert!(!e.message.contains("catalog"), "{bad}: {e:?}");
    }
    // A folder inside their Files is the Armory's to judge (here: a broken app.json).
    let e = server.call(&remote, "os_install_from_folder", json!({"path": "pkg"})).unwrap_err();
    assert!(e.message.contains("app.json") || e.message.contains("manifest"), "{e:?}");
}

/// The lock and the sign-in screen, in one test: the session lock is one flag per process (`access::shell_locked`).
#[test]
fn the_lock_and_the_sign_in_screen_keep_the_ur7_and_web3_rules() {
    let t = common::TestDir::new("bos-unify4-login");
    let paths = home(&t);
    let ps = Providers::shipped();
    let sam_pw = "sam-password-1";
    battalion_host::usermgmt::add(&paths, "sam", "Sam", "user", 7).unwrap();
    auth::enroll(&paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret("owner-password-1")).unwrap();
    auth::enroll(&paths, &ps, &UserId::new("sam").unwrap(), PASSWORD, &Credential::secret(sam_pw)).unwrap();
    let main = local(access::MAIN);
    let login = local(access::LOGIN);
    let remote_login = ctx(access::LOGIN, Principal::owner(), Transport::Remote);

    // Login off: a lock nobody could open is refused, and nothing is locked.
    let fake = Fake::new(HostKind::Desktop);
    let api = shell_with(&paths, Box::new(fake.clone()));
    assert!(api.call(&main, "os_lock", Value::Null).is_err());
    assert!(!access::shell_locked());

    auth::set_login(&paths, &ps, true).unwrap();
    access::set_shell_locked(false);
    let api = shell_with(&paths, Box::new(fake.clone()));
    let events = heard(&api);

    // os_lock: the shell only, on this device; the host's screen covers the shell; the shell hears it.
    assert_eq!(api.call(&login, "os_lock", Value::Null).unwrap_err().code, "denied");
    assert_eq!(api.call(&ctx(access::MAIN, Principal::owner(), Transport::Remote), "os_lock", Value::Null).unwrap_err().code, "not_available");
    assert!(!access::shell_locked(), "a remote call never locks this host's session");
    api.call(&main, "os_lock", Value::Null).unwrap();
    assert!(access::shell_locked() && api.core.login.lock().unwrap().locked());
    assert_eq!(fake.log(), vec!["show_login true".to_string()]);
    assert!(events.lock().unwrap().contains(&("os://login-changed".to_string(), json!({"locked": true}))));
    // Locked: the shell's commands wait.
    assert_eq!(api.call(&main, "os_local_repos", Value::Null).unwrap_err().code, "locked");

    // The sign-in screen's calls: the login window on this device only. Over the network the list is never sent (WEB-3).
    assert_eq!(api.call(&main, "os_login_users", Value::Null).unwrap_err().code, "denied");
    assert_eq!(api.call(&remote_login, "os_login_users", Value::Null).unwrap_err().code, "not_available");
    assert_eq!(api.call(&remote_login, "os_login_submit", json!({"user": "sam", "password": sam_pw})).unwrap_err().code, "not_available");
    assert_eq!(api.call(&remote_login, "os_login_guest", Value::Null).unwrap_err().code, "not_available");
    let list = api.call(&login, "os_login_users", Value::Null).unwrap();
    assert_eq!((list["enabled"].as_bool(), list["locked"].as_bool(), list["current"].as_str(), list["guestEnabled"].as_bool()), (Some(true), Some(true), Some("owner"), Some(false)));
    let ids: Vec<&str> = list["users"].as_array().unwrap().iter().map(|u| u["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"owner") && ids.contains(&"sam"), "{list}");
    assert!(!list.to_string().contains(sam_pw) && !list.to_string().contains("argon"), "never a secret: {list}");

    // A wrong password changes nothing; the right one switches to sam, unlocks, tells the shell and closes the screen.
    let e = api.call(&login, "os_login_submit", json!({"user": "sam", "password": "nope"})).unwrap_err();
    assert_eq!(e.message, "the password did not match");
    assert!(access::shell_locked());
    assert_eq!(api.call(&login, "os_login_submit", json!({"user": "sam", "password": sam_pw})).unwrap(), json!({"user": "sam"}));
    assert_eq!(api.core.principal().uid.as_str(), "sam");
    assert!(!access::shell_locked() && !api.core.login.lock().unwrap().locked());
    assert_eq!(fake.log().last().unwrap(), "login_done");
    assert!(events.lock().unwrap().contains(&("os://login-changed".to_string(), json!({"user": "sam", "locked": false, "switched": true}))));

    // A host with no sign-in screen of its own: the lock is taken back, never left with nothing to open it.
    let blind = Fake { screen: false, ..Fake::new(HostKind::Desktop) };
    let api2 = shell_with(&paths, Box::new(blind));
    // With sign-in on a shell starts locked; somebody has signed in.
    *api2.core.login.lock().unwrap() = battalion_host::auth::SessionLock::new();
    let e = api2.call(&main, "os_lock", Value::Null).unwrap_err();
    assert_eq!(e.code, "not_available");
    assert!(!access::shell_locked() && !api2.core.login.lock().unwrap().locked());
    // REVIEW-NEXT-1 A3: a session that was locked already (the start, with sign-in on) stays locked when the screen fails at a second
    // lock (Win+L): nobody has signed in.
    let users = battalion_host::userreg::load_users(&paths.system()).unwrap();
    api2.core.login.lock().unwrap().lock(&users).unwrap();
    access::set_shell_locked(true);
    assert!(api2.lock_session().is_err());
    assert!(access::shell_locked() && api2.core.login.lock().unwrap().locked(), "only a lock this call made is taken back");
    *api2.core.login.lock().unwrap() = battalion_host::auth::SessionLock::new();
    access::set_shell_locked(false);

    // Guest: offered and signed in on the desktop when the owner turned it on; never on a phone (Q2).
    battalion_host::usermgmt::set_guest(&paths, true).unwrap();
    let phone = shell_with(&paths, Box::new(Fake::new(HostKind::Mobile)));
    assert_eq!(phone.call(&login, "os_login_users", Value::Null).unwrap()["guestEnabled"], json!(false));
    let e = phone.call(&login, "os_login_guest", Value::Null).unwrap_err();
    assert_eq!(e.message, "guest sign-in is off; the owner can turn it on");
    // The phone can sign in as another user (doc 6, UNIFY-4 done-when).
    assert_eq!(phone.call(&login, "os_login_submit", json!({"user": "sam", "password": sam_pw})).unwrap(), json!({"user": "sam"}));
    let desk = Fake::new(HostKind::Desktop);
    let api3 = shell_with(&paths, Box::new(desk.clone()));
    assert_eq!(api3.call(&login, "os_login_users", Value::Null).unwrap()["guestEnabled"], json!(true));
    let g = api3.call(&login, "os_login_guest", Value::Null).unwrap();
    assert!(battalion_host::usermgmt::is_guest(&paths, g["user"].as_str().unwrap()), "{g}");
    assert_eq!(desk.log(), vec!["login_done".to_string()]);
    access::set_shell_locked(false);
}
