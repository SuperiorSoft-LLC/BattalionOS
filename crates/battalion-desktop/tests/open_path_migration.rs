// SPDX-License-Identifier: MPL-2.0
//! AUDIT-FIX-1 (CODE-AUDIT-1 finding 1): every app open reaches the COLL-SYNC-8 migration before its frame loads.
//!
//! The open goes `os_open_app_window` -> `os://app-open` -> the shell shows the view -> `AppFrames` asks `os.appPage` ->
//! `os_app_page` -> `host::page_of` -> `page_of_on`, which runs `migrate_collections` before it hands out the url. The phone's slot
//! takes the same page (`openOp(id, page, …)` is only sent with the page `os_app_page` answered), and the phone host registers the
//! same `os_app_page`. The migration itself, through `page_of_on` on both the desktop and the phone (interception) serving, is
//! proven by `host::tests::audit_fix_1_*` (lib tests, gui feature). This file pins the wiring as text, so it runs without the GUI.

fn read(p: &str) -> String {
    std::fs::read_to_string(format!("{}/{p}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn body_of<'a>(src: &'a str, head: &str) -> &'a str {
    let rest = src.split(head).nth(1).unwrap_or_else(|| panic!("no {head}"));
    rest.split("\n}\n").next().unwrap()
}

#[test]
fn the_open_request_ends_in_os_app_page() {
    let cmds = read("src/commands.rs");
    let open = body_of(&cmds, "pub async fn os_open_app_window(");
    assert!(open.contains("crate::events::APP_OPEN"), "os_open_app_window says os://app-open");
    let os = read("ui/src/os.ts");
    assert!(os.contains(r#"listen("os://app-open""#), "the shell hears os://app-open");
    assert!(os.contains(r#"appPage: (id) => call("os_app_page", { id })"#));
    let app = read("ui/src/App.tsx");
    assert!(app.contains("os.onOpen((id) => showRef.current(id))"), "app-open shows the view");
    let frames = read("ui/src/AppFrames.tsx");
    assert!(frames.contains("os.appPage(id).then("), "a view's frame gets its page from os_app_page");
    assert!(frames.contains("openOp(id, page,"), "the phone slot opens with that page");
}

#[test]
fn os_app_page_runs_the_migration_before_the_frame_gets_its_url() {
    let cmds = read("src/commands.rs");
    let page = body_of(&cmds, "pub async fn os_app_page(");
    let call = page.find("crate::host::page_of(").expect("os_app_page asks page_of");
    let notice = page.find("emit_migration_notices(").expect("os_app_page shows the migration notices");
    assert!(call < notice);
    let host = read("src/host.rs");
    let on = body_of(&host, "pub fn page_of_on(");
    let migrate = on.find("migrate_collections(paths, id, &m)").expect("page_of_on runs the migration");
    // Every fresh page (dev url, interception on the phone, the desktop's page server) is built after it.
    for built in ["dev_url", "if intercept {", "AppServer::start_on("] {
        assert!(migrate < on.find(built).unwrap_or_else(|| panic!("no {built}")), "the migration runs before {built}");
    }
    assert!(body_of(&host, "pub fn page_of(").contains("page_of_on("));
    // The app's own window runs the same helper, on the signed-in user's home (UR-FIX-2: their Files and app store).
    // LOCK-PERSON-1: the user is the window's own person, given by the caller.
    let own = body_of(&host, "pub fn open_app_window(");
    assert!(own.contains("let mine = host.paths.as_user(uid);") && own.contains("migrate_collections(&mine, id, &m)"));
}

#[test]
fn the_phone_host_serves_the_same_os_app_page() {
    // UNIFY-2: the phone builds its handler from the desktop's one list (`bos_handlers!(mobile, ..)`), so it serves os_app_page
    // exactly when the list has it and `NOT_ON_MOBILE` does not.
    let android = read("../battalion-android/src/lib.rs");
    assert!(android.contains("bos_handlers!(") && android.contains("mobile,"), "the phone registers the desktop's one command list");
    assert!(read("src/handlers.rs").contains("$crate::commands::os_app_page,"), "the list holds os_app_page");
    assert!(!battalion_desktop::shell_lists::NOT_ON_MOBILE.iter().any(|(n, _)| *n == "os_app_page"), "os_app_page is served on the phone");
}
