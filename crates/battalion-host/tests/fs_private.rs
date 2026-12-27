// SPDX-License-Identifier: MPL-2.0
//! FS-PRIVATE-1: the folders apps can't see (`fs.private`). Every file call, by every name of the folder: its own, another case, a
//! short 8.3 name, a link to it, a link on the way to it, and a change of a folder above it. Then the list in `os.json` and the
//! commands of its Settings section. Every root and home here is a temp folder.

use battalion_host::fs::{open_for, private, Fs, FsError, Settings, Watches};
use battalion_host::shell::{access, CoreParts, HostKind, ShellApi, ShellCore, ShellCtx, ShellHooks};
use battalion_host::{Paths, Principal, Transport, UserId};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

mod common;

/// [`common::dir_link`] for paths joined with `/` (`mklink` takes a `/` for a switch).
fn dir_link(link: &Path, target: &Path) -> bool {
    let own = |p: &Path| p.components().collect::<std::path::PathBuf>();
    common::dir_link(&own(link), &own(target))
}

fn at(dir: &Path) -> Fs {
    Fs::with_root(&dir.join("root"), None, Settings::default()).unwrap()
}

/// A root laid out as the owner's: our work, the local update source with its keys, and a plain folder.
fn laid_out(dir: &Path) -> Fs {
    let root = dir.join("root");
    for d in ["Dev/work/repo", "Dev/local-repo/keys", "Dev/local-repo/test-keys", "Dev/local-repo/apps", "Pictures"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    for f in ["Dev/work/repo/code.rs", "Dev/local-repo/keys/k.key", "Dev/local-repo/test-keys/t.key", "Dev/local-repo/catalog.json", "Pictures/a.txt"] {
        std::fs::write(root.join(f), "text").unwrap();
    }
    at(dir)
}

fn names(v: &Value) -> Vec<&str> {
    v["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect()
}

/// Every call that names a place, aimed at `p` (`inside`: something in it).
fn every_call(p: &str, inside: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("os_fs_list", json!({"path": p})),
        ("os_fs_stat", json!({"path": p})),
        ("os_fs_stat", json!({"path": format!("{p}/{inside}")})),
        ("os_fs_read", json!({"path": format!("{p}/{inside}")})),
        // Not there: the answer may not tell that.
        ("os_fs_read", json!({"path": format!("{p}/no-such-file")})),
        ("os_fs_stat", json!({"path": format!("{p}/no-such-folder/deep/x")})),
        ("os_fs_write", json!({"path": format!("{p}/{inside}"), "data": "evil"})),
        ("os_fs_write", json!({"path": format!("{p}/new.txt"), "data": "evil"})),
        ("os_fs_write", json!({"path": format!("{p}/{inside}"), "data": "evil", "append": true})),
        ("os_fs_mkdir", json!({"path": format!("{p}/new")})),
        ("os_fs_rename", json!({"from": format!("{p}/{inside}"), "to": "out"})),
        ("os_fs_rename", json!({"from": "Pictures/a.txt", "to": format!("{p}/in.txt")})),
        ("os_fs_copy", json!({"from": p, "to": "out"})),
        ("os_fs_copy", json!({"from": format!("{p}/{inside}"), "to": "out"})),
        ("os_fs_copy", json!({"from": "Pictures/a.txt", "to": format!("{p}/in.txt")})),
        ("os_fs_trash", json!({"path": format!("{p}/{inside}")})),
        ("os_fs_delete", json!({"path": format!("{p}/{inside}"), "recursive": true})),
    ]
}

/// The calls on the folder itself (a link's own name is not private: moving the link moves nothing).
fn on_itself(p: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("os_fs_rename", json!({"from": p, "to": "out"})),
        ("os_fs_trash", json!({"path": p})),
        ("os_fs_delete", json!({"path": p, "recursive": true})),
        ("os_fs_write", json!({"path": p, "data": "evil"})),
    ]
}

