// SPDX-License-Identifier: MPL-2.0
//! OS-APPROVE-REMOTE-1: approvals reach every paired device. Every PC prompt that asks the person goes through the one
//! approval service in commands.rs (`approval_offered`, `approval_answered_here`, `remote_answers`), so a new kind of prompt
//! reaches the paired phone with no per-app or per-kind work. These tests read the sources as text (no GUI feature) and fail
//! when a prompt or an answer bypasses the service. battalion-host's `InboxEvent::approval_request` names every inbox event
//! (no wildcard), so a new inbox event kind does not compile until its author says whether it is an approval.

fn read(p: &str) -> String {
    std::fs::read_to_string(format!("{}/{p}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// WEB-1B: the event names live in battalion-host's shell (`src/events.rs` re-exports them).
const EVENTS: &str = "../battalion-host/src/shell/events.rs";

/// WEB-1B: every source that may show a prompt or answer one: the desktop's commands and battalion-host's shell (the moved
/// command bodies and their helpers). Each is checked on its own (a helper and its callers are in the same file).
fn sources() -> Vec<(String, String)> {
    let mut out = vec![("src/commands.rs".to_string(), read("src/commands.rs"))];
    let dir = format!("{}/../battalion-host/src/shell", env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "rs")).collect();
    files.sort();
    for f in files {
        out.push((format!("battalion-host/src/shell/{}", f.file_name().unwrap().to_string_lossy()), std::fs::read_to_string(&f).unwrap()));
    }
    out
}

/// WEB-1B: the shell table's body of command `name` (`battalion-host/src/shell/cmds.rs`), for a Tauri command that is a
/// one-line adapter over it (`shell_call(&window, &host, "<name>", ..)`).
fn shell_body(name: &str) -> String {
    let cmds = read("../battalion-host/src/shell/cmds.rs");
    body_of(&cmds, name).to_string()
}

/// The body of `fn name` in `src` (from its signature to its closing brace). WEB-1B: a method of an `impl` (one level in, as
/// battalion-host's `impl ShellApi`) ends at the brace of its own indentation.
fn body_of<'a>(src: &'a str, name: &str) -> &'a str {
    let start = [format!("pub async fn {name}("), format!("async fn {name}("), format!("pub(crate) fn {name}("), format!("pub fn {name}("), format!("fn {name}(")]
        .iter()
        .find_map(|sig| src.find(sig.as_str()))
        .unwrap_or_else(|| panic!("no fn {name}"));
    let indent = &src[src[..start].rfind('\n').map_or(0, |i| i + 1)..start];
    let indent = &indent[..indent.len() - indent.trim_start().len()];
    let rest = &src[start..];
    let close = format!("\n{indent}}}\n");
    let end = rest[1..].find(&close).map(|i| i + close.len()).unwrap_or(rest.len());
    &rest[..end]
}

/// Prompt events (`events.rs` constants ending in `_REQUEST`) that ask the person: each must be offered to the phones wherever
/// it is shown (checked at every emit site below).
const ROUTED: &[&str] = &["PERSONAL_REQUEST", "ACTION_REQUEST", "NET_ORIGIN_REQUEST"];

/// `_REQUEST` events that are not approvals, each with the reason.
const NOT_APPROVALS: &[(&str, &str)] = &[
    ("OPEN_REQUEST", "opens an app the dev tool named; it asks the person nothing"),
    ("KEYSTORE_REQUEST", "asks for the keystore passphrase: a phone's Allow cannot carry a secret, and the passphrase never leaves the PC"),
    ("ASK_REQUEST", "OS-ASK-QUEUE-5: the OS's own ask queue; it can carry a hidden value that must never leave this PC, so a phone's Allow is not offered it (a phone door is a later, separately designed step)"),
    ("SIGNING_REQUEST", "KEYS-UI-1: allowing a signature needs the keystore passphrase on this PC, which a phone's Allow cannot carry"),
];

/// `_REQUEST` events whose request battalion-host's pcrepo offers to the phones itself, through the same seam
/// (`Shared::offer_approval`, behind `PcRepo::offer_approval`), before the event reaches the shell: (event, the host source that
/// must call it, the reason).
const OFFERED_BY_HOST: &[(&str, &str, &str)] = &[(
    "COLLECTION_REQUEST",
    "../battalion-host/src/armory/pcrepo/collections.rs",
    "COLL-SYNC-4: a phone's `POST /v1/collections/request` is a `collection.sync` approval; pcrepo offers it to every phone when it arrives, the desktop window only shows it",
)];

