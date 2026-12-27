// SPDX-License-Identifier: MPL-2.0
//! The command surface is frozen in docs/commands.md. These tests read the sources as text, so they
//! run without the GUI feature.

use std::collections::BTreeSet;

fn read(p: &str) -> String {
    std::fs::read_to_string(format!("{}/{p}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Every `#[tauri::command]` item: (is_async, name).
fn commands() -> Vec<(bool, String)> {
    let src = read("src/commands.rs");
    let mut out = Vec::new();
    let lines: Vec<&str> = src.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        if l.trim() == "#[tauri::command]" {
            let f = lines[i + 1].trim();
            let is_async = f.starts_with("pub async fn ");
            let name = f.trim_start_matches("pub ").trim_start_matches("async ").trim_start_matches("fn ").split('(').next().unwrap();
            out.push((is_async, name.to_string()));
        }
    }
    out
}

/// WEB-1: a command's text as the checks below read it. A command moved into the transport-neutral shell table is a one-line
/// adapter here (`shell_call(&window, &host, "<name>", ..)`); its checks are in its body in `battalion-host/src/shell/cmds.rs`
/// (UNIFY-1: or `win_cmds.rs`, the window commands) named after the command, so that body is read with it. Every other command:
/// the chunk as it is.
fn with_shell_body(name: &str, chunk: &str) -> String {
    if !chunk.contains(&format!("shell_call(&window, &host, \"{name}\"")) {
        return chunk.to_string();
    }
    let read = |f: &str| std::fs::read_to_string(format!("{}/../battalion-host/src/shell/{f}", env!("CARGO_MANIFEST_DIR"))).unwrap().replace("\r\n", "\n"); // a CRLF checkout (autocrlf) must not run the body past its closing brace
    let shell = format!("{}\n{}", read("cmds.rs"), read("win_cmds.rs"));
    let body = shell.split(&format!("\nfn {name}(")).nth(1).unwrap_or_else(|| panic!("{name} calls the shell table but battalion-host/src/shell/cmds.rs (or win_cmds.rs) has no fn {name}"));
    format!("{chunk}\n{}", body.split("\n}\n").next().unwrap())
}

#[test]
fn no_synchronous_command() {
    let c = commands();
    assert!(!c.is_empty());
    for (is_async, name) in c {
        assert!(is_async, "{name} is a synchronous command (it would block the UI thread)");
    }
}

#[test]
fn every_command_is_named_in_the_build_the_handler_and_the_docs() {
    let names: BTreeSet<String> = commands().into_iter().map(|c| c.1).collect();
    let build = read("build.rs");
    // UNIFY-2: the invoke handler is the one list both programs register (src/handlers.rs, bos_handlers!).
    let main = read("src/handlers.rs");
    let docs = std::fs::read_to_string(format!("{}/../../docs/commands.md", env!("CARGO_MANIFEST_DIR"))).unwrap();
    for n in &names {
        assert!(n.starts_with("os_"), "{n} must start with os_");
        assert!(build.contains(&format!("\"{n}\"")), "{n} missing from build.rs COMMANDS");
        assert!(main.contains(n.as_str()), "{n} missing from the invoke handler");
        assert!(docs.contains(&format!("`{n}`")), "{n} missing from docs/commands.md");
    }
}

#[test]
fn build_rs_commands_parse_as_the_phone_reads_them() {
    // AND-BUILD-FIX-1: battalion-android's build.rs reads this list as text (comma split, `//` lines dropped). Every entry
    // must then be one quoted name, or the phone's acl autogenerate fails on it.
    let build = read("build.rs");
    let list = build.split("const COMMANDS: &[&str] = &[").nth(1).and_then(|r| r.split("];").next()).expect("COMMANDS list");
    let list: String = list.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
    let entries: Vec<&str> = list.split(',').map(str::trim).filter(|c| !c.is_empty()).collect();
    assert!(!entries.is_empty());
    for e in entries {
        let name = e.strip_prefix('"').and_then(|e| e.strip_suffix('"')).unwrap_or_else(|| panic!("not one quoted name: {e:?}"));
        assert!(name.starts_with("os_") && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'), "bad command name: {name:?}");
    }
}

#[test]
fn every_command_checks_the_calling_window() {
    // The label comes from the runtime window. A command without a check would let any window act.
    let src = read("src/commands.rs");
    for chunk in src.split("#[tauri::command]").skip(1) {
        let name = chunk.split("fn ").nth(1).unwrap().split('(').next().unwrap();
        assert!(chunk.contains("window: WebviewWindow"), "{name} takes no calling window");
        let chunk = &with_shell_body(name, chunk);
        let body_checked = chunk.contains("authorize_app(") || chunk.contains("authorize_shell(") || chunk.contains("authorize_self(") || chunk.contains("caller_of(") || chunk.contains("authorize_win_caller(") || chunk.contains("authorize_app_read(") || chunk.contains("authorize_frame(") || chunk.contains("crate::access::LOGIN") || chunk.contains("authorize_terminal(");
        assert!(body_checked, "{name} does not check who is calling");
    }
}

#[test]
fn app_capability_grants_only_self_service_commands() {
    let app = read("capabilities/app.json");
    for forbidden in ["os-start-app", "os-stop-app", "os-install-app", "os-list-apps", "os-catalog", "os-open-app-window", "os-open-login", "os-update-app", "os-rollback-app", "os-remove-app", "os-exit"] {
        assert!(!app.contains(&format!("allow-{forbidden}\"")), "app windows must not be granted {forbidden}");
    }
}

#[test]
fn app_windows_get_the_two_self_commands_and_they_take_no_id() {
    let app = read("capabilities/app.json");
    for c in ["os-badge", "os-show-desktop"] {
        assert!(app.contains(&format!("allow-{c}\"")), "app windows must be granted {c}");
    }
    // The app is the calling window: neither command has an id argument.
    let src = read("src/commands.rs");
    for name in ["os_badge", "os_show_desktop"] {
        let sig = src.split(&format!("pub async fn {name}(")).nth(1).unwrap().split(')').next().unwrap();
        assert!(!sig.contains("id:"), "{name} must not take an id");
        assert!(sig.contains("window: WebviewWindow"));
    }
}

#[test]
fn an_app_opens_inside_the_window_not_in_one_of_its_own() {
    let src = read("src/commands.rs");
    let body = src.split("pub async fn os_open_app_window(").nth(1).unwrap().split("#[tauri::command]").next().unwrap();
    assert!(!body.contains("WebviewWindowBuilder") && !body.contains("open_app_window("), "os_open_app_window must not open a window of its own");
    assert!(body.contains("APP_OPEN"), "it says os://app-open so the shell opens the view");
}

#[test]
fn a_frame_gets_no_command_rights_of_the_window_that_holds_it() {
    // The shell window (main) has no remote url: a page in a frame of it is not the shell, so Tauri refuses its IPC.
    let main = read("capabilities/main.json");
    assert!(!main.contains("\"remote\""), "main must be local only");
    // The two shell commands that serve frames are main only and never granted to an app window.
    let app = read("capabilities/app.json");
    for c in ["os-app-page", "os-frame-badge"] {
        assert!(main.contains(&format!("allow-{c}\"")));
        assert!(!app.contains(c), "{c} is not for app windows");
    }
    let src = read("src/commands.rs");
    for name in ["os_app_page", "os_frame_badge"] {
        let body = src.split(&format!("pub async fn {name}(")).nth(1).unwrap().split("#[tauri::command]").next().unwrap();
        // WEB-1B: os_frame_badge is a shell table body now; its check is read there.
        let body = with_shell_body(name, body);
        assert!(body.contains("authorize_shell("), "{name} is for the shell only");
    }
}

#[test]
fn a_paired_servers_page_gets_nothing_of_this_computer() {
    // PAIR-FIX-1. WebView2 gives Tauri's scripts to every frame, a paired server's page in `main` included. What keeps it out:
    // (1) Tauri judges a call by the page's own origin, and only loopback app windows have rights for a remote page.
    for e in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities")).unwrap().flatten() {
        let c: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap();
        if c.get("remote").is_none() {
            continue;
        }
        assert_eq!(c["identifier"], "app-windows", "only app windows have rights for a page with an address");
        assert_eq!(c["remote"]["urls"], serde_json::json!(["http://127.0.0.1:*/*"]));
        for w in c["windows"].as_array().unwrap().iter().filter_map(|w| w.as_str()) {
            assert!(["app-*", "win-*"].contains(&w), "{w} would give a page in the desktop or a sign-in window rights");
        }
    }
    // (2) The desktop and the sign-in windows take the bridge's name out of such pages.
    let guard = battalion_desktop::front::FRAME_GUARD;
    assert!(guard.contains("if (window.self !== window.top) delete window.__TAURI__;"));
    assert!(read("src/front.rs").contains(".initialization_script(FRAME_GUARD)"));
    assert!(read("src/commands.rs").contains(".initialization_script(crate::os_window::NO_BRIDGE)"));
    // (3) Nobody else may frame the desktop's own pages (they are local: they would have every right). Tauri would add script-src
    // and style-src to the policy, which would stop the pages' own code: it must leave the policy alone.
    let conf: serde_json::Value = serde_json::from_str(&read("tauri.conf.json")).unwrap();
    assert_eq!(conf["app"]["security"]["csp"], "frame-ancestors 'self'");
    assert_eq!(conf["app"]["security"]["dangerousDisableAssetCspModification"], true);
    for page in ["main.tsx", "login.ts", "window.tsx", "terminal.tsx"] {
        assert!(read(&format!("ui/src/{page}")).contains("!framedByStranger()"), "{page} draws nothing in a stranger's frame");
    }
    // (4) No channels: the one call Tauri lets past its check hands out waiting channel answers.
    for f in ["src/commands.rs", "src/handlers.rs", "src/native_tauri.rs"] {
        assert!(!read(f).contains("ipc::Channel"), "{f}: a channel's large answers can be fetched by any page in the window");
    }
}

#[test]
fn the_window_has_no_windows_title_bar_and_only_main_may_drive_it() {
    // BOS-27: decorations off on `main`; the shell draws the bar, so main (and only main) may minimize, maximize, drag and resize it.
    // BOS-BG-1: main is built (at start and again after "Run OS in background") by front::build_main, the one builder of it.
    assert!(read("src/front.rs").contains(".decorations(false)"));
    assert!(read("src/main.rs").contains("front::build_main("));
    let main = read("capabilities/main.json");
    let app = read("capabilities/app.json");
    for c in ["minimize", "toggle-maximize", "start-dragging", "start-resize-dragging", "close"] {
        assert!(main.contains(&format!("core:window:allow-{c}\"")), "main needs core:window:allow-{c}");
        assert!(!app.contains(&format!("allow-{c}\"")) || c == "close", "{c} is not for app windows");
    }
}

#[test]
fn the_os_update_commands_are_shell_only_and_never_granted_to_an_app_window() {
    // BOS-30: only the shell window may read, check or run an update of the OS itself.
    let app = read("capabilities/app.json");
    let main = read("capabilities/main.json");
    let src = read("src/commands.rs");
    // UNIFY-7: the bodies are shell table rows now (`battalion-host/src/shell/cmds.rs`): read through to them, and abort joins.
    for (name, perm) in [("os_update_state", "os-update-state"), ("os_update_check", "os-update-check"), ("os_update_install", "os-update-install"), ("os_update_set_channel", "os-update-set-channel"), ("os_update_abort", "os-update-abort")] {
        assert!(main.contains(&format!("allow-{perm}\"")), "main is granted {name}");
        assert!(!app.contains(perm), "{name} is not for app windows");
        let chunk = src.split(&format!("pub async fn {name}(")).nth(1).unwrap().split("#[tauri::command]").next().unwrap();
        let body = with_shell_body(name, chunk);
        assert!(body.contains(&format!("authorize_shell(&ctx.label, \"{name}\")")), "{name} is for the shell only");
        assert!(body.contains(&format!("authorize_os(&ctx.label, &ctx.principal, \"{name}\")")), "{name} checks the caller's rights (UR-5)");
    }
}

#[test]
fn a_release_build_has_no_door_to_another_feed_or_key() {
    // BOS-30: the feed and key overrides exist only behind the `test-update` feature, and the release workflow never names it.
    let src = read("src/osupdate.rs");
    let code: String = src.split("#[cfg(test)]").next().unwrap().lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    for var in ["BATTALION_OS_UPDATE_FEED", "BATTALION_OS_UPDATE_PUBKEY"] {
        let at = code.find(var).expect("the override is there");
        assert!(code[..at].rfind("#[cfg(feature = \"test-update\")]").is_some_and(|f| at - f < 200), "{var} must sit behind the test-update feature");
    }
    let manifest = read("Cargo.toml");
    let default = manifest.lines().find(|l| l.starts_with("default = [")).expect("a default features line");
    for door in ["test-update", "dev"] {
        assert!(!default.contains(&format!("\"{door}\"")), "{door} is not a default feature");
    }
}

#[test]
fn the_window_model_and_its_calls_are_documented() {
    // OS-WINDOW-1 (WM-1): the model is in docs/commands.md. WM-2: the os_win_* calls and the os_win event.
    let docs = std::fs::read_to_string(format!("{}/../../docs/commands.md", env!("CARGO_MANIFEST_DIR"))).unwrap();
    assert!(docs.contains("## Windows (OS-WINDOW-1)"));
    assert!(docs.contains("bos.windows.saveDebounceMs"));
    assert!(docs.contains("`os://win`") && docs.contains("event: \"os_win\""));
}

const WIN_CALLS: &[&str] = &["open", "close", "minimize", "restore", "maximize", "focus", "snap", "set", "list"];

#[test]
fn an_app_window_gets_the_window_calls_for_itself_and_the_shell_serves_frames() {
    // WM-2: os_win_* for an app's own window (app-* and native win-*), the app taken from the label; os_frame_win_* main only.
    let app = read("capabilities/app.json");
    let main = read("capabilities/main.json");
    let src = read("src/commands.rs");
    // UNIFY-1: the bodies are the shell table's (battalion-host/src/shell/win_cmds.rs); the Tauri commands are one-line adapters.
    let bodies = read("../battalion-host/src/shell/win_cmds.rs");
    assert!(app.contains("\"win-*\""), "native windows of an app get the app capability");
    let names: BTreeSet<String> = commands().into_iter().map(|c| c.1).collect();
    for c in WIN_CALLS {
        let (own, frame) = (format!("os_win_{c}"), format!("os_frame_win_{c}"));
        assert!(names.contains(&own) && names.contains(&frame), "{own} and {frame} are commands");
        assert!(app.contains(&format!("allow-os-win-{c}\"")), "app windows are granted {own}");
        assert!(!main.contains(&format!("allow-os-win-{c}\"")), "the shell uses {frame}, not {own}");
        assert!(main.contains(&format!("allow-os-frame-win-{c}\"")) && !app.contains(&format!("os-frame-win-{c}")), "{frame} is main only");
        let adapter = |n: &str| src.split(&format!("pub async fn {n}(")).nth(1).unwrap().split("#[tauri::command]").next().unwrap().to_string();
        let body = |n: &str| bodies.split(&format!("\nfn {n}(")).nth(1).unwrap().split("\nfn ").next().unwrap().to_string();
        assert!(body(&own).contains(&format!("authorize_win_caller(&ctx.label, \"{own}\")")), "{own} speaks for the app of its label");
        let sig = adapter(&own).split(')').next().unwrap().to_string();
        assert!(!sig.contains(" id:"), "{own} must not take an app id");
        assert!(body(&frame).contains(&format!("authorize_shell(&ctx.label, \"{frame}\")")), "{frame} is for the shell only");
    }
    // Every call checks the `window` permission, and there is no cap on the number of windows.
    let rules = read("../battalion-host/src/shell/win_calls.rs");
    assert!(rules.contains("frame_calls::require(app, permissions, cmd)"));
    // REF-PERM-2 (3540ca7) named each permission once in manifest.rs: the rule maps to PERM_WINDOW, which must be "window".
    // WEB-1B: the frame rules moved to battalion-host's shell (src/frame_calls.rs re-exports them).
    assert!(read("../battalion-host/src/shell/frame_calls.rs").contains("win_calls::COMMANDS.contains(&c) => Some(PERM_WINDOW)"));
    assert_eq!(battalion_app_api::manifest::PERM_WINDOW, "window");
    let settings = read("../battalion-host/src/shell/windows.rs").split("pub struct WindowSettings").nth(1).unwrap().split('}').next().unwrap().to_string();
    assert!(!settings.to_lowercase().contains("max"), "bos.windows.max stays unset: no cap");
}

// ---- POPOUT-FIX-2: a command the UI calls is allowed for the window that calls it ----
// build.rs names every os_* command in the app manifest, so Tauri refuses ("Command X not allowed by ACL") any of them a window's
// capability does not grant. os_shell_win_pop_out (and os_shell_win_bounds, os_local_repo_*, os_install_from_folder) shipped
// without a grant on `main`: the float's "Pop out to its own window" and the end of every float move/resize were refused.

/// The permissions a capability file grants (every quoted `allow-...` / `core:...` string).
fn granted(cap: &str) -> BTreeSet<String> {
    read(cap).split('"').filter(|s| s.starts_with("allow-") || s.starts_with("core:")).map(str::to_string).collect()
}

/// `os_foo_bar` -> `allow-os-foo-bar` (Tauri's generated permission for an app-manifest command).
fn perm(cmd: &str) -> String {
    format!("allow-{}", cmd.replace('_', "-"))
}

/// Every `os_*` name a source passes as the FIRST argument of `call(` / `call<T>(` / `invoke(` (a direct Tauri invoke).
fn invoked(src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for opener in ["call(\"", "invoke(\"", ">(\""] {
        for part in src.split(opener).skip(1) {
            let name: String = part.chars().take_while(|c| c.is_ascii_lowercase() || *c == '_').collect();
            if name.starts_with("os_") && part[name.len()..].starts_with('"') {
                out.insert(name);
            }
        }
    }
    out
}

#[test]
fn every_shell_only_command_is_granted_to_main() {
    // A command that only `main` may call (authorize_shell) is useless, and refused by the ACL, without main's grant.
    let main = granted("capabilities/main.json");
    let src = read("src/commands.rs");
    for chunk in src.split("#[tauri::command]").skip(1) {
        let name = chunk.split("fn ").nth(1).unwrap().split('(').next().unwrap();
        if with_shell_body(name, chunk).contains("authorize_shell(") {
            assert!(main.contains(&perm(name)), "{name} is a shell command but capabilities/main.json does not grant {}", perm(name));
        }
    }
}

#[test]
fn every_command_the_shell_ui_calls_is_granted_to_main() {
    // The shell's screens (ui/src, all but the native window host page) run in `main` and call commands through os.ts.
    let main = granted("capabilities/main.json");
    let build = read("build.rs");
    let calls = invoked(&read("ui/src/os.ts"));
    assert!(calls.contains("os_shell_win_pop_out") && calls.contains("os_shell_win_bounds"), "the scan finds os.ts's calls");
    for c in &calls {
        assert!(build.contains(&format!("\"{c}\"")), "os.ts calls {c}, which is not in build.rs COMMANDS");
        assert!(main.contains(&perm(c)), "the shell calls {c} but capabilities/main.json does not grant {}", perm(c));
    }
}

#[test]
fn every_command_and_window_call_of_a_native_window_is_granted_to_win_windows() {
    // The native window host page (label win-*) is covered by app.json and native.json together.
    let (app, native) = (read("capabilities/app.json"), read("capabilities/native.json"));
    assert!(app.contains("\"win-*\"") && native.contains("\"win-*\""));
    let mut win: BTreeSet<String> = granted("capabilities/app.json");
    win.extend(granted("capabilities/native.json"));
    let host = read("ui/src/window.tsx") + &read("ui/src/nativeWindow.ts");
    let calls = invoked(&host);
    assert!(calls.contains("os_app_status"), "the scan finds the host page's calls");
    for c in calls.iter().chain(WIN_CALLS.iter().map(|c| format!("os_win_{c}")).collect::<Vec<_>>().iter()) {
        assert!(win.contains(&perm(c)), "a native window calls {c} but no win-* capability grants {}", perm(c));
    }
    // Its bar drags the window and its edges resize it (decorations are off, so the page starts both).
    for (js, p) in [("startDragging()", "core:window:allow-start-dragging"), ("startResizeDragging(", "core:window:allow-start-resize-dragging")] {
        assert!(host.contains(js), "the native window host page calls {js}");
        assert!(win.contains(p), "a native window calls {js} but no win-* capability grants {p}");
    }
}

// ---- WINDOW-MODEL-1: one window builder ----
// A pop-out window showed another taskbar icon than the OS window: each window was built on its own, some without `.icon()`. Every
// OS window is now built by `os_window::builder`, which sets a defined icon (the app's own, or the OS icon).

#[test]
fn every_os_window_is_built_by_the_one_builder() {
    let dir = format!("{}/src", env!("CARGO_MANIFEST_DIR"));
    let mut seen = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().and_then(|x| x.to_str()) != Some("rs") {
            continue;
        }
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let src = std::fs::read_to_string(&p).unwrap();
        let n = src.matches("WebviewWindowBuilder::new(").count();
        if name == "os_window.rs" {
            assert_eq!(n, 1, "os_window.rs builds every window, once");
            assert!(src.contains(".icon("), "the one builder sets the window icon");
            seen += 1;
        } else {
            assert_eq!(n, 0, "src/{name} builds a window itself; use os_window::builder (it gives the window its icon)");
        }
    }
    assert_eq!(seen, 1, "src/os_window.rs exists");
    for f in ["src/front.rs", "src/host.rs", "src/commands.rs", "src/native_tauri.rs"] {
        assert!(read(f).contains("os_window::builder("), "{f} builds its windows with os_window::builder");
    }
}

/// FAR-LOCK-1: while the session is locked no window but the sign-in comes into view: the one builder asks the cover, and so does
/// every place that shows a window that is there.
#[test]
fn every_place_that_shows_a_window_asks_the_cover() {
    assert!(read("src/os_window.rs").contains("cover::want(label) { b.visible(false)"), "a window made while locked is made hidden");
    let mut shows = 0;
    for f in ["front", "host", "commands", "native_tauri", "terminal_win", "instance", "boot", "main"] {
        let src = read(&format!("src/{f}.rs")).replace("\r\n", "\n");
        for body in src.split("\nfn ").flat_map(|s| s.split("\npub")).flat_map(|s| s.split("\n    fn ")) {
            // A dialog's own `show()` is not a window's.
            if !body.lines().any(|l| l.contains(".show()") && !l.contains("rfd::") && !l.trim_start().starts_with("//")) {
                continue;
            }
            shows += 1;
            let name = body.lines().next().unwrap_or_default();
            // The sign-in itself, and a command that is refused while locked (`authorize_shell`).
            let may = name.contains("open_login_window") || (name.contains("os_open_app_window") && body.contains("authorize_shell("));
            assert!(may || body.contains("cover::"), "src/{f}.rs '{name}' shows a window without asking cover::want");
        }
    }
    assert!(shows >= 6, "the places are still found: {shows}");
}

/// LOCK-PERSON-1: a window speaks for the person it was made for. A command here learns who calls from `present` (or `shell_call`),
/// which reads the person from the window's label and refuses one who is away, never from who is signed in now; and what concerns one
/// person is told to their windows only (`ShellApi::emit_user`), never to every window.
#[test]
fn every_command_asks_whose_window_calls_and_a_persons_event_goes_to_their_windows() {
    let src = read("src/commands.rs");
    for chunk in src.split("#[tauri::command]").skip(1) {
        let body = chunk.split("\n}").next().unwrap();
        let name = body.split("fn ").nth(1).unwrap().split('(').next().unwrap();
        assert!(name == "os_login_done" || body.contains("shell_call(&window") || body.contains(&format!("present(&window, \"{name}\")")), "{name} does not ask whose window calls");
        assert!(!body.contains("host.principal()") && !body.contains("host.user_paths()"), "{name} acts as whoever is signed in, not as its window's person");
    }
    for f in ["src/commands.rs", "src/host.rs", "src/terminal_win.rs", "src/native_tauri.rs"] {
        for e in ["APP_OPEN", "APP_WAKE", "APP_WINDOW_CLOSED", "FRAME_LOGIN_URL", "FRAME_LOGIN_CLOSED", "FRAME_NOTIFY_CLICK", "KEYSTORE_REQUEST", "OS_NOTICE"] {
            assert!(!read(f).contains(&format!(".emit(crate::events::{e},")) && !read(f).contains(&format!(".emit(events::{e},")), "{f} tells every person's windows {e}");
        }
    }
    let main: serde_json::Value = serde_json::from_str(&read("capabilities/main.json")).unwrap();
    assert_eq!(main["windows"], serde_json::json!(["main", "main:*"]), "each person's desktop window has the desktop's rights, no other window");
}

/// SIGNIN-COVER-1: the sign-in window is made out of view, its handle is marked, and only then it is shown; showing goes by what Windows
/// says, not by the window layer's own flag. The tray and a second start bring it up before they touch the desktop window.
#[test]
fn the_sign_in_is_marked_before_it_is_in_view() {
    let part = |f: &str, from: &str, to: &str| {
        let src = read(&format!("src/{f}.rs")).replace("\r\n", "\n");
        let i = src.find(from).unwrap_or_else(|| panic!("src/{f}.rs has '{from}'"));
        src[i..].split(to).next().unwrap().to_string()
    };
    let open = part("commands", "pub fn open_login_window", "\n}\n");
    let at = |what: &str| open.find(what).unwrap_or_else(|| panic!("open_login_window has '{what}'"));
    let build = at(".build()");
    assert!(at(".visible(false)") < build, "made out of view");
    let mark = open.rfind("cover::mark_sign_in(").expect("marked");
    let show = open.rfind("cover::show_for_certain(").expect("shown for certain");
    assert!(build < mark && mark < show, "marked after it is made and before it is shown");
    for f in ["pub fn bring_main_to_front<", "pub fn bring_main_to_front_then<"] {
        let b = part("front", f, "\n}\n");
        assert!(b.find("front_sign_in_if_locked()").expect(f) < b.find("ensure_main(").unwrap(), "{f}: the sign-in does not wait for the desktop window");
    }
}

/// REVIEW-NEXT-1 A7, A8: the cover never waits for another program's window, and one sign-in window is made at a time.
#[test]
fn the_cover_waits_for_no_other_program_and_makes_one_sign_in() {
    let cover = read("src/cover.rs").replace("\r\n", "\n");
    let strays = &cover[cover.find("    mod strays {").expect("mod strays")..];
    assert!(strays.contains("ShowWindowAsync(") && !strays.contains("ShowWindow("), "ShowWindow waits for the window's own program; one that hangs would hold the unlock");
    let commands = read("src/commands.rs").replace("\r\n", "\n");
    let open = commands[commands.find("pub fn open_login_window").unwrap()..].split("\n}\n").next().unwrap();
    assert!(open.find("cover::one_sign_in(").expect("one at a time") < open.find("get_webview_window(").unwrap(), "asked before it looks whether there is one");
}

#[test]
fn the_android_shell_window_is_built_by_the_one_builder_too() {
    // WINDOW-MODEL-2: the phone's one window (`main`) used to call WebviewWindowBuilder::new itself, outside the guard above.
    let dir = format!("{}/../battalion-android/src", env!("CARGO_MANIFEST_DIR"));
    let mut files = 0;
    let mut builder_calls = 0;
    for e in std::fs::read_dir(&dir).expect("crates/battalion-android/src") {
        let p = e.unwrap().path();
        if p.extension().and_then(|x| x.to_str()) != Some("rs") {
            continue;
        }
        files += 1;
        let src = std::fs::read_to_string(&p).unwrap();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        assert_eq!(src.matches("WebviewWindowBuilder::new(").count(), 0, "battalion-android/src/{name} builds a window itself; use battalion_desktop::os_window::builder");
        assert!(!src.contains("WebviewWindowBuilder"), "battalion-android/src/{name} names WebviewWindowBuilder; windows come from os_window::builder");
        builder_calls += src.matches("os_window::builder(").count();
    }
    assert!(files > 0, "the scan finds the android sources");
    assert_eq!(builder_calls, 1, "the phone builds its one window (main) with os_window::builder");
    // Phone behaviour unchanged: the builder sets the icon only on the desktop.
    let b = read("src/os_window.rs");
    let at = b.find("let b = match icon(").expect("the builder sets the icon");
    assert!(b[..at].trim_end().ends_with("#[cfg(desktop)]") && b.contains("#[cfg(not(desktop))]"), "the icon stays a desktop-only call");
}

#[test]
fn every_frame_call_of_a_native_window_is_a_shell_frame_call_and_granted_to_win_windows() {
    // WINDOW-MODEL-2: a native window's frame reaches the same os_frame_* commands as the shell's frames (os.ts), and the host lets
    // a win-* label make them for its own app only (access::authorize_frame).
    let native = granted("capabilities/native.json");
    let shell = invoked(&read("ui/src/os.ts"));
    let page = read("ui/src/nativeWindow.ts");
    let list = page.split("NATIVE_FRAME_CALLS = [").nth(1).and_then(|r| r.split(']').next()).expect("nativeWindow.ts lists NATIVE_FRAME_CALLS");
    let calls: Vec<&str> = list.split('"').filter(|s| s.starts_with("os_frame_")).collect();
    assert!(calls.contains(&"os_frame_fs") && calls.contains(&"os_frame_store"), "the list names the file and store calls");
    let cmds = read("src/commands.rs");
    let shell_cmds = read("../battalion-host/src/shell/cmds.rs");
    for c in &calls {
        assert!(shell.contains(*c), "{c} is not a call the shell makes in os.ts (a native window must reuse the same API)");
        assert!(native.contains(&perm(c)), "a native window calls {c} but capabilities/native.json does not grant {}", perm(c));
        // WEB-1: a frame call moved into the shell table checks the same rule there, the label from its `ShellCtx`.
        let in_shell = shell_cmds.contains(&format!("authorize_frame(&ctx.label, \"{c}\", &id)"));
        assert!(cmds.contains(&format!("authorize_frame(&me.label, \"{c}\", &id)")) || in_shell, "{c} must accept a native window of its own app (access::authorize_frame)");
    }
}

#[test]
fn the_armory_calls_need_armory_manage_and_repair_is_shell_only() {
    // BOS-ARMORY-APP-1: an app's page reaches the engine only through os_frame_armory, which checks the frame's app holds
    // armory.manage (installed signed by the OS key) before anything runs; Repair is the shell's alone. Neither is granted to
    // an app window, and only the native windows' host page (an app's pop-out) gets os_frame_armory beside main.
    let src = read("src/commands.rs");
    let body = src.split("pub async fn os_frame_armory(").nth(1).unwrap().split("#[tauri::command]").next().unwrap();
    // WEB-1B: os_frame_armory and os_armory_repair are shell table bodies now; their checks are read there.
    let body = &with_shell_body("os_frame_armory", body);
    let gate = body.find("authorize_frame(").expect("checks the calling window");
    let holds = body.find("holds_privileged(").expect("checks the permission and the key");
    let run = body.find("armory_call(").expect("then runs the call");
    assert!(gate < holds && holds < run && body.contains("armory_calls::require("), "window, then holder, then the call");
    let repair = &with_shell_body("os_armory_repair", src.split("pub async fn os_armory_repair(").nth(1).unwrap().split("#[tauri::command]").next().unwrap());
    assert!(repair.contains("authorize_shell("), "Repair is for the shell only");
    let (app, main, native) = (read("capabilities/app.json"), read("capabilities/main.json"), read("capabilities/native.json"));
    for c in ["os-frame-armory", "os-armory-repair"] {
        assert!(main.contains(&format!("allow-{c}\"")), "main is granted {c}");
        assert!(!app.contains(c), "{c} is not for app windows");
    }
    assert!(native.contains("allow-os-frame-armory\"") && !native.contains("os-armory-repair"));
}

#[test]
fn a_terminal_window_gets_its_own_session_calls_and_nothing_wider() {
    // BOS-TERM-1: a `term-<id>` window (bundled terminal.html) reaches its own session only (the id is the label's) and drives its
    // own window bar; it is granted no os_* command of the shell or an app. Opening one from Settings is main's.
    let term = granted("capabilities/terminal.json");
    assert!(read("capabilities/terminal.json").contains("\"term-*\""));
    let page = read("ui/src/terminal.tsx");
    let calls = invoked(&page);
    assert!(calls.contains("os_term_attach"), "the scan finds the terminal page's calls");
    for c in &calls {
        assert!(term.contains(&perm(c)), "the terminal page calls {c} but capabilities/terminal.json does not grant {}", perm(c));
    }
    for p in &term {
        assert!(p.starts_with("allow-os-term-") || p.starts_with("core:window:") || p.starts_with("core:event:"), "terminal windows are granted {p}");
    }
    let src = read("src/commands.rs");
    for name in ["os_term_attach", "os_term_write", "os_term_resize"] {
        let body = src.split(&format!("pub async fn {name}(")).nth(1).unwrap().split("#[tauri::command]").next().unwrap();
        assert!(body.contains("authorize_terminal("), "{name} is a terminal window's own call");
        let sig = body.split(')').next().unwrap();
        assert!(!sig.contains("id:"), "{name} takes no session id: the window's label names it");
    }
    for cap in ["capabilities/app.json", "capabilities/main.json", "capabilities/native.json"] {
        assert!(!read(cap).contains("allow-os-term-"), "{cap} grants a terminal window's call");
    }
    assert!(read("capabilities/main.json").contains("\"allow-os-terminal-open\""));
}

#[test]
fn the_os_carries_no_app_engine() {
    // SVC-APP-1 (it replaces CM-A7's `os_frame_services` gate test): the OS core is abstract. The Services app and its engine are
    // an app's own (its process part, in its own repository); the OS links no Services or Docker crate and serves no Services or
    // phone-relay call. An app that needs native code ships it as its process part (docs/app-abi.md).
    // SVC-APP-2: the generic tools stay in core (owner rule #1): the keystore and the SSH transport are OS capabilities any app may
    // ask for (`keystore.*`, `ssh.*`), and the OS keystore's own sheet is the shell's (`os_keystore_*`, main only). They name no app.
    let cargo = read("Cargo.toml");
    for dep in ["battalion-services", "battalion-docker", "bos-cloud-manager", "bos-backup", "services-engine"] {
        assert!(!cargo.contains(dep), "the OS links {dep}");
    }
    let ws = read("../../Cargo.toml");
    for gone in ["services", "docker", "cloud-manager"] {
        assert!(!ws.lines().filter(|l| l.contains("crates/")).any(|l| l.contains(gone)), "the workspace builds a {gone} crate again");
    }
    let (src, build, main) = (read("src/commands.rs"), read("build.rs"), read("src/main.rs"));
    let caps = [read("capabilities/app.json"), read("capabilities/main.json"), read("capabilities/native.json")].concat();
    for gone in ["os_frame_services", "os_services_", "os_pc_services"] {
        assert!(!src.contains(gone) && !build.contains(gone) && !main.contains(gone), "{gone} is back in the OS");
        assert!(!caps.contains(&gone.replace('_', "-")), "{gone} is granted to a window");
    }
    for c in ["os-keystore-status", "os-keystore-create", "os-keystore-unlock", "os-keystore-lock", "os-keystore-settings"] {
        assert!(read("capabilities/main.json").contains(&format!("allow-{c}\"")), "the shell is granted {c}");
        assert!(!read("capabilities/app.json").contains(c) && !read("capabilities/native.json").contains(c), "{c} is never an app window's: the passphrase is the OS's");
    }
    // The generic tools name no app, engine or catalog.
    let generic = [
        "../battalion-keystore/src/lib.rs",
        "../battalion-keystore/src/vault.rs",
        "../battalion-keystore/src/latch.rs",
        "../battalion-ssh/src/lib.rs",
        "../battalion-ssh/src/client.rs",
        "../battalion-ssh/src/pool.rs",
        "../battalion-ssh/src/known_hosts.rs",
        "../battalion-ssh/src/signer.rs",
        "../battalion-host/src/keyvault.rs",
        "../battalion-host/src/caps.rs",
        "src/ssh_caps.rs",
        "src/session_lock.rs",
    ];
    for f in generic {
        let t = read(f).to_ascii_lowercase();
        for word in ["services", "docker", "catalog", "droplet", "cloud manager"] {
            assert!(!t.contains(word), "{f} names '{word}': a core tool must not know an app");
        }
    }
}

#[test]
fn an_app_notice_shows_inside_the_os_never_as_a_host_toast() {
    // OS-NOTIFY-1 ("It is an OS"): os_notify on the desktop is drawn by the shell (os://os-notice to the main window only);
    // the host never opens a Windows toast for an app. A click comes back as os_notice_click, the shell's only.
    let src = read("src/commands.rs");
    let notify = src.split("pub async fn os_frame_notify(").nth(1).unwrap().split("#[tauri::command]").next().unwrap();
    // WEB-1B: os_frame_notify is a shell table body now: it tells the main window through the shell's event (forwarded as the
    // same `emit_to("main", ..)` by the desktop's listener, shell_events.rs).
    let notify = &with_shell_body("os_frame_notify", notify);
    assert!(!notify.contains("toast::"), "os_frame_notify must not open a host OS toast");
    assert!(notify.contains("emit_user_to(ctx.principal.uid.as_str(), \"main\", super::events::OS_NOTICE"), "os_frame_notify must tell the caller's own shell (main) only");
    let click = src.split("pub async fn os_notice_click(").nth(1).unwrap().split("#[tauri::command]").next().unwrap();
    assert!(click.contains("authorize_shell("), "os_notice_click is the shell's only");
    assert!(click.contains("FRAME_NOTIFY_CLICK") && click.contains("APP_OPEN"), "a click opens the app and tells its frame");
    let main = read("capabilities/main.json");
    let app = read("capabilities/app.json");
    let native = read("capabilities/native.json");
    assert!(main.contains("\"allow-os-notice-click\""));
    assert!(!app.contains("os-notice-click") && !native.contains("os-notice-click"), "an app window cannot fake a notice click");
}

#[test]
fn no_host_toast_api_anywhere() {
    // OS-NOTIFY-2: the OS's own "recovered" notice is an in-OS one too, so no host code (any crate's sources or manifest) may
    // name a host toast API, through WinRT, a Tauri notification crate, another crate or the tray icon's balloon.
    const BANNED: &[&str] = &["ToastNotification", "UI_Notifications", "toast::", "tauri-plugin-notification", "tauri_plugin_notification", "notify-rust", "notify_rust", "winrt-notification", "winrt_notification", "tauri-winrt", "NIF_INFO"];
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if p.is_dir() {
                if !["target", "node_modules", "gen", "tests", "ui", "dist"].contains(&name.as_str()) {
                    walk(&p, out);
                }
            } else if name.ends_with(".rs") || name == "Cargo.toml" {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".."), &mut files);
    assert!(files.iter().any(|f| f.ends_with("src/main.rs")), "the walk found no sources");
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for api in BANNED {
            assert!(!text.contains(api), "{} names '{api}': notices show inside BattalionOS, never as a host OS toast", f.display());
        }
    }
    let src = read("src/commands.rs");
    let take = with_shell_body("os_take_os_notices", src.split("pub async fn os_take_os_notices(").nth(1).unwrap().split("#[tauri::command]").next().unwrap());
    assert!(take.contains("authorize_shell("), "os_take_os_notices is the shell's only");
    assert!(read("capabilities/main.json").contains("\"allow-os-take-os-notices\""));
    assert!(!read("capabilities/app.json").contains("os-take-os-notices") && !read("capabilities/native.json").contains("os-take-os-notices"));
}