fn all_refused(fs: &Fs, calls: Vec<(&'static str, Value)>) {
    for (cmd, args) in calls {
        assert_eq!(fs.call(cmd, &args), Err(FsError::Private), "{cmd} {args}");
    }
    assert!(!fs.root().join("out").exists(), "nothing came out");
}

fn untouched(fs: &Fs) {
    for f in ["Dev/work/repo/code.rs", "Dev/local-repo/keys/k.key", "Dev/local-repo/test-keys/t.key"] {
        assert_eq!(std::fs::read_to_string(fs.root().join(f)).unwrap(), "text", "{f}");
    }
    assert_eq!(std::fs::read_dir(fs.root().join("Dev/work")).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(fs.root().join("Dev/local-repo/test-keys")).unwrap().count(), 1);
}

#[test]
fn by_default_our_work_and_the_keys_are_refused_to_every_call() {
    assert_eq!(Settings::default().private, ["Dev/work", "Dev/local-repo/keys", "Dev/local-repo/test-keys"]);
    let t = tempfile::tempdir().unwrap();
    let fs = laid_out(t.path());
    for (p, inside) in [("Dev/work", "repo"), ("Dev/work/repo", "code.rs"), ("Dev/local-repo/keys", "k.key"), ("Dev/local-repo/test-keys", "t.key")] {
        all_refused(&fs, every_call(p, inside));
        all_refused(&fs, on_itself(p));
        assert_eq!(fs.open_file(&format!("{p}/{inside}")).err(), Some(FsError::Private));
        assert_eq!(fs.write_stream(&format!("{p}/up.bin"), &mut &b"x"[..], 1, true), Err(FsError::Private));
        assert_eq!(fs.real_path(p), Err(FsError::Private));
    }
    untouched(&fs);
    // The refusal says in plain words what it is and where to change it.
    let e = fs.read("Dev/work/repo/code.rs", 0, None, true).unwrap_err();
    assert_eq!((e.code(), e.to_string().contains("hidden from apps") && e.to_string().contains("Folders apps can't see")), ("private", true));
    // Everything beside them works as before.
    assert_eq!(fs.read("Dev/local-repo/catalog.json", 0, None, true).unwrap()["data"], "text");
    fs.call("os_fs_write", &json!({"path": "Dev/workshop.txt", "data": "fine"})).unwrap();
    fs.call("os_fs_rename", &json!({"from": "Dev/local-repo/apps", "to": "apps"})).unwrap();
}

#[test]
fn a_list_leaves_them_out_and_says_how_many() {
    let t = tempfile::tempdir().unwrap();
    let fs = laid_out(t.path());
    let dev = fs.list("Dev", None, None).unwrap();
    assert_eq!((names(&dev), &dev["hidden"]), (vec!["local-repo"], &json!(1)));
    let repo = fs.list("Dev/local-repo", None, None).unwrap();
    assert_eq!((names(&repo), &repo["hidden"]), (vec!["apps", "catalog.json"], &json!(2)));
    // Pages count what is shown.
    let one = fs.list("Dev/local-repo", None, Some(1)).unwrap();
    let two = fs.list("Dev/local-repo", one["cursor"].as_str(), Some(1)).unwrap();
    assert_eq!((names(&one), names(&two), &two["cursor"]), (vec!["apps"], vec!["catalog.json"], &Value::Null));
    assert!(fs.list("Pictures", None, None).unwrap().get("hidden").is_none());
    // A search is a walk of lists (there is no search call): it never meets them.
    let (mut todo, mut seen) = (vec![String::new()], Vec::new());
    while let Some(d) = todo.pop() {
        for e in fs.list(&d, None, None).unwrap()["entries"].as_array().unwrap() {
            let p = if d.is_empty() { e["name"].as_str().unwrap().to_string() } else { format!("{d}/{}", e["name"].as_str().unwrap()) };
            if e["kind"] == "dir" {
                todo.push(p.clone());
            }
            seen.push(p);
        }
    }
    assert!(!seen.iter().any(|p| p.contains("work") || p.contains("keys")), "{seen:?}");
    assert!(seen.contains(&"Dev/local-repo/catalog.json".to_string()), "{seen:?}");
}

#[test]
fn a_folder_above_them_is_not_moved_copied_or_deleted() {
    let t = tempfile::tempdir().unwrap();
    let fs = laid_out(t.path());
    for p in ["Dev", "Dev/local-repo"] {
        for (cmd, args) in [
            ("os_fs_rename", json!({"from": p, "to": "out"})),
            ("os_fs_copy", json!({"from": p, "to": "out"})),
            ("os_fs_trash", json!({"path": p})),
            ("os_fs_delete", json!({"path": p, "recursive": true})),
            ("os_fs_delete", json!({"path": p})),
        ] {
            assert_eq!(fs.call(cmd, &args), Err(FsError::HoldsPrivate), "{cmd} {args}");
        }
    }
    assert_eq!(fs.call("os_fs_copy", &json!({"from": "", "to": "Pictures/all"})), Err(FsError::HoldsPrivate), "the root holds them too");
    assert!(!fs.root().join("out").exists());
    untouched(&fs);
    // Not there: nothing to keep.
    let t = tempfile::tempdir().unwrap();
    let fs = at(t.path());
    std::fs::create_dir_all(fs.root().join("Dev/notes")).unwrap();
    fs.call("os_fs_rename", &json!({"from": "Dev", "to": "Old"})).unwrap();
    fs.call("os_fs_mkdir", &json!({"path": "Dev"})).unwrap();
    // An app may not make one either (or put a folder of its own in that place).
    assert_eq!(fs.call("os_fs_mkdir", &json!({"path": "Dev/work"})), Err(FsError::Private));
    assert_eq!(fs.call("os_fs_rename", &json!({"from": "Old", "to": "Dev/work"})), Err(FsError::Private));
}

#[test]
fn no_other_spelling_gets_there() {
    let t = tempfile::tempdir().unwrap();
    let fs = laid_out(t.path());
    // Trailing dots and spaces, `\`, drives, `\\?\` and `..` are refused by the path rules.
    let full = fs.root().join("Dev/work/repo/code.rs").to_string_lossy().to_string();
    for p in ["Dev/work./repo/code.rs", "Dev/work /repo/code.rs", "Dev./work/repo/code.rs", "Dev/work::$INDEX_ALLOCATION/repo", "Dev\\work\\repo\\code.rs", "Pictures/../Dev/work/repo/code.rs", "Dev//work/repo/code.rs", r"\\?\C:\x", full.as_str()] {
        assert!(matches!(fs.read(p, 0, None, true), Err(FsError::BadPath(_))), "{p}");
        assert!(matches!(fs.write(p, b"evil", true), Err(FsError::BadPath(_))), "{p}");
    }
    #[cfg(windows)]
    {
        for (p, inside) in [("dev/WORK", "repo"), ("DEV/Work/REPO", "Code.rs"), ("Dev/LOCAL-REPO/Keys", "K.KEY")] {
            all_refused(&fs, every_call(p, inside));
            all_refused(&fs, on_itself(p));
        }
        assert_eq!(fs.call("os_fs_rename", &json!({"from": "DEV", "to": "out"})), Err(FsError::HoldsPrivate));
        // The list in the settings may be written in another case too.
        let s = Settings { private: vec!["dEV/wORK".into()], ..Settings::default() };
        let other = Fs::with_root(fs.root(), None, s).unwrap();
        all_refused(&other, every_call("Dev/work", "repo"));
        assert_eq!(names(&other.list("Dev", None, None).unwrap()), ["local-repo"]);
    }
    untouched(&fs);
}

/// The 8.3 name Windows keeps for `p`; `None` when this volume makes none.
#[cfg(windows)]
fn short_name(p: &Path) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let plain = p.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let out = std::process::Command::new("cmd").raw_arg(format!("/d /c for %I in (\"{plain}\") do @echo %~nxsI")).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    s.contains('~').then_some(s)
}