/// The name of the function whose body holds byte offset `at` (the last `fn name(` that starts a line before it).
fn enclosing_fn(src: &str, at: usize) -> String {
    let head = &src[..at];
    let mut best: Option<(usize, String)> = None;
    for (i, line) in head.lines().scan(0usize, |pos, l| { let p = *pos; *pos += l.len() + 1; Some((p, l)) }) {
        // WEB-1B: a top-level fn, or a method one level into an `impl` (battalion-host's `impl ShellApi`).
        let top = line.strip_prefix("    ").unwrap_or(line);
        let t = top.trim_start_matches("pub(crate) ").trim_start_matches("pub ").trim_start_matches("async ");
        if top.starts_with(|c: char| !c.is_whitespace()) {
            if let Some(rest) = t.strip_prefix("fn ") {
                best = Some((i, rest.split(['(', '<']).next().unwrap().to_string()));
            }
        }
    }
    best.map(|b| b.1).unwrap_or_default()
}

fn offers(body: &str) -> bool {
    body.contains("approval_offered(") || body.contains("offer_approval(")
}

/// A function that shows a prompt passes when it offers it itself, when it is the answer path (it re-reads a prompt list after
/// a phone answered), or when it is a helper and every function that calls it offers first.
fn shows_safely(src: &str, f: &str, depth: usize) -> Result<(), String> {
    let body = body_of(src, f);
    if offers(body) || body.contains("apply_remote_answers_with(") {
        return Ok(());
    }
    if depth > 3 {
        return Err(format!("{f}: no caller chain offers it"));
    }
    let call = format!("{f}(");
    // Every call site, never the definition (`fn name(`) nor a longer name ending in it (`other_name(`).
    let callers: Vec<String> = src
        .match_indices(&call)
        .filter(|(i, _)| !src[..*i].ends_with("fn ") && !src[..*i].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
        .map(|(i, _)| enclosing_fn(src, i))
        .filter(|c| !c.is_empty() && c != f)
        .collect();
    if callers.is_empty() {
        return Err(format!("{f} shows the prompt and nothing offers it to the phones"));
    }
    for c in callers {
        shows_safely(src, &c, depth + 1).map_err(|e| format!("{f} <- {e}"))?;
    }
    Ok(())
}

#[test]
fn every_prompt_event_is_offered_to_the_phones_or_says_why_not() {
    let events = read(EVENTS);
    let sources = sources();
    let mut checked = 0;
    for line in events.lines() {
        let Some(rest) = line.trim().strip_prefix("pub const ") else { continue };
        let name = rest.split(':').next().unwrap().trim();
        if !name.ends_with("_REQUEST") {
            continue;
        }
        if let Some((_, why)) = NOT_APPROVALS.iter().find(|(n, _)| *n == name) {
            assert!(!why.is_empty());
            continue;
        }
        if let Some((_, src, why)) = OFFERED_BY_HOST.iter().find(|(n, _, _)| *n == name) {
            assert!(!why.is_empty());
            assert!(read(src).contains("self.offer_approval("), "{src} no longer offers {name} through offer_approval; route it through the approval service");
            continue;
        }
        assert!(ROUTED.contains(&name), "events.rs {name} looks like a prompt the person answers. Route it through approval_offered (commands.rs, OS-APPROVE-REMOTE-1) so paired phones get it, and add it to ROUTED here; or add it to NOT_APPROVALS with the reason it is not an approval.");
        let needle = format!("events::{name}");
        let mut shown = 0;
        for (file, src) in &sources {
            for (at, _) in src.match_indices(&needle) {
                let f = enclosing_fn(src, at);
                if let Err(e) = shows_safely(src, &f, 0) {
                    panic!("{name} is shown in {file} without being offered to the paired phones (approval_offered, OS-APPROVE-REMOTE-1): {e}");
                }
                shown += 1;
            }
        }
        assert!(shown > 0, "neither commands.rs nor battalion-host's shell shows {name} any more; update ROUTED");
        checked += shown;
    }
    assert!(checked >= 4, "the guard checked {checked} emit sites; it reads commands.rs wrongly");
}

/// NEXT-BASE-1: two people's desktops may be alive at once (LOCK-PERSON-1), so what a person is asked, and its answer, names its person
/// (`emit_user`). A plain Tauri `emit` reaches every window, the one of who is away too.
#[test]
fn what_a_person_is_asked_is_told_to_that_person_only() {
    let mut told = 0;
    for file in ["src/commands.rs", "src/main.rs"] {
        for l in read(file).lines().filter(|l| l.contains("emit")) {
            let Some(name) = l.split("events::").nth(1).and_then(|r| r.split(|c: char| !(c.is_ascii_uppercase() || c == '_')).next()) else { continue };
            if name.ends_with("_REQUEST") || name.ends_with("_ANSWERED") {
                assert!(l.contains(".emit_user("), "{file}: {name} reaches every person's windows: {}", l.trim());
                told += 1;
            }
        }
    }
    assert!(told >= 7, "the guard found {told} places; it reads the sources wrongly");
    for f in ["process_inbox", "handle_action_event"] {
        assert!(!body_of(&read("src/commands.rs"), f).contains(".bring_to_front()"), "{f}: bring_to_front_for(uid)");
    }
}

/// The guard itself catches a prompt that skips the service.
#[test]
fn the_guard_catches_a_prompt_that_skips_the_service() {
    let bad = "fn show_x(app: &AppHandle) {
    let _ = app.emit(crate::events::ACTION_REQUEST, ());
}

async fn caller(host: &Host) {
    show_x(app);
}
";
    assert!(shows_safely(bad, "show_x", 0).is_err());
    let good = "fn show_x(app: &AppHandle) {
    let _ = app.emit(crate::events::ACTION_REQUEST, ());
}

