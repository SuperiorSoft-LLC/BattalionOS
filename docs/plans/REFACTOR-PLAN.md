# DUP-AUDIT-1: duplicated code paths in BattalionOS, and the refactor plan

Ticket e3bcc85f. Owner (verbatim): "Yeah theyve been taking lazy paths to do this" / "It all needs to be refactored".

Status: plan only. This document changes no behaviour. Audited on `battalion-os` 7eec7bb (2026-11-29). Line numbers are for
that commit. Where this page and the code disagree later, the code wins.

**Out of scope: windows.** Native window creation (`main.rs:188`, `commands.rs:745`, `host.rs:225`, `native_tauri.rs:94`), app
views vs floats, and the taskbar entry derivation (`taskItems` / `barItems`, `store.ts`, `Taskbar.tsx`, `slots.ts`) belong to
WINDOW-MODEL-1 (ticket 4c56ce10, [WINDOW-MODEL-PLAN.md](WINDOW-MODEL-PLAN.md)). This plan does not touch them. The one place
where this plan meets that code (D10: reopening an app's window after an update) only calls the existing `updated()` helper.

## How to read this

Each finding gives the job, every copy (file:line), how the copies differ, the one shared design, the risk, and a list of small
tickets. The findings are ranked by the risk of a bug the user can see. Some are not reproduced yet. They are marked
**code-read**: the behaviour difference is plain in the code, but no test or run shows it yet. Under the owner's
reproduce-first rule, the first ticket of every such finding is a failing test on the dev head. If that test passes (no bug),
the finding drops to a pure clean-up and the rest of its tickets wait.

Rules for every ticket below:

- **Additive.** Add the shared piece and move one caller at a time. No feature, setting, call or answer field is removed.
- **Same behaviour unless the ticket says otherwise.** Where the copies differ, the ticket keeps each caller's current
  behaviour behind a parameter. A ticket that changes behaviour says so in its title (marked **DECIDE**) and needs the owner's
  go.
- **Green before and after.** Each ticket lists the tests that must stay green. It adds one test for the shared piece.
- **Scoped tests.** Run `cargo test -p <crate> --test <file>` or `pnpm vitest run <file>`, not the whole suite.

Paths are relative to `crates/` unless they start with `packages/`, `tools/` or `scripts/`.

## Summary (ranked)

| # | Duplication | Copies | User-visible risk |
|---|---|---|---|
| D2 | Updating an app from a folder vs from the catalog | `folder.rs:329-393` vs `update.rs:71-145` | **High.** A folder update of a running app skips the ready wait, can downgrade, and accepts a new key |
| D10 | What the shell does after an install or update | `commands.rs:882,935,1654,1744` | **High.** A folder update leaves the app's open window on the old version |
| F1 | Path rules: the OS (`battalion-fs`) vs app-api's `local` backend | `battalion-fs/src/lib.rs:236-275` vs `packages/app-api/src/local.ts:50-57` | **High.** `..` is `leaves_root` under `pnpm dev` but `bad_path` under the OS, and `a\b`, `a//b` and `CON` pass locally only. An app tested locally fails under the OS. The two app-api tests contradict each other |
| D9 | Removing an app: Armory vs dev uninstall | `commands.rs:1035-1052`, `remove.rs:70-89`, `personal.rs:280-285` | **High** (code-read). A removed personal app leaves `personal.json`, so its folder stays |
| P1 | Starting app code: the worker vs the install `init` | `process.rs:66-98` + `supervisor.rs:439-453` vs `install.rs:205-240` | **High** (code-read). `init` runs with no job (a timeout kills only the child, so grandchildren live on), the OS's own `BATTALION_*` variables leak into it, and its log never rotates |
| D3 | Same-version folder reinstall: a third swap path | `folder.rs:340-369` | **High** (code-read). A crash mid-copy leaves a half-copied live version that recovery reports as "undone" |
| S2 | First run writes `os.json` over a corrupt one | `firstrun.rs:212-221` | Medium (code-read). A corrupt `os.json` is read as `{}` and replaced by `{armory:{sources}}`, so the person's other settings are lost |
| D4 | Checking a picked package: folder vs personal | `folder.rs:206-247` vs `personal.rs:361-400` | Medium. A personal package with a signature but no key is accepted. A folder one is refused |
| N1 | Phone vs desktop `os_notify` checks | `frame_calls.rs:135-141` vs `frame_calls.rs:162-175` | Medium. On a phone, `body`, `tag` and `route` are dropped, and there is no rate limit |
| F2 | The file-service client, twice: host (Rust) vs browser (TS) | `roots.rs:92-229` vs `packages/app-api/src/remote.ts:41-169` | Medium. Different URL policy, token scrubbing and error codes (`os_fs_cancel` with no job: `bad_args` vs `not_found`) |
| E1 | The error contract between Rust and TS: hand tables and English text | `errors.ts:62-87`, `roots.rs:40-43`, `fs-service/src/lib.rs:177-189`, `commands.rs:332,396,452,678` | Medium. Rewording a Rust message breaks `PermissionError`. Some refusals carry no `[code]` |
| M1 | The permission list, hand-copied: the code vs the published schema | `manifest.rs:200` (9) vs `schemas/app.schema.json:50` (5) | Medium. A valid manifest with `files.read`, `files.write`, `notifications` or `scan.code` fails the published schema |
| D8 | OS self-update commands: desktop vs Android | `commands.rs:1112-1212` vs `battalion-android/src/selfupdate.rs:50-141` | Medium. The error text differs per platform (`friendly()` runs on Android only), and the command bodies are untested |
| D11/D12 | Armory UI flows and shell notices: separate state per screen | `store.ts:326-365`, `Armory.tsx`, `PersonalPrompt.tsx:11-26`, `App.tsx:54-60,321-346` | Medium. A folder install ignores the host's progress. "Later" on the OS update notice is forgotten at every start. The notice colour is chosen by comparing texts |
| T1 | Host message channels: the postMessage frame transport and the Android channels | `app-api/src/transport.ts:23-58` vs `ui/kit/lib/windows/os-backend.ts:24-59`; `slots.ts:9-17`, `osUpdate.ts:53-76`, `earlyTaps.ts:10-42` | Medium. `androidInstall` has no timeout and waits forever if the host never answers |
| P2 | Leftover and foreign process checks in the supervisor | `supervisor.rs:327-336, 379-392, 579-591` | Low-medium. `recover` ignores a failed kill. A corrupt `proc.json` blocks start, stop and recover, while a corrupt `ready.json` is ignored |
| D1 | Placing a new app: catalog vs folder | `install.rs:133-186` vs `folder.rs:289-325` | Low today. The folder path has no crash or progress test |
| D5-D7 | Download, signature and feed loops: app packages vs the OS package | `package.rs:41-96`, `mod.rs:368-376` vs `osupdate.rs:94-188` | Low. These are the same loops, hard-won and tested twice |
| S1 | `os.json` section readers | 8 copies (table in S1) | Low. A broken `os.json` silently resets every section, and nothing is logged |
| H1 | Loading an installed app's manifest in `host.rs` | `host.rs:107-215` (6 copies) | Low. Same chain, different error words |
| W1 | Atomic write helpers and hand-built inbox paths | `store.rs:19-35`, `bin/bos-app.rs:41-98`, `shortcuts.rs:48-54` | Low. `shortcuts.json` is written in place (not atomic) |
| G1 | Two schema-to-TS generators for `window.schema.json` | `packages/app-api/src/gen.ts` vs `ui/kit/lib/windows/gen.ts` | Low. They support different subsets of the schema |
| X1 | `CREATE_NO_WINDOW` flags and kernel32 declarations | `process.rs:101-140`, `job.rs:56-64`, `shortcuts.rs:85-88`, `webview2.rs:65-69`, `install.rs:223-226`, `osupdate.rs:73-79` | Low |
| SC1 | Script blocks | `tools/fs-service/check.sh` vs `try-browser.sh`; `scripts/check-release-apk.sh:11,15` | Low. Neither wait loop fails on a timeout |
| D13 | Small copies: the default `Meta`, the `.pub` key line, `file://` urls, `blocking()`, base64 | listed in D13 | None. Clean-up only |

The 5 with the highest user-visible risk: **D2, D10, F1, D9, P1**.

---

## D2. Updating an app from a folder vs from the catalog (HIGH)

**The job.** Place a new version of an installed app, stop it, switch, start it, and roll back on failure.

**Copies.**
- Catalog: `battalion-host/src/armory/update.rs:71-145` `Armory::update`. It refuses a state other than
  Stopped, Running or Installed (`:76`). It refuses a key change (`:83-85` `KeyChanged`) and a version that is not newer
  (`:88-91` `UpToDate`). It places the version with a rename (`:109-114`). It waits for a running app to get ready
  (`:124-130` `wait_ready`, gated by `settings.check_busy`, UPDATE-LIVE-1). Then it calls `switch_and_start` (`:132`) and
  `prune_versions`.
- Folder: `battalion-host/src/armory/folder.rs:329-393` `local_replace`, called from `place_local` (`:249-287`) for
  "Install from folder…" and linked checkouts. It accepts `Failed` as well (`:331`). It replaces `cur.public_key` without a
  check (`:381`). It has no newer-version check, so an older folder version switches down. It places the version with
  `copy_tree` (`:371-375`). Then it goes straight to `switch_and_start` (`:382`), with **no `wait_ready`**.

**How they differ (user-visible).** A running app that is busy (unsaved work, a running job) is stopped at once on a folder
update. A catalog update asks it to get ready first and offers "Update now" or "Later". A folder version older than the
installed one installs without a word. Signing is covered by the folder path's own confirm (`place_local:251-262`), so the
key change is less severe there than it would be in the catalog path.

**Shared design.** One `Armory::apply_version(id, Source, &ApplyOptions) -> Result<Updated>`:
- `Source` is `Staged { dir, manifest, key }`. Catalog and folder both produce it.
- `ApplyOptions { place: Rename | Copy, require_newer: bool, key_policy: Pinned | Replace, wait_ready: bool, allow_failed: bool, channel }`.
- The function does the lock, the state check, the journal (`begin_tx "update"`), place, the optional `wait_ready`,
  `switch_and_start`, commit or abort, and prune.
- `update()` and `local_replace()` (the different-version branch) become thin callers. Their current behaviour is the
  options: catalog `{Rename, true, Pinned, check_busy, false}`; folder `{Copy, false, Replace, false, true}`.

**Tests that must stay green.**
- `battalion-host/tests/armory.rs`: `update_to_a_good_version_keeps_the_state_and_the_previous_version`,
  `an_update_that_never_gets_ready_rolls_back_and_the_old_version_answers`, `a_schema_bump_refuses_the_automatic_rollback`,
  `an_update_signed_with_another_key_is_refused_and_the_old_version_keeps_running`,
  `killed_at_each_update_step_the_app_ends_on_one_good_version`,
  `an_update_waits_until_a_busy_app_is_ready_then_applies_by_itself`,
  `an_app_that_does_not_get_ready_keeps_working_and_update_now_applies_the_staged_version`,
  `later_applies_at_the_next_idle_moment_or_the_next_start`, `updating_one_app_never_touches_another_app`.
- `battalion-host/tests/local_folder.rs`: `an_unpacked_folder_installs_and_picking_it_again_updates_and_rolls_back`,
  `a_linked_checkout_lists_installs_updates_and_rolls_back`, `a_catalog_app_is_not_replaced_from_a_folder_without_asking`.
- `battalion-host/tests/personal_apps.rs`: `a_later_request_is_an_update_offer_and_rollback_works`,
  `approving_an_update_of_a_running_personal_app_finishes` (personal updates go through `update()`, `personal.rs:499-502`).

**Tickets.**
1. **REF-UPD-0 (test only).** Add tests to `local_folder.rs` that pin today's behaviour: a folder update of a running app,
   a folder downgrade, a folder update after `Failed`. They record what happens now, so the refactor cannot change it by
   accident.
2. **REF-UPD-1.** Add `apply_version` + `ApplyOptions` in `armory/update.rs`. Move `update()` onto it. No other caller
   changes. Green: the `armory.rs` and `personal_apps.rs` lists above.
3. **REF-UPD-2.** Move the different-version branch of `local_replace` onto `apply_version` with the folder options. Green:
   the `local_folder.rs` list and REF-UPD-0.
4. **REF-UPD-3 (DECIDE).** A folder update of a running app uses `wait_ready` (the same "Update now" / "Later" answer as the
   catalog). A folder downgrade asks for a confirm, like `Confirm::Unsigned`. This flips two option values and adds a
   `Confirm::Downgrade` variant. It needs the owner's go, because it changes the dev loop (a checkout picked again).

## D10. What the shell does after an install or update (HIGH)

**The job.** After an app's files change, refresh every window, sync the Start menu, clear the badge (`announce`), and for an
update, reopen the app's open window on the new version (`updated`).

**Copies (the order of the steps is written out in each command).**
- `battalion-desktop/src/commands.rs:882-898` `os_install_app`: `announce` even on failure (`:895`).
- `commands.rs:935-950` `os_update_app`: `announce`, then `updated()` on success (`:941-943`).
- `commands.rs:1654-1682` `os_install_from_folder`: `announce` on success only (`:1669`). It **never calls `updated()`**, even
  when the answer has `from` (an update of an installed app).
- `commands.rs:1744-1756` `os_personal_answer`: `announce` + `updated()` when `from` and `version` are set (the fix of
  PERSONAL-UPDATE-HANG-1, 4deb24d).
- `commands.rs:1712-1721` `process_inbox` `Answered`: `announce` only. A dev-op update does not reopen the window.

**How they differ (user-visible).** Install from a folder over an installed app, while the app's window is open: the window
stays on the old version until it is closed by hand. PERSONAL-UPDATE-HANG-1 fixed the same thing for personal apps alone.

**Shared design.** One `after_change(app, host, Change)` with `Change::Installed { id } | Updated(Updated) | Failed { id }`.
`Updated` runs `announce` + `updated()`. Each command builds the `Change` from its answer. It is a pure ordering helper: no
window code changes (`updated()` is called as it is).

**Tests that must stay green.** `battalion-desktop/tests/commands_frozen.rs` (the command list is frozen);
`battalion-host/tests/personal_apps.rs` `approving_an_update_of_a_running_personal_app_finishes`; `ui/test/store.test.ts`.

**Tickets.**
1. **REF-AFTER-1.** Add `after_change` in `commands.rs`. Move `os_update_app` and `os_personal_answer` onto it, with the
   same calls in the same order.
2. **REF-AFTER-2.** Move `os_install_from_folder` and the inbox `Answered` onto it. This is the bug fix: when `from` is
   set, it becomes `Updated`. Reproduce it first: install a folder app, open it, pick the folder again with a new version,
   and the window stays on the old version.
3. **REF-AFTER-3.** Move `os_install_app`. It keeps announcing on failure (`Change::Failed`).

## F1. Path rules: the OS vs app-api's `local` backend (HIGH)

**The job.** Check an app's relative path before any file call.

**Copies.**
- OS: `battalion-fs/src/lib.rs:236-275` `check_rel`. It refuses `.` and `..` as **`bad_path`** (`:260-261`), `\` (`:252`),
  empty segments such as `a//b` or a trailing `/` (`:257`), `:` (`:249`), the characters `<>"|?*`, a trailing dot or space,
  device names (`CON`, `COM1`), control characters, and anything over `fs.maxPathChars`. It is the one Rust copy: the
  desktop, Android and `bos-fs-service` all call it.
- app-api's `local` backend (the dev aid for `pnpm dev` in a plain browser): `packages/app-api/src/local.ts:50-57` `segs`.
  It refuses `..` and absolute paths as **`leaves_root`**. It splits on `\` as well as `/`, and silently drops empty and `.`
  segments. Nothing else is refused. Its header (`local.ts:5`) says it gives "the same `... [code]` refusals as the OS",
  which is not true.

**The tests contradict each other.** `packages/app-api/test/client.test.ts:155` "refuses paths out of the root like the OS"
expects `LeavesRootError` for `../x`, while `packages/app-api/test/remote.test.ts:128` expects `code: "bad_path"` for
`../x` "as under the OS". `errors.ts` has no class for `bad_path`, and its `LeavesRootError` comment (`errors.ts:27`) names
`..`.

**Risk.** An app's developer catches `LeavesRootError` or uses `a\b` under `pnpm dev`. Under BattalionOS, that code meets
`bad_path`. The Files app is the first app built this way.

**Shared design.** One rule set in one place. `check_rel`'s rules go into `fs.schema.json` as data: the refused forms, each
with its code. `local.ts` gets a generated `checkRel` (like `fs.gen.ts`), and a table test runs the same cases through the
Rust `check_rel` and the TS `checkRel`. app-api gains `BadPathError` (`bad_path`).

**Tests.** Green: `crates/battalion-host/tests/fs.rs` `dot_dot_in_every_position_is_refused`,
`absolute_drive_device_and_odd_forms_are_refused`; `tools/fs-service/tests/http.rs` `escape_forms_are_refused_for_every_call`;
`packages/app-api/test/remote.test.ts` "typed errors as under the OS". `client.test.ts:155` changes to `bad_path`. The
commit message says why: the test encoded the drift, not the contract (AGENTS rule 8).

**Tickets.** REF-PATH-0: one shared case table (JSON fixture under `fixtures/`), checked by a Rust test, recording today's
codes. REF-PATH-1: `BadPathError` in `errors.ts` (additive). REF-PATH-2 (DECIDE, but small): `local.ts` follows the table, so
local refuses what the OS refuses, with the OS's codes.

## D9. Removing an app: Armory vs dev uninstall (HIGH, code-read)

**Copies.**
- UI: `commands.rs:1035-1052` `os_remove_app`. It closes the app's window, clears `host.servers` and `host.pages`, calls
  `Armory::remove`, then `windows.app_removed`, then `announce`.
- Host: `battalion-host/src/armory/remove.rs:70-89` `delete_app_files`. It deletes `meta`, `local.json` and `run/<id>`, but
  **not `personal.json`**. Then `remove.rs:32-34` tries `remove_dir(app_dir)`, which fails silently while a file is left.
- Dev uninstall: `battalion-host/src/armory/personal.rs:280-285` `dev_op` "uninstall". It calls `remove` and then deletes
  `personal.json` itself. The shell side (`commands.rs:1712-1721`) only announces. The window, servers, pages and the
  window file are not cleared as `os_remove_app` clears them.

**Risk.** A personal app removed from the Armory keeps `apps/<id>/personal.json`, so `personal_app(id)` (`personal.rs:298`)
still answers. A dev uninstall of an open app leaves its window and its server entry.

**Shared design.** `delete_app_files` deletes every per-app marker file the OS owns. A list `APP_MARKERS =
["local.json", "personal.json"]` sits next to the writers. The shell's cleanup moves into one `on_removed(app, host, id)`
that both `os_remove_app` and the inbox `Answered` (an uninstall) call.

**Tests that must stay green.** `tests/armory.rs` `remove_deletes_the_app_and_keeps_its_state`,
`killed_at_each_remove_step_the_removal_is_finished_and_state_stays`; `tests/personal_apps.rs`
`dev_ops_install_update_rollback_uninstall_headless`.

**Tickets.**
1. **REF-RM-0 (repro).** Test in `personal_apps.rs`: approve a personal app, call `Armory::remove`, and assert that
   `apps/<id>` is gone and `personal_app(id)` is `None`. Expected to fail today. If it passes, close the finding.
2. **REF-RM-1.** Add `APP_MARKERS` in `remove.rs`, and drop the second delete in `dev_op`.
3. **REF-RM-2.** Add `on_removed` in `commands.rs`. Run it for an inbox uninstall too.

## P1. Starting app code: the worker vs the install `init` (HIGH, code-read)

**Copies.**
- The worker: `battalion-host/src/process.rs:66-98` `spawn_worker` runs the app in a job object (Windows) or a process group.
  `supervisor.rs:446-453` removes the `BATTALION_*` and `envScrub` variables, and `supervisor.rs:439-442` rotates the log
  first (`applog::rotate_if_over`).
- `init`: `battalion-host/src/armory/install.rs:205-240` `run_init` uses its own `std::process::Command::new(vdir.join(exec))`
  (`:211`). It sets the app's env (`:217-221`) but removes none of the OS's own variables. It has **no job or group**: on the
  timeout, `child.kill()` (`:235`) ends the direct child only. It writes `<id>-init.log` with no rotation.

**Risk.** An app's `init` that starts a helper and hangs leaves that helper running after the install has failed. The OS's
own variables reach an app's code at install time but not at run time.

**Shared design.** `process::spawn(Spec { exe, args, cwd, env, scrub, log, group: true })` is the one spawn of app code.
`spawn_worker` and `run_init` both build a `Spec`. Kill on timeout = `kill_tree`.

**Tests.** Green: `tests/supervisor.rs` `the_worker_is_the_os_child_in_its_own_job_and_its_grandchild_ends_with_it`,
`the_os_own_environment_is_not_the_apps_but_the_users_tools_are`; `tests/armory.rs` `install_runs_the_app_and_initialises_it`.

**Tickets.** REF-PROC-0 (repro): an `init` fixture that starts a grandchild and hangs; after the install times out, the
grandchild must be gone (fails today); and one that prints `BATTALION_HOME` (non-empty today). REF-PROC-1: `process::spawn` +
`Spec`, worker moved. REF-PROC-2: `run_init` moved (job, scrub, rotation).

## D3. Same-version folder reinstall: a third swap path (HIGH, code-read)

**Copy.** `folder.rs:340-369`, the `old == m.version` branch of `local_replace`. It stops the app, then
`remove_tree(&vdir)` + `copy_tree(dir, &vdir)` **on the live version folder**, then writes `current.json` and starts the app.
It is journaled as `update` with detail `v|v`.

**Why it is risky.** `recover.rs:70-89` `recover_update`: with `cur.version == old`, it answers "undone", and the
`new != old` guard skips any cleanup. A crash between `remove_tree` and the end of `copy_tree` leaves a half-copied live
folder that recovery reports as clean. The catalog path never writes into a live version folder. Rollback
(`update.rs:315-347`) is a fourth stop/switch/start sequence.

**Shared design.** A same-version reinstall becomes a normal `apply_version` (D2) into a fresh folder
`<version>.reinstall-<n>`, then one rename swap under the journal. Recovery then sees two different folder names, and its
existing logic applies.

**Tests.** Green: `local_folder.rs` `an_unpacked_folder_installs_and_picking_it_again_updates_and_rolls_back`;
`armory.rs` `killed_at_each_update_step_the_app_ends_on_one_good_version`.

**Tickets.**
1. **REF-SAME-0 (repro).** A crash-point test (the `point()` hooks the crash tests in `armory.rs` use) inside the
   same-version branch. Expected today: the next start reports "undone" with a broken folder.
2. **REF-SAME-1** (after REF-UPD-2). Route a same-version reinstall through a staged folder and a rename swap.

## D4. Checking a picked package: folder vs personal (MEDIUM)

**Copies.**
- `folder.rs:206-247` `install_picked`: a signature with no key is refused (`:219` `BadSignature`). The size is checked
  before the verify.
- `personal.rs:361-400` `stage_personal`: a signature with no key is **skipped** (`:365-367`, `if let Some(key)`). The size
  is checked after the verify. Both use `pick_to`, `verify_signature`, `unpack` and `check_manifest`.

**Risk.** An agent's package with a stray or wrong `.minisig` and no key is accepted on the personal path. It is re-signed with
the device key anyway (`personal.rs:472-476`), so this is a consistency gap, not an open door. The person still clicks
Install.

**Shared design.** `Armory::check_picked(&Picked, KeyRule) -> Result<Checked { dir, manifest, key: Option<String> }>`.
`KeyRule::Strict` (folder) or `KeyRule::Optional` (personal) keeps today's behaviour. The size cap comes first in both.

**Tests.** Green: `local_folder.rs` `a_tampered_package_is_refused_even_when_confirmed`, `a_bad_manifest_is_refused`,
`unsigned_and_throwaway_key_packages_need_the_confirm`; `personal_apps.rs` `the_snapshot_is_what_installs_not_the_folder_changed_later`,
`the_prompt_lists_the_manifest_permissions`.

**Tickets.** REF-PICK-1: add `check_picked` and move `install_picked`. REF-PICK-2: move `stage_personal` with
`KeyRule::Optional`. REF-PICK-3 (DECIDE): use `Strict` for personal too.

## N1. Phone vs desktop `os_notify` checks (MEDIUM)

**Copies.**
- Desktop: `battalion-desktop/src/frame_calls.rs:162-175` `notice()`. It takes `title` (80 characters), `text` **or `body`**
  (400), `tag` (validated, 64 characters), and `route` (512). `commands.rs:290` applies `NoticeRate` (`NOTIFY_PER_MINUTE`
  = 10, `frame_calls.rs:149`).
- Phone: `frame_calls.rs:135-141`, inside `phone_call`. It builds its own `{title, text}`. **`body`, `tag` and `route` are
  dropped, and there is no rate limit.**

**Risk.** An app that writes `os_notify({title, body})` shows an empty text on a phone. A repeat with the same tag stacks
instead of replacing the shown notice. A click does not hand the route back. A page can flood the phone.

**Shared design.** `phone_call`'s `NOTIFY` arm calls `notice(args)` and serialises the `Notice` (all 4 fields). The rate is
checked in one place that both hosts call. The Android slot's handling of `tag` and `route` is a separate step (Kotlin side).

**Tests.** Green: `frame_calls.rs` `a_desktop_notice_is_cleaned_and_tagged`, `notices_are_rate_limited_per_app`,
`phone_calls_are_checked_against_the_manifest`.

**Tickets.** REF-NOTE-0: a unit test that `phone_call(NOTIFY, {title, body})` keeps the text (fails today). REF-NOTE-1:
the `NOTIFY` arm uses `notice()`, and the extra fields are passed through. REF-NOTE-2: the rate check on the phone path.
REF-NOTE-3: the Android slot uses `tag` and `route`.

## F2. The file-service client, twice: host (Rust) vs browser (TS) (MEDIUM)

**Copies.**
- Host: `battalion-host/src/roots.rs`. `check_url` (`:92-101`) accepts only `http://127.0.0.1:<port>` or `[::1]`.
  `Remote::refusal` (`:151-160`) keeps a code only when it is in `KNOWN_CODES`, else it uses `io`. The token is scrubbed from
  errors, and an answer that holds it is withheld (`:142-148`, `:192`). `Remote::call` is at `:178-196`, and `Remote::watch`
  (SSE parsed line by line) at `:200-229`.
- Browser: `packages/app-api/src/remote.ts`. `normalizeServiceUrl` (`:41-45`) accepts any `http(s)://host`. `refusalOf`
  (`:84-92`) passes `j.error` through with any code. There is no token scrub. `fsCall` is at `:140-169`, and `startWatch`
  (SSE parsed by blocks) at `:94-138`.
- Inside `remote.ts`, a non-JSON 403 is `origin` for a watch (`:91`) but `io` for a call (`:164,168`).
- `os_fs_cancel` with no job: the host answers `no such job [bad_args]` (`commands.rs:482`), and `local.ts:223` also says
  `bad_args`, but `remote.ts:157` says `not_found`.

**Shared design.** The browser client's policy differs on purpose (a page runs on a dev host, not loopback), so the two
clients stay. What gets shared is their contract: one code list (E1), one status-to-code table (`fs.schema.json`), and a
contract test (the same fixture answers run through both clients). `remote.ts` uses one `codeOfStatus()`.

**Tests.** Green: `tests/fs_roots.rs` (all), `packages/app-api/test/remote.test.ts` (all). New: the cancel code on both sides.

**Tickets.** REF-RC-1: one `codeOfStatus` in `remote.ts` (403 = `origin` on both paths). REF-RC-2: `os_fs_cancel` uses
`bad_args` in `remote.ts`, as the OS does. REF-RC-3: a contract fixture shared by `fs_roots.rs` and `remote.test.ts`.

## M1. The permission list, hand-copied (MEDIUM)

**Copies.** `battalion-app-api/src/manifest.rs:200` `PERMISSIONS` holds 9 permissions. `battalion-app-api/schemas/app.schema.json:50`
lists 5 (`process.spawn`, `network`, `files.user`, `window`, `login.window`) and lacks `notifications`, `scan.code`,
`files.read` and `files.write`. `battalion-desktop/src/frame_calls.rs:17-30` `permission_for` writes the names as literals.

**Risk.** The schema is published "for editors and CI of catalog repos" (`schemas.rs`). A manifest that the OS accepts fails
it, so a catalog repo's CI refuses a valid app.

**Shared design.** `PERMISSIONS` is the source. A test checks that the schema enum equals `PERMISSIONS` (the pattern of
`tests/appstore.rs` `schemas_name_the_host_calls_and_codes`), and `permission_for` names constants.

**Tickets.** REF-PERM-1: the guard test (fails today) plus the 4 missing names in `app.schema.json`. REF-PERM-2: constants
in `manifest.rs`, used by `frame_calls.rs`. Green: `frame_calls.rs` `each_call_needs_its_one_permission`,
`tests/fs_write.rs`, `battalion-app-api/tests/contract.rs`.

## T1. Host message channels (MEDIUM)

**Copies.**
- The postMessage frame transport: `packages/app-api/src/transport.ts:23-58` (ids `app-api-N`) vs
  `crates/battalion-desktop/ui/kit/lib/windows/os-backend.ts:24-59` (ids `win-N`). They share the envelope, the
  correlation and the timeout. The differences: a reply with an unknown id is dropped by app-api but passed to the
  listeners by the kit, and app-api forwards only messages with a string `event`.
- The Android channels: `ui/src/slots.ts:9-17` `slotChannel`, `ui/src/osUpdate.ts:53-61` `updateChannel`, and
  `ui/src/earlyTaps.ts:10-42` `BootChannel`. They share one postMessage + onmessage shape. `hostTaps` has a timeout
  (`waitMs`), but **`androidInstall` (`osUpdate.ts:65-76`) has none** and waits forever if Android never answers.

**Shared design.** One `request(channel, msg, {timeoutMs, match})` helper for the Android channels, and one frame transport
module. The kit imports app-api's `frameTransport` (the kit window client is already a second copy of app-api's window
client, so this is WINDOW-MODEL-1's call: note only).

**Tickets.** REF-CH-1: `androidInstall` gets a timeout through a shared `request()` (a setting, `osUpdate.installWaitMs`,
cheapest default; AGENTS rule 5). REF-CH-2: `slots.ts` and `earlyTaps.ts` use it. Green: `ui/test/slots.test.ts`,
`osupdate-android.test.ts`, `earlyTaps.test.ts`. The frame transport merge is noted for WINDOW-MODEL-1, not planned here.

## D8. OS self-update commands: desktop vs Android (MEDIUM)

**Copies.**
- State: `commands.rs:1112-1120` `os_update_json` vs `battalion-android/src/selfupdate.rs:58-71` `state_json`. They are
  the same apart from `confirmNote` and the version source (`os_version(app)` vs `app.package_info().version`).
- Check: `commands.rs:1139-1150` `check_os_update` vs `selfupdate.rs:87-97` `check`. Only `os_check` vs `os_check_apk`
  differs.
- Install: `commands.rs:1156-1212` vs `selfupdate.rs:102-141`. The `installing` guard and the progress closure are the
  same text (`commands.rs:1171-1179` = `selfupdate.rs:116-124`). Android re-writes `Armory::os_prepare`
  (`battalion-host/src/armory/osupdate.rs:228-237`) inline: `os_stage_apk`, then `os_stop_for_update`.
- Errors: Android maps errors through `friendly()` (`selfupdate.rs:165`). The desktop shows the raw text.
- Helpers: `blocking()` is copied (`commands.rs:18` and `selfupdate.rs:50`), and so is `shell_only` (`selfupdate.rs:54`
  wraps `authorize_shell`).
- The progress closure throttles a second time, on top of `progress::Pace` in `os_fetch_to` (`osupdate.rs:125,141`).

**Shared design.**
- A trait `OsPackage { check(&Armory, &str) -> Result<Option<OsUpdate>>; prepare(&Armory, &OsUpdate, on_bytes) -> Result<Prepared>; hand_over(Prepared) -> Answer }`
  with a desktop (MSI) and an Android (APK) implementation.
- One `os_update_state`, `os_update_check` and `os_update_install` body in `battalion-desktop`, generic over it.
- `battalion-android` registers its `OsPackage` and keeps `os_update_abort`.
- `friendly()` moves next to the shared body and runs on both platforms.

**Tests.** Green: `battalion-host/tests/osupdate.rs` (all 5), `osupdate_apk.rs` (all 3),
`ui/test/osupdate.test.ts`, `ui/test/osupdate-android.test.ts`, `selfupdate.rs` `offline_reads_in_plain_words`. New: a
command-level test of the shared body with a fake `OsPackage`. None exists today for either platform.

**Tickets.** REF-OSU-1: `pub` `blocking` in `battalion-desktop` (Android uses it). REF-OSU-2: the shared state and check
bodies. REF-OSU-3: the shared install body, plus `Armory::os_prepare_apk` in place of the inline sequence. REF-OSU-4
(DECIDE): `friendly()` on the desktop as well.

## E1. The error contract between Rust and TS is matched on English text (MEDIUM)

**Copies.**
- TS: `packages/app-api/src/errors.ts:74-77` `toError`. A `PermissionError` comes from the regex `/has no '([^']+)'
  permission/`, a `NotAvailableError` from `/not available|is not available to an app's page|not on a phone yet/`, and a
  `TimeoutError` from `/no answer from the OS/`. Only the `... [code]` suffix is a stable contract (`:78`).
- Rust: the texts are written by hand in `battalion-desktop/src/frame_calls.rs:38` ("has no '{need}' permission in its
  manifest"), `frame_calls.rs:128` ("is not available on this device"), and others. The TS timeout text is produced in
  `packages/app-api/src/transport.ts:48` and again in `remote.ts:74`.
- `class Refusal` is defined twice: `packages/app-api/src/local.ts:29-31` and `remote.ts:35-37`. The code strings
  (`is_root`, `not_a_folder`, `no_root`, `no_such_watch`, ...) are literals in `local.ts` and `remote.ts`. `BY_CODE`
  (`errors.ts:62-70`) maps 7 of them.

- The code tables are copied by hand: `fs.schema.json` `FsErrorCode` (22 codes), `roots.rs:40-43` `KNOWN_CODES` (the same 22,
  checked by eye), `battalion-fs/src/lib.rs:169-187` `FsError::code`, and `tools/fs-service/src/lib.rs:177-189` `status_of`
  (code to HTTP status). `tests/appstore.rs` `schemas_name_the_host_calls_and_codes` checks `StoreErrorCode`, but not
  `FsErrorCode`.
- Some refusals carry no `[code]`, so a page gets `BosError` `unknown` instead of `BadArgsError`: `commands.rs:332`
  (`'{cmd}' is not a file call`), `:396` and `:452` (`os_fs_unwatch needs a watch`), and `:678` (`Fs::open` error as plain
  text). `cancel_job` (`:475-483`) does carry `[bad_args]`.

**Risk.** Rewording a Rust message (the owner's plain-words passes do this) turns a `PermissionError` into a plain `BosError`
in every app, and no test fails on the Rust side.

**Shared design.** Every refusal ends in `[code]`: `[permission]`, `[not_available]` and `[timeout]` join the schema enum
(`fs.schema.json` `FsErrorCode`, from which `fs.gen.ts` is generated). `toError` keeps the regexes as a fallback for older
OS builds. One exported `Refusal` in `errors.ts`.

**Tests.** Green: `packages/app-api/test/client.test.ts` "maps refusals to typed errors", "toError keeps an unknown code
and the call"; `remote.test.ts` "typed errors as under the OS", "an unreachable service is a typed error"; `frame_calls.rs`
`each_call_needs_its_one_permission`.

**Tickets.** REF-ERR-1: one `Refusal` in `errors.ts`, imported by `local.ts` and `remote.ts`. REF-ERR-2: a guard test:
`FsErrorCode` == every `FsError::code` == `KNOWN_CODES` == the keys of `status_of`. REF-ERR-3: `[bad_args]` on the 4
uncoded refusals in `commands.rs`. REF-ERR-4: add the 3 codes to the schema, regenerate, and append `[permission]`,
`[not_available]` and `[timeout]` on the Rust and transport side. Messages stay word for word. REF-ERR-5: `toError` prefers
the code, and the regex is the fallback.

## D11/D12. Armory UI flows (MEDIUM)

**Copies.**
- `crates/battalion-desktop/ui/src/store.ts:326-341` `runInstall` vs `:345-365` `runOp`. `runInstall` returns before the
  list reload on failure, while `runOp` always reloads. The failures go into different state (`install-failed` gives the
  view `failed`; `op-failed` gives `ops[id]`).
- Folder install: `Armory.tsx:96-150` `useFolderInstall`. It has its own busy, error and done state, and an
  indeterminate `ProgressLine`. The host's `armory-progress` stages for it are ignored.
- Its own state again in `PersonalPrompt.tsx:11-26`, the OS row (`Armory.tsx:295-343`), and two copies of the confirm
  dialog markup (`Armory.tsx:214-233`, `:562-579`).
- The shell notice: one string slot in `App.tsx:54-58`. Its tone is chosen by comparing the text with `okNotice`, so two
  notices with the same text take the same colour, and a later notice replaces the earlier one without a queue.
- Four notice cards in `App.tsx`, each with its own dismiss state:
  - The close notice (`App.tsx:321-329`, `closeNotice.ts`) is remembered in `localStorage`. `closeAsks(localStorage)` has no
    try/catch, unlike `FloatWindows.tsx:22`.
  - The first-run notice (`App.tsx:330-336`, `firstRunNotice.ts`) is held in memory.
  - The OS-ready notice (`App.tsx:337-343`): **"Later" sets `osPutOff` in React state only (`App.tsx:60`), so it comes
    back at every shell start.** `osReadyText` is computed twice (`:337`, `:339`).
  - The `RefusalBanner` (`App.tsx:344-346`).
  The first three repeat the same card classes instead of a kit block.
- Three `os_window_info` readers in `ui/src/os.ts`: `devMark` (`:200`), `taskbarGroupWindows` (`:204`) and `hostPlatform`
  (`:205-211`). Only `hostPlatform` catches the throw when there is no host.

**Shared design.**
- One `runAppOp(op, id)` in `store.ts`: install is one more `op`, and every op reloads the list.
- Folder install and the personal prompt follow the same op state, keyed by id once the host answers.
- One `ConfirmDialog` block in `ui/kit/blocks` (the repo already has `app-dialog.tsx`; reuse it).
- A notice is `{text, tone}`, not a text compared with `okNotice`.

**Tests.** Green: `ui/test/store.test.ts` (the install and update cases), `osupdate.test.ts`, `personal.test.ts`. New:
`useFolderInstall` has no test today.

**Tickets.** REF-UI-1: notice `{text, tone}` (App.tsx only). REF-UI-2: one `NoticeCard` kit block with a `remember`
option (`session` | `local` | `perVersion`). The 3 cards move onto it, and the OS-ready "Later" persists per version
(DECIDE: today it is in memory only). REF-UI-3: `runAppOp`, with install moved onto it. REF-UI-4: the confirm block, with the
two dialogs moved. REF-UI-5: folder install uses the op state and the host's progress. REF-UI-6: one `windowInfo()` reader
in `os.ts` that never throws.

## D1. Placing a new app: catalog vs folder (LOW)

**Copies.** `install.rs:133-186` `install_locked` + `install_steps` vs `folder.rs:289-325` `local_fresh`. Both run the
journal `install`, the `Current` transitions, place, `Meta`, `init`, Stopped, and `undo_install` on failure. The lock-folder
tidy is copied too: `install.rs:123-129` and `folder.rs:279-284`.

**Differences.** Rename vs `copy_tree`. `local_fresh` sets Downloading and Verifying one after the other with nothing done in
between. It has no `self.point("commit")`, so the crash tests (`armory.rs` `killed_at_each_install_step_...`) never cover
the folder path.

**Shared design.** `Armory::place_new(id, Staged, channel, Place)` holds the steps after the download. Catalog calls it after
`fetch_and_check`, and folder calls it after `check_picked` (D4). One `tidy_empty_app_dir(id)`.

**Tickets.** REF-NEW-1: `place_new` + `tidy_empty_app_dir`, catalog moved. REF-NEW-2: folder moved (it gains the crash
points). Green: `armory.rs` `install_runs_the_app_and_initialises_it`, `a_bad_package_installs_nothing`,
`killed_at_each_install_step_the_next_start_finishes_or_undoes_it`, `install_reports_bytes_and_stages_in_order`;
`local_folder.rs` (all).

## D5-D7. Download, signature and feed loops: app packages vs the OS package (LOW)

**Copies.**
- Download with sha256: `package.rs:41-77` `download_inner` vs `osupdate.rs:120-145` `os_fetch_to`. The read, cap, write,
  hash and `pace.tick` loop is the same. The caps differ (feed size vs `MAX_OS_PACKAGE`).
- Minisign stream: `package.rs:80-96` `verify_signature` vs `osupdate.rs:147-165`. The OS path base64-decodes the key and
  the signature first (the Tauri updater format).
- Small capped reads: `mod.rs:368-376` `fetch_small` vs `osupdate.rs:178-183`. The version compare is at
  `osupdate.rs:94-97` and `:185-188`. The file-name sanitiser is at `:110` and `:212`.

**Shared design.** `armory::net::fetch_to(fetcher, url, dest, cap, expected_sha: Option<&str>, on_bytes) -> Result<String>`,
`armory::sig::verify_stream(file, sig, key)`, and `fetch_small(fetcher, url, cap)` taking the fetcher as an argument.

**Tickets.** REF-NET-1 `fetch_to` (package first, then OS). REF-NET-2 `verify_stream`. REF-NET-3 `fetch_small` with a
fetcher, plus the version compare and the sanitiser. Green: `armory.rs`
`a_network_cut_mid_download_leaves_nothing_and_a_retry_works`, `zip_limits_stop_a_bomb`, `install_reports_bytes_and_stages_in_order`,
`a_bad_package_installs_nothing`; `osupdate.rs` and `osupdate_apk.rs` (all).

## S1. `os.json` section readers (LOW)

**Copies.** Each one declares a private `struct Os { #[serde(default)] <section>: Settings }` and reads it:

| Section | Where | Read with |
|---|---|---|
| `taskbar.groupWindows` | `battalion-desktop/src/windows.rs:145-155` | `store::read_json` |
| `windows` | `windows.rs:176-187` `WindowSettings::load` | `store::read_json` |
| `fs` | `battalion-fs/src/lib.rs:100-110` `Settings::load` | `std::fs::read(..).ok()` + `from_slice(..).ok()` |
| `fs.roots` | `battalion-host/src/roots.rs:270-280` | `std::fs::read(..).ok()` |
| `logs` | `battalion-host/src/applog.rs:28-40` | `store::read_json` |
| `store` | `battalion-host/src/appstore.rs:40-52` | `store::read_json` |
| `armory` | `battalion-host/src/armory/mod.rs:126-138` | `store::read_json` |
| `supervisor` | `battalion-host/src/supervisor.rs:78-90` | `store::read_json` |
| (write) | `battalion-host/src/firstrun.rs:207-222` `seed_source_list` | `store::read_json` + `write_json` |

**Risk.** Each section falls back to its defaults on any error, and nothing is logged. A typo anywhere in `os.json` (one
syntax error) resets every section at once, and the user gets no signal. The windows settings live in WINDOW-MODEL-1's
files: their move is the last ticket and waits for that work to land.

**Shared design.** `battalion_app_api::settings::section<T: DeserializeOwned + Default>(os_json: &Path, key: &str) -> T`
(app-api is the lowest crate that `battalion-fs` and `battalion-host` both use). It logs once per process on a broken
file. The defaults stay the same.

**Tickets.** REF-SET-1: `section()` + a test (missing file, broken file, wrong type in one section). REF-SET-2: move the
host readers (`applog`, `appstore`, `armory`, `supervisor`, `roots`). REF-SET-3: `battalion-fs`. REF-SET-4: `windows.rs`,
after WINDOW-MODEL-1. Green: `applog.rs` `settings_default_and_read_from_os_json`, `windows.rs`
`settings_come_from_os_json`, `tests/fs_roots.rs`, `tests/supervisor.rs`.

### S2. First run writes `os.json` over a corrupt one (MEDIUM, code-read)

`battalion-host/src/firstrun.rs:212` reads `os.json` with `store::read_json(..).ok().flatten().unwrap_or_else(|| json!({}))`.
`store::read_json` reports a corrupt file as an error on purpose (`store.rs:43-44`), but `.ok()` turns it into `{}`, and
`:221` writes back only `{armory: {sources}}`. This happens only when the first-run plan names sources. It is the one
`os.json` *writer*, so it moves onto `section()` with a `section_mut()` that refuses to write over a file it could not
read.

Tickets: REF-SET-0 (repro): a corrupt `os.json` plus a plan with sources; assert the file is left as it was (fails today).
REF-SET-5: `section_mut`, with `seed_source_list` moved onto it. Green: `tests/firstrun.rs`
`the_plan_seeds_the_catalog_source_once_and_never_over_the_persons_own`.

## P2. Leftover and foreign process checks in the supervisor (LOW-MEDIUM)

Three copies of "is the recorded process still ours, and is it alive" in `battalion-host/src/supervisor.rs`:
- `recover` (`:327-336`): kills the tree and ignores what `wait_gone` returns.
- `start_locked` (`:379-392`): refuses as Foreign when the pid in `ready.json` is alive.
- `stop` (`:579-591`): refuses as Foreign only outside Stopped and Installed.

A corrupt `proc.json` (read with `store::read_json`) fails all three with Io, while a corrupt `ready.json` (`read_to_string` +
`from_str`, `:390-391`, `:584-585`) is ignored.

Shared design: `fn leftover(&self, run) -> Leftover { None | Ours(Record) | Foreign(pid) | Unreadable }`, with each caller
keeping its own action. Ticket REF-SUP-1 (same behaviour); REF-SUP-2 (DECIDE): `recover` reports a failed kill. Green:
`tests/supervisor.rs` `a_leftover_recorded_by_an_older_run_is_stopped_by_pid_and_start_time_never_by_name`,
`a_foreign_process_on_the_run_files_is_refused_not_killed`.

## H1. Loading an installed app's manifest in `host.rs` (LOW)

`battalion-desktop/src/host.rs` repeats the chain `Current::load` -> `content_dir` -> read `app.json` -> `Manifest::parse`
in `page_of_on` (`:107-119`), `page_exists` (`:152-159`), `permissions_of` (`:164-171`), `manifest_of` (`:175-181`) and
`permissions_and_name` (`:185-192`), and once more in `open_app_window` (`:210-215`, window code: WINDOW-MODEL-1, not
touched here). `manifest_of` is already the shared piece: the others call it. Commands that re-do `allowed()` inline:
`os_frame_notify` (`commands.rs:278-281`), `os_frame_phone_call` (`:709-712`) and `win_run` (`:1292-1294`); they behave the
same today. `shortcuts.rs:34-42` `ico_of` and `armory/info.rs:63-72` `card_of` read `app.json` as loose JSON (a different
job: a few fields, never fail), so they are left alone.

Ticket REF-MAN-1: the four non-window readers call `manifest_of`. Green: `host.rs`
`interception_gives_the_app_its_own_origin_and_no_port`, `the_desktop_keeps_its_page_server`.

## W1. Atomic write helpers (LOW)

**Copies.**
- `battalion-host/src/store.rs:19-35` `write_atomic`: a temp sibling, `sync_all`, rename, and cleanup on error.
- `battalion-host/src/bin/bos-app.rs:82-86`: its own `.tmp` + rename, **no fsync**, and a fixed name `{rid}.tmp`.
- `battalion-desktop/src/shortcuts.rs:54`: `std::fs::write(&map_path, ..)`, **not atomic**. A crash mid-write leaves a
  broken `shortcuts.json`, which is then read as empty (`:48` `.ok()...unwrap_or_default()`), so the shortcuts are
  re-created.
- Kept on purpose: `battalion-fs/src/lib.rs:594-612` `temp_beside` / `publish`. It has a no-overwrite mode (a hard link) that
  `write_atomic` does not have, and `battalion-fs` must not depend on `battalion-host`.

- The inbox paths are built by hand in `bin/bos-app.rs:46` (`paths.root().join("inbox")`) and `:96`
  (`{rid}.result.json`). They copy `Armory::inbox_dir` and `result_path` (`armory/personal.rs:148-155`), and the test helper
  `tests/personal_apps.rs:43-47` copies them a third time.
- `store::sweep_temp` (the cleaner for these temp names) is called only from `tests/host.rs`, so a temp file left by a crash is
  never removed.

**Tickets.** REF-WR-1: `bos-app.rs` and `shortcuts.rs` use `store::write_atomic` / `write_json`. REF-WR-2: `pub fn
inbox_dir(paths)` and `result_path(paths, rid)` as free functions in `personal.rs`, used by `bos-app.rs` and the test.
REF-WR-3 (DECIDE): call `sweep_temp` on the state folders at start. Green: `tests/personal_apps.rs` (the inbox),
`tests/host.rs` `atomic_write_replaces_and_leaves_no_temp`, `two_writers_never_produce_a_torn_file`, the `shortcuts.rs` unit
tests.

## G1. Two schema-to-TS generators (LOW)

`packages/app-api/src/gen.ts` `generateTypes` and `crates/battalion-desktop/ui/kit/lib/windows/gen.ts`
`generateWindowTypes` both read `window.schema.json` and support different subsets (app-api's enum also allows numbers).
Tests: `packages/app-api/test/gen.test.ts`, `ui/test/windows-gen.test.ts`. The kit's window types belong to WINDOW-MODEL-1's
files, so this is one ticket after it lands: REF-GEN-1, the kit imports app-api's generated `window.gen.ts`.

## X1. Windows spawn flags and kernel32 declarations (LOW)

`CREATE_NO_WINDOW` (`0x0800_0000`) is declared again in `process.rs:101-106` (`group`), `process.rs:114-123` (`quiet`, the
helper, private), `shortcuts.rs:85-88`, `webview2.rs:65-67`, `armory/install.rs:223-226` and `battalion-desktop/src/osupdate.rs:73-79`
(`helper_flags`). `job.rs:56-64` and `process.rs:134-140` both declare `OpenProcess` and `CloseHandle`. `webview2.rs:69`
`.output().ok()?` stops the whole registry search when the first `reg` call cannot start.

Tickets: REF-WIN32-1: `pub fn process::quiet(&mut Command)` plus one `win32` module for the declarations, with the callers
moved (`install.rs` is covered by REF-PROC-2). Green: `osupdate.rs` `helper_flags` test, `webview2.rs`
`reads_reg_query_output`, `tests/supervisor.rs`.

## SC1. Scripts (LOW)

- `tools/fs-service/check.sh` and `try-browser.sh` repeat four blocks:
  - the python lookup (`:15` vs `:30`);
  - picking a free port (`:26` vs `:38`);
  - making the token (`:28` vs `:36`);
  - the wait-for-port loop (`:34-37` vs `:52-55`).
  Neither wait loop fails on a timeout. `chmod 600` is fatal in one script and tolerated in the other.
- `scripts/check-release-apk.sh:11` and `:15` run the same `aapt2 dump xmltree` twice.
- `scripts/bos-dev.ps1` (`Test-Ours`, `Stop-Tree`, `Free-Port`, `:51-55`, `:102`) re-states the pid + start-time rules of
  `process.rs` and `uiport.rs` in PowerShell. Sharing across languages isn't practical here; the ticket only adds a comment
  that names the Rust source.

Ticket REF-SH-1: `tools/fs-service/lib.sh` with the four blocks, and the wait loop exits non-zero on a timeout. Ticket
REF-SH-2: one `aapt2` call. Green: `tools/fs-service/check.sh` (Docker) runs end to end.

## D13. Small copies (clean-up only)

- The default `Meta` literal: `install.rs:111`, `update.rs:79`, `folder.rs:337`. Fix: `impl Meta { fn default_for(channel) }`.
- The key line of a `.pub` file: `localrepo.rs:57-58` `device_key_line` vs inline at `folder.rs:216`.
- Path to a `file://` url: `personal.rs:141-145` `file_url` vs `localrepo.rs:264-265`.
- `blocking()`: `battalion-desktop/src/commands.rs:18` and `battalion-android/src/selfupdate.rs:50` (in REF-OSU-1).
- base64: `packages/app-api/src/client.ts:115-125` `toBase64`/`fromBase64` and `local.ts:37-47` `b64`/`unb64`.
- What counts as "installed": `ui/src/store.ts:182` `desktopIds` and `:74` `gone` leave out absent and removing apps;
  `store.ts:273` `browseIds.isIn` leaves out only absent ones, so an app being removed still counts as installed there;
  `battalion-desktop/src/shortcuts.rs:25` `wanted` leaves out only removing ones. Fix: one `isInstalled(state)`. This is
  note-level until a repro shows a visible effect.
- Watch caps: `battalion-fs` `Watches::add` (`lib.rs:928-938`) caps per app for the local root, `commands.rs:434-439` keeps a
  separate count for remote roots (so an app can hold `watchMax` of each), and `bos-fs-service` (`lib.rs:253-266`) caps
  across all its clients. One cap across roots is a DECIDE.
- `serve.rs:40-68` `resolve` (an app's package pages) has its own containment check: canonicalize, then a case-sensitive
  `starts_with`, then a re-open by path. It is a different job from the OS root, but it lacks `battalion-fs`'s
  open-then-check. Note only: it needs its own security ticket with a repro, not a refactor.
- `dev::register` (`battalion-host/src/dev.rs:106-142`, `dev` feature only) parses with `Manifest::parse`, not
  `check_manifest`. It skips the minOs, library-present and pages-only checks. Note only: it is a dev path on purpose, so
  change it only if the owner wants dev apps held to the same checks.

One ticket, REF-SMALL-1. Green: `armory.rs`, `local_folder.rs`, `local_repo.rs`, `personal_apps.rs`.

## Already one shared piece (no work)

These look duplicated but are already shared. Do not plan them:

- `fetch_and_check` (`package.rs:199-225`): catalog install and update.
- `check_manifest`, `unpack`, `pages_only_check`: catalog, folder, personal.
- `switch_and_start`, `prune_versions`: catalog update and folder update.
- A personal approve publishes to the "My apps" local repo, then calls `install` / `update` (`personal.rs:499-502`).
- Local and linked repos feed the normal `catalog()` path (`localrepo.rs:194` `local_catalog`).
- First run calls `Armory::install` (`firstrun.rs:153`).
- Progress: every journaled step goes through `Armory::step`.
- The UI OS update: one `runOsUpdate` and one `osUpdateInstall` (`ui/src/os.ts:326-336`) for both platforms.
- `dev_op` install and update call `install_from_path`.
- Manifest permission checks: one `frame_calls::require` (`frame_calls.rs:33`). It is used by `commands.rs::allowed`
  (`:210`), `win_calls::call_on` (`:109`), `phone_call` (`:130`) and `os_frame_notify` (`commands.rs:281`).
- Caller authorization: every rule is in `battalion-desktop/src/access.rs`. `authorize_app_read` and `authorize_win_caller`
  hand off to `authorize_app` and `authorize_self`.
- Android file calls: `battalion-android/src/lib.rs` registers the desktop's own `os_frame_fs`, `os_frame_store` and
  `os_frame_open_with`. Only the default root differs (`phone_root`).
- Open-with grants: `openwith.rs:230-241` `grant_allows` refuses any root but local, and `file_to_open` uses `check_rel`.
- The cross-root copy (`xfer.rs`) drives both ends through the `End` trait, and `LocalEnd` wraps `Fs::call`.
- Generated TS types: `fs.gen.ts`, `store.gen.ts`, `open.gen.ts` and `window.gen.ts`, kept fresh by `gen.test.ts`.
- App log rotation: one `applog::rotate_if_over`, called from `supervisor.rs:441`. The gap is only `init` (P1).
- Process liveness, kill and wait: `process::{is_alive, kill_tree, wait_gone}`. Only the call sites in P2 repeat.
- Page ports: only `uiport::port_for`. Locks: only `lock::Lock`. Single instance and `--open`: one `launch::open_request`.
- The taskbar entries are derived in one place (`store.ts` `taskItems` -> `barItems`). Their rules are WINDOW-MODEL-1's.
- The file service `bos-fs-service` answers through `battalion_host::fs::Fs::call`, the same code the shell runs
  (FS-REMOTE-1, [FS-REMOTE-PLAN.md](FS-REMOTE-PLAN.md)).

## Order of work

1. The repro and pinning tests: REF-UPD-0, REF-PATH-0, REF-RM-0, REF-PROC-0, REF-SAME-0, REF-SET-0, REF-NOTE-0,
   REF-PERM-1, REF-ERR-2. They are cheap, and they tell which findings are real.
2. High: REF-AFTER-1..3, REF-PATH-1..2, REF-RM-1..2, REF-PROC-1..2, REF-UPD-1..2, REF-SAME-1.
3. Medium: REF-SET-5, REF-PICK-1..2, REF-NOTE-1..3, REF-RC-1..3, REF-ERR-1,3..5, REF-PERM-2, REF-CH-1..2,
   REF-OSU-1..3, REF-UI-1..6.
4. Low: REF-SUP-1, REF-NEW-1..2, REF-NET-1..3, REF-SET-1..3, REF-MAN-1, REF-WR-1..2, REF-WIN32-1, REF-SH-1..2,
   REF-SMALL-1.
5. After WINDOW-MODEL-1 lands: REF-SET-4, REF-GEN-1, and the frame transport merge (T1).
6. DECIDE tickets (owner's go): REF-UPD-3, REF-PICK-3, REF-OSU-4, REF-SUP-2, REF-WR-3, and the OS-ready "Later" in
   REF-UI-2.

One ticket at a time on the board. Each ticket is one commit, and each touches only the files its finding names.