#[cfg(windows)]
#[test]
fn a_short_name_is_the_same_folder() {
    let t = tempfile::tempdir().unwrap();
    let fs = laid_out(t.path());
    let (Some(repo), Some(keys)) = (short_name(&fs.root().join("Dev/local-repo")), short_name(&fs.root().join("Dev/local-repo/test-keys"))) else {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "SKIPPED a_short_name_is_the_same_folder: this volume makes no 8.3 names");
        return;
    };
    for p in [format!("Dev/local-repo/{keys}"), format!("Dev/{repo}/{keys}"), format!("Dev/{repo}/test-keys")] {
        assert!(fs.root().join(&p).join("t.key").is_file(), "{p} names the folder");
        all_refused(&fs, every_call(&p, "t.key"));
        all_refused(&fs, on_itself(&p));
    }
    for cmd in ["os_fs_trash", "os_fs_delete"] {
        assert_eq!(fs.call(cmd, &json!({"path": format!("Dev/{repo}"), "recursive": true})), Err(FsError::HoldsPrivate));
    }
    assert_eq!(fs.call("os_fs_rename", &json!({"from": format!("Dev/{repo}"), "to": "out"})), Err(FsError::HoldsPrivate));
    untouched(&fs);
}

#[test]
fn links_lead_to_the_same_refusal() {
    if !common::dir_links_or_skip("fs_private: links lead to the same refusal") {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let fs = laid_out(t.path());
    let root = fs.root().to_path_buf();
    // A link to one, to a folder in one, and to a folder above one.
    assert!(dir_link(&root.join("way-in"), &root.join("Dev/work")) && dir_link(&root.join("Pictures/deep"), &root.join("Dev/work/repo")) && dir_link(&root.join("up"), &root.join("Dev")));
    let fs = at(t.path());
    all_refused(&fs, every_call("way-in", "repo"));
    all_refused(&fs, every_call("Pictures/deep", "code.rs"));
    all_refused(&fs, every_call("up/work", "repo"));
    all_refused(&fs, on_itself("up/work"));
    assert_eq!(names(&fs.list("up", None, None).unwrap()), ["local-repo"]);
    // A copy does not go through the link inside: it says so and leaves nothing.
    assert_eq!(fs.call("os_fs_copy", &json!({"from": "Pictures", "to": "out"})), Err(FsError::HoldsPrivate));
    assert!(!root.join("out").exists());
    // The link itself is an app's to remove: what it leads to stays.
    fs.call("os_fs_delete", &json!({"path": "way-in"})).unwrap();
    untouched(&fs);
}

#[test]
fn a_private_folder_that_is_a_link_is_hidden_where_it_really_is() {
    if !common::dir_links_or_skip("fs_private: a private folder that is a link") {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("root");
    std::fs::create_dir_all(root.join("Store/real-work/repo")).unwrap();
    std::fs::create_dir_all(root.join("Dev")).unwrap();
    std::fs::write(root.join("Store/real-work/repo/code.rs"), "text").unwrap();
    std::fs::create_dir(root.join("Pictures")).unwrap();
    std::fs::write(root.join("Pictures/a.txt"), "text").unwrap();
    // Dev/work -> middle -> Store/real-work
    assert!(dir_link(&root.join("middle"), &root.join("Store/real-work")) && dir_link(&root.join("Dev/work"), &root.join("middle")));
    let fs = at(t.path());
    all_refused(&fs, every_call("Dev/work", "repo"));
    all_refused(&fs, every_call("Store/real-work", "repo"));
    all_refused(&fs, on_itself("Store/real-work"));
    assert!(names(&fs.list("Store", None, None).unwrap()).is_empty() && names(&fs.list("Dev", None, None).unwrap()).is_empty());
    // A link on the way moved or removed, or the folder that holds the real one: the real folder would be in the open.
    for p in ["middle", "Store", "Dev"] {
        assert_eq!(fs.call("os_fs_rename", &json!({"from": p, "to": "out"})).unwrap_err().code(), "private", "{p}");
        assert_eq!(fs.call("os_fs_delete", &json!({"path": p, "recursive": true})).unwrap_err().code(), "private", "{p}");
    }
    assert_eq!(std::fs::read_to_string(root.join("Dev/work/repo/code.rs")).unwrap(), "text");
    // A link that leads to itself is refused and does not hang.
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("root/Dev")).unwrap();
    assert!(dir_link(&t.path().join("root/Dev/work"), &t.path().join("root/Dev/work")));
    assert_eq!(at(t.path()).list("Dev/work", None, None), Err(FsError::Private));
}

#[test]
fn a_watch_never_tells_of_them() {
    let t = tempfile::tempdir().unwrap();
    let fs = laid_out(t.path());
    let mut ws = Watches::default();
    assert_eq!(ws.add(&fs, "aa", "Dev/work"), Err(FsError::Private));
    ws.add(&fs, "aa", "Dev").unwrap();
    ws.add(&fs, "aa", "Dev/local-repo").unwrap();
    ws.add(&fs, "aa", "Pictures").unwrap();
    std::fs::write(fs.root().join("Dev/work/new.txt"), "1").unwrap();
    std::fs::remove_dir_all(fs.root().join("Dev/local-repo/keys")).unwrap();
    std::fs::write(fs.root().join("Dev/local-repo/seen.txt"), "1").unwrap();
    let told: Vec<String> = ws.poll(&fs).iter().map(|(_, _, c)| c["path"].as_str().unwrap().to_string()).collect();
    assert!(told.contains(&"Dev/local-repo/seen.txt".to_string()), "{told:?}");
    assert!(!told.iter().any(|p| p.contains("work") || p.contains("keys")), "{told:?}");
    // Hidden while it is watched: gone, as far as the app can tell.
    let hidden = Fs::with_root(fs.root(), None, Settings { private: vec!["Pictures".into()], ..Settings::default() }).unwrap();
    let c = ws.poll(&hidden);
    assert!(c.iter().any(|(_, _, c)| c["path"] == "Pictures" && c["change"] == "removed"), "{c:?}");
}

#[test]
fn a_copy_to_another_root_does_not_leave_a_part_out_in_silence() {
    use battalion_host::xfer::{transfer, Limits, LocalEnd};
    let (t, u) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (from, to) = (laid_out(t.path()), at(u.path()));
    for (p, mv) in [("Dev", false), ("Dev", true), ("Dev/work", false), ("Dev/work", true)] {
        let e = transfer(&LocalEnd(&from), p, &LocalEnd(&to), "got", mv, Limits::from_settings(&from.settings), &Default::default(), &mut |_| {}).unwrap_err();
        assert_eq!(e.code, "private", "{p}");
        assert!(std::fs::read_dir(to.root()).unwrap().next().is_none());
    }
    untouched(&from);
}

// ---- the setting --------------------------------------------------------------------------------------------------------------

/// A home whose owner's Files root is in the test's own temp folder.
fn home(d: &Path) -> Paths {
    let p = Paths::new(d.join("home"));
    p.ensure().unwrap();
    battalion_host::userreg::save_users(&p, &battalion_host::userreg::Users::default()).unwrap();
    common::test_home::pin_files_root(&p.os_json(), &d.join("root"));
    laid_out(d);
    p
}

fn set(p: &Paths, f: impl FnOnce(&mut Value)) {
    let mut v: Value = battalion_host::store::read_json(&p.os_json()).unwrap().unwrap();
    f(&mut v);
    battalion_host::store::write_json(&p.os_json(), &v).unwrap();
}

#[test]
fn the_list_is_the_computers_never_a_persons_own() {
    let t = tempfile::tempdir().unwrap();
    let p = home(t.path());
    assert_eq!(open_for(&p).unwrap().settings.private, private::DEFAULT);
    set(&p, |v| v["fs"]["private"] = json!(["Pictures", "Dev\\local-repo\\keys/"]));
    let fs = open_for(&p).unwrap();
    assert_eq!(fs.settings.private, ["Pictures", "Dev/local-repo/keys"], "either slash, none at the end");
    assert_eq!(fs.stat("Pictures/a.txt"), Err(FsError::Private));
    assert!(fs.stat("Dev/work").is_ok(), "the list replaces the default");
    // A person's own settings may change `fs`, not this key of it.
    let mine = battalion_host::fs::OsPaths::user_json(&p).unwrap();
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, r#"{"sections":{"fs":{"private":[],"listMax":7}}}"#).unwrap();
    let fs = open_for(&p).unwrap();
    assert_eq!((fs.settings.list_max, fs.stat("Pictures/a.txt")), (7, Err(FsError::Private)));
}

#[test]
fn a_list_that_cannot_be_read_stops_file_calls_instead_of_opening_the_folders() {
    let t = tempfile::tempdir().unwrap();
    let p = home(t.path());
    for bad in [json!("Dev/work"), json!([1]), json!(["../x"]), json!([""]), json!(null)] {
        set(&p, |v| v["fs"]["private"] = bad.clone());
        let e = open_for(&p).unwrap_err();
        assert_eq!(e.code(), "no_root", "{bad}: {e}");
        assert!(e.to_string().contains("hidden from apps"), "{e}");
    }
    std::fs::write(p.os_json(), "{ half").unwrap();
    assert_eq!(open_for(&p).unwrap_err().code(), "no_root");
}

#[test]
fn another_persons_files_have_no_private_folders() {
    let t = tempfile::tempdir().unwrap();
    let p = home(t.path());
    let sam = Principal { uid: UserId::new("sam").unwrap(), ..Principal::owner() }.scoped(&p);
    let fs = open_for(&sam).unwrap();
    for d in ["Dev", "Dev/work"] {
        fs.call("os_fs_mkdir", &json!({"path": d})).unwrap();
    }
    assert_eq!(names(&fs.list("Dev", None, None).unwrap()), ["work"]);
}

struct Kind(HostKind);
impl ShellHooks for Kind {
    fn host_kind(&self) -> HostKind {
        self.0
    }
}

fn shell(paths: &Paths, kind: HostKind) -> Arc<ShellApi> {
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login, _) = battalion_host::auth::start(paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let cheap = battalion_host::keyvault::VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..Default::default() };
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login,
        auth: battalion_host::auth::Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault: battalion_host::keyvault::KeyVault::open_with(paths, &cheap),
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(paths)),
        openwith: battalion_host::modules::openwith_slot(paths),
        catalog: battalion_host::modules::openwith_slot(paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(Kind(kind)))
}