async fn caller(host: &Host) {
    approval_offered(host, None).await;
    show_x(app);
}
";
    assert!(shows_safely(good, "show_x", 0).is_ok());
}

/// Every command that answers a PC prompt tells the service (the phones' requests close live, the PC is audited). The phone's
/// own answer command is the other side of the same path.
#[test]
fn every_answer_command_goes_through_the_service() {
    let commands = read("src/commands.rs");
    let lines: Vec<&str> = commands.lines().collect();
    let mut seen = 0;
    for (i, l) in lines.iter().enumerate() {
        if l.trim() != "#[tauri::command]" {
            continue;
        }
        let sig = lines[i + 1].trim();
        let name = sig.trim_start_matches("pub ").trim_start_matches("async ").trim_start_matches("fn ").split('(').next().unwrap();
        if !name.ends_with("_answer") || name == "os_pc_approval_answer" {
            continue;
        }
        seen += 1;
        // WEB-1B: an answer command moved into the shell table is a one-line adapter here; its body there must tell the service.
        let mut body = body_of(&commands, name).to_string();
        if body.contains(&format!("shell_call(&window, &host, \"{name}\"")) {
            body = shell_body(name);
        }
        assert!(body.contains("approval_answered_here("), "{name} answers a prompt but does not call approval_answered_here: the phones would keep showing it (OS-APPROVE-REMOTE-1)");
    }
    assert!(seen >= 3, "the guard found {seen} answer commands; it reads commands.rs wrongly");
}

/// The phones' answers are acted on for every kind in one place.
#[test]
fn remote_answers_handle_every_kind() {
    let commands = read("src/commands.rs");
    let body = body_of(&commands, "remote_answers");
    for needle in ["apply_remote_answers_with(", "Gate::Installs", "KIND_ACTION", "KIND_GRANT"] {
        assert!(body.contains(needle), "remote_answers lost {needle}");
    }
    let inbox = body_of(&commands, "process_inbox");
    assert!(inbox.contains("remote_answers(app, host)"), "process_inbox no longer drains the phones' answers");
    assert!(inbox.contains("ev.approval_request("), "process_inbox no longer offers every approval event generically");
}

/// Shell UI files that draw an Allow / Decline. Each is a prompt of a routed kind (or the phone's own sheet). A new file that
/// draws one is a prompt that bypasses the service: route it, then list it here.
const DECLINE_UI: &[&str] = &[
    "ActionPrompt.tsx",
    "ActionPrompt.phone.tsx",
    "actions.ts",
    "App.tsx",
    // OS-ASK-QUEUE-5: the OS ask window (see ASK_REQUEST above): it can carry a hidden value, which never goes to a phone.
    "AskWindow.tsx",
    "CollectionPrompt.tsx",
    "NetOriginSheet.tsx",
    "os.ts",
    "PcApprovalSheet.tsx",
    "PersonalPrompt.tsx",
    "remoteApprove.ts",
    // KEYS-UI-1: a signature needs the keystore passphrase typed on this PC (see SIGNING_REQUEST above).
    "SigningKeysSettings.tsx",
];

#[test]
fn no_new_ui_draws_its_own_allow_decline() {
    let dir = format!("{}/ui/src", env!("CARGO_MANIFEST_DIR"));
    let mut stack = vec![std::path::PathBuf::from(&dir)];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if !(name.ends_with(".ts") || name.ends_with(".tsx")) {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            let draws = text.contains(">Decline<") || text.lines().any(|l| l.trim() == "Decline") || text.contains("Don't allow") || text.contains("Don&apos;t allow");
            if draws {
                assert!(DECLINE_UI.contains(&name.as_str()), "ui/src/{name} draws its own Allow / Decline. Every approval goes through the one service so paired phones get it (OS-APPROVE-REMOTE-1): route its prompt through approval_offered, then add the file to DECLINE_UI.");
            }
        }
    }
}