/// A person with the rights of a shipped `role`.
fn with_role(role: &str, label: &str) -> ShellCtx {
    let roles = battalion_host::userreg::Roles::default();
    let rights = battalion_host::userreg::RIGHTS.iter().filter(|r| roles.has_right(role, r)).map(|r| r.to_string()).collect();
    ShellCtx { principal: Principal { uid: UserId::new("sam").unwrap(), role: role.into(), rights, method: "test".into() }, label: label.into(), transport: Transport::Local }
}

#[test]
fn an_admin_changes_the_list_in_settings_and_nobody_else() {
    let t = tempfile::tempdir().unwrap();
    let p = home(t.path());
    set(&p, |v| v["fs"]["listMax"] = json!(9));
    let api = shell(&p, HostKind::Desktop);
    let admin = with_role("admin", access::MAIN);
    let paths_of = |v: &Value| v["folders"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    // A plain user, a guest and an app's window: not even the names.
    for who in [with_role("user", access::MAIN), with_role("guest", access::MAIN), with_role("owner", "app-aa"), with_role("admin", "login")] {
        for (cmd, a) in [("os_fs_private_get", json!({})), ("os_fs_private_add", json!({"path": "Pictures"})), ("os_fs_private_remove", json!({"path": "Dev/work"}))] {
            assert!(api.call(&who, cmd, a).is_err(), "{cmd} as {}", who.principal.role);
        }
    }
    let v = api.call(&admin, "os_fs_private_get", json!({})).unwrap();
    assert_eq!(paths_of(&v), private::DEFAULT);
    assert_eq!(v["folders"][0]["there"], true);
    // Hide one: the owner's apps lose it at once. The same again, or one inside it, adds nothing.
    for given in ["Pictures".to_string(), "Pictures".into(), "Dev/work/repo".into(), t.path().join("root").join("Pictures").display().to_string()] {
        let v = api.call(&admin, "os_fs_private_add", json!({"path": given})).unwrap();
        assert_eq!(paths_of(&v), ["Dev/work", "Dev/local-repo/keys", "Dev/local-repo/test-keys", "Pictures"], "{given}");
    }
    assert_eq!(open_for(&p).unwrap().stat("Pictures/a.txt"), Err(FsError::Private));
    assert_eq!(open_for(&p).unwrap().settings.list_max, 9, "every other key is kept");
    // Show one again.
    let v = api.call(&admin, "os_fs_private_remove", json!({"path": "Dev/work"})).unwrap();
    assert_eq!(paths_of(&v), ["Dev/local-repo/keys", "Dev/local-repo/test-keys", "Pictures"]);
    assert!(open_for(&p).unwrap().stat("Dev/work/repo/code.rs").is_ok());
    assert!(api.call(&admin, "os_fs_private_remove", json!({"path": "Dev/work"})).is_err(), "it is not in the list");
    // Empty stays empty: the default does not come back.
    for f in paths_of(&v) {
        api.call(&admin, "os_fs_private_remove", json!({"path": f})).unwrap();
    }
    assert!(paths_of(&api.call(&admin, "os_fs_private_get", json!({})).unwrap()).is_empty());
    assert!(open_for(&p).unwrap().stat("Dev/local-repo/keys/k.key").is_ok());
}

#[test]
fn what_cannot_be_hidden_is_said_and_changes_nothing() {
    let t = tempfile::tempdir().unwrap();
    let p = home(t.path());
    let api = shell(&p, HostKind::Desktop);
    let admin = with_role("admin", access::MAIN);
    let root = t.path().join("root");
    std::fs::create_dir_all(root.join("Collections/authors")).unwrap();
    std::fs::create_dir_all(t.path().join("elsewhere")).unwrap();
    let before = std::fs::read(p.os_json()).unwrap();
    let full = |q: &Path| q.display().to_string();
    for bad in ["".to_string(), "/".into(), full(&root), "nope".into(), "Pictures/a.txt".into(), "../elsewhere".into(), full(&t.path().join("elsewhere")), "Collections".into(), "Collections/authors".into()] {
        assert!(api.call(&admin, "os_fs_private_add", json!({"path": bad})).is_err(), "{bad:?}");
    }
    assert_eq!(std::fs::read(p.os_json()).unwrap(), before);
    // From a browser on a computer with its own screen: read, not changed.
    let web = ShellCtx { transport: Transport::Remote, ..with_role("admin", access::MAIN) };
    assert!(api.call(&web, "os_fs_private_get", json!({})).is_ok());
    for (cmd, a) in [("os_fs_private_add", "Pictures"), ("os_fs_private_remove", "Dev/work")] {
        assert_eq!(api.call(&web, cmd, json!({"path": a})).unwrap_err().code, "denied", "{cmd}");
    }
    // A server has no other screen than the browser.
    let v = shell(&p, HostKind::Server).call(&web, "os_fs_private_remove", json!({"path": "Dev/work"})).unwrap();
    assert_eq!(v["folders"].as_array().unwrap().len(), 2);
}
