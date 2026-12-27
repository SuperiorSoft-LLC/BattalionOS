# OS-MODULES-1: internal OS features as hot-swappable modules (phase 1 design)

Ticket 610329a3 (Infantry AI board). Base: BattalionOS origin/dev8 408247b (0.2.20 release + fixes). Design only; it changes no
behaviour. Where this page and the code disagree later, the code wins. Owner direction 2026-12-10: modules are "the libraries of
the OS", the bridge between the kernel (local or remote) and apps; swap them while the OS runs; ONE artifact on Windows,
Android, the browser UI and the headless core; one OS, never a "headless OS".

## 0. NO-REDO check

Nothing in the repo or its history is a module host or a module manifest (`git log --grep=module`: only COLL/CM/APP-COMPAT
tickets that use the word loosely). The nearest existing pieces, which this design builds ON and does not replace:
- `battalion-host::caps`: `Capability` (prefix, permission, `call`), `Dispatch` (the call table), `Events` (seq'd event log). This
  IS the call/subscribe bus for apps. It is the seam to generalise.
- `battalion-app-api::compat`: `OS_APIS` (`bos.keystore`, `bos.collections` ...) with version and `oldest`, and app `requires`.
  This is the provides/requires vocabulary. Modules reuse it.
- `armory` (packages, signed feeds, `osupdate`, `sig`): the signing and fetch chain. Modules ride it.
No wasm runtime exists in the workspace (no wasmtime/wasmi in any Cargo.toml). That is new.

## 1. Today's code mapped to the 8 modules (crates/battalion-host/src unless noted)

| Module | Today | Notes |
|---|---|---|
| Network | `net.rs` (NetCap, grants), `tls.rs`, `xfer.rs`, `armory/pcrepo/server.rs` (PC-side listener), `armory/pcsource.rs` (phone-side client), `battalion-ssh` | PC<->phone link is in `armory/` today, wrongly placed |
| Storage | `appfiles.rs`, `appstore.rs`, `store.rs`, `roots.rs`, `paths.rs`, `collections.rs`, `battalion-fs`, `tools/fs-service` | |
| Sync | `collsync/` (engine, file, serve, migrate), `armory/pcsync.rs`, `battalion-android/collsync_jni.rs` | already a pure library: best-shaped candidate |
| Devices | `armory/devicekey.rs`, pairing in `pcsource.rs`/`pcrepo`, `armory/personal.rs` | split over armory |
| Security | `keyvault.rs`, `battalion-keystore`, `armory/sig.rs`, permissions in `caps.rs` + `app-api` manifest, `lock.rs` | |
| Packages | `armory/*` (catalog, install, update, autoupdate, osupdate, origin, sources), `appenv.rs`, `sdk.rs` | |
| Notifications | `armory/pcsource.rs` `fetch_pc_notices`/`ack_pc_notices`, `battalion-android/notices_jni.rs`, `battalion-desktop/events.rs`, `caps::Events`, `schedule.rs` (wakes) | no single owner; spread over 4 places |
| Shell services | `battalion-desktop` (window, commands.rs, access.rs), `uiport.rs`, `openwith.rs`, `terminal.rs`, `process.rs`, `supervisor.rs`, `apps/` shell UI | bridge to the screen |

## 2. Dependency graph today and the cuts

`battalion-host` is one 23k-line crate. `battalion-desktop` and `battalion-android` depend on it (and on `battalion-ssh`); the
host depends on keystore. Inside the host the modules call each other directly: `armory` -> `net`, `collsync`, `keyvault`,
`paths`; `caps` -> every capability. Cuts, in order of need:
1. `Dispatch.caps` is a fixed `Vec<Arc<dyn Capability>>` built once. Make it a registry whose entry can be repointed (the swap point).
2. `armory/pcsource.rs` mixes Network (TLS client), Devices (pairing), Notifications (notices) and Sync. Notices leave first.
3. Notices are produced and consumed by direct calls in desktop `events.rs` and Android `notices_jni.rs`. They become `notify.post`
   calls and a `notice` event on the bus.
4. Modules never import each other: a guard test (like `no_engines_first_party.rs`) fails the build on `use crate::<other module>`.
Crates are NOT split yet ("start big, split later"): the module boundary is a trait + a manifest first, a crate boundary later.

## 3. The bus

The COMPASS bus = the `Capability` call table + `Events`, promoted from "apps call the OS" to "everything calls through it":
`call(caller, "<prefix>.<verb>", args) -> Result<Value, CapError>` and `subscribe(kind)`. A module is a `Capability` plus a
manifest. Modules call other modules only through `Dispatch::call` with caller = module id. Values are JSON (already the
wire type), so a module in wasm and one in Rust look the same. Timeouts, caller id and the permission check stay as today.

## 4. Runtime per platform

| Runtime | Where | Hot swap of NEW code | Notes |
|---|---|---|---|
| R0 in-process trait object | all | no (rebuild) | the step-0 fallback, and how every module runs today |
| R1 WASM (core wasm, JSON in/out ABI) | all | yes | the lead. Engine as first chosen: wasmi (interpreter, pure Rust, no JIT); the code now uses **wasmtime** (section 11), wasmi is the fallback |
| native dylib | desktop only | yes, desktop only | rejected: Android forbids loading downloaded native code; breaks "one artifact" |

Why wasmi over wasmtime: Android W^X/SELinux policy blocks the JIT on some devices and wasmtime adds ~10 MB; the first modules
(notices, sync glue) are not CPU-bound. The ABI is deliberately core-wasm (`alloc`, `call(ptr,len)->ptr`, host imports `bus_call`,
`log`, `now`) so a later swap to wasmtime or to a browser-native engine changes no module. Component-model/WIT is rejected for
now: wasmi does not run it and the JSON bus already is the contract. Cost: one hand-written ABI of ~6 functions.
Android: the engine runs inside the Rust lib (`battalion-android`); modules are files in the OS home, loaded with no JNI.
Browser UI: modules run in the OS core (Rust); the page reaches them over the same frame calls as today.

**ABI as built (MOD-HOSTCALL-1, additive).** Exports `memory`, `alloc`, `call`, optional `health`, `export_state`,
`import_state` (`modules/wasm.rs`), and ONE optional import `battalion.host_call(ptr: i32, len: i32) -> i64`: the request
`{"cmd","args"}` is at ptr; the host writes the answer `{"ok": value}` or `{"err": {"code","message"}}` into the guest's memory
through the guest's own `alloc` and returns `(ptr << 32) | len`, the same packing as `call`. A module that imports nothing loads
as before; any other import is refused at load. The `log`/`now` imports named above were not built: both are host calls if a
module ever needs them.

## 5. Manifest (`module.json`, next to the `.wasm` or beside a built-in)

`{ id, version, category (one of the 8), provides:[{api:"bos.notices", version:"1.0.0", oldest:"1.0.0"}], requires:[{api,version}],
runtime:"wasm"|"builtin", entry:"notices.wasm", state:{version:1}, permissions:[...], signature }`. `provides`/`requires` use
the existing `ApiRequire`/`OsApi` types and `compat::check`. Signature: the Armory's ed25519 `sig.rs` chain with the OS key;
modules are signed in the same feed as the OS. An unsigned or mismatching module is refused at load and never replaces a running one.
New `OS_APIS` entries are added per module API (one guard test already keeps permissions and APIs one-to-one).

## 6. Hot-swap protocol (host side, `ModuleHost`)

1. Fetch+verify the new module (signature, `requires` satisfiable by live modules, no live consumer's range broken).
2. Instantiate it beside the old one; call `init`.
3. Quiesce: new calls to the prefix wait in a bounded queue (`modules.swapQueue`, `modules.swapWaitMs`, os.json settings);
   in-flight calls finish (`modules.drainMs`).
4. State: old `export_state()` -> opaque bytes (version-tagged) -> new `import_state()`. A module with no state skips it.
5. Health: new `health()` plus the manifest's canary call. Fail -> drop the new one, release the queue to the OLD one. Nothing was lost.
6. Switch: repoint the registry entry, release the queue.
7. Rollback window (`modules.rollbackMs`): the old instance stays loaded; an error rate over `modules.maxErrors` or a trap in the window repoints
   back (state exported from the new one if the old accepts its version) and marks that version bad (not retried).
Everything that can fail leaves the old module serving. Every number above is a setting, per the project rule.

## 7. Apps and the store

An app already declares `requires` (APP-COMPAT-1). Unchanged: it names APIs, never modules. The host maps API -> provider module.
If no live module provides the range, Packages looks it up in the feed (a module is a package kind `module`), downloads and
verifies it, installs under `<home>/modules/<id>/<version>/`, loads it, and the app runs; a missing one yields the existing
"needs" compat status. An OS update can carry new module versions: the modules update live, only the shell/host binary needs
`osupdate`'s restart. That is the "car keeps moving" gain.

## 8. Migration order

1. **Notifications** (this ticket's step 1): smallest API (post, list, ack, a `notice` event), little state (a queue on disk),
   spread over 4 places so the cut is useful, and a swap is visible (a notice still arrives mid-swap).
2. Sync (`collsync` is already a pure library; state = journal on disk, handover = nothing: it re-reads files).
3. Packages, Devices, Storage, Security (late: everything calls it), Network, Shell services (needs the window bridge; last).

## 9. Phase 2 plan (owner order)

- `battalion-host::modules`: `Module` trait, `ModuleHost`, manifest, registry-backed `Dispatch`, swap and rollback, guard test for no cross-imports.
- A `notices` module extracted end to end (built-in R0 plus the same module compiled to wasm), desktop and Android callers moved to the bus. No behaviour change.
- Tests: unit tests for swap, drain, bad-health rollback, trap rollback, signature refusal; one wasm artifact loaded by the desktop host and by the android lib's host code.
- Separate build on branch os-modules-1 under a sandbox BATTALION_HOME (never the owner's) plus the Android emulator. Then QA ticket OS-MODULES-QA-1.

## 10. Decisions the architect made (owner may override in the morning)

- Reuse `Capability`/`Dispatch`/`OS_APIS` as the bus, not a new one. Cheap to reverse.
- core-wasm JSON ABI on **wasmtime** (the code uses wasmtime; section 11 amends the first pick, wasmi stays the fallback), not WIT. EXPENSIVE to reverse once third parties ship modules: the ABI freezes at the first release. Keep it at ~6 functions.
- Not splitting crates yet. Cheap to reverse.
- Notifications first, Sync second.

## 11. Prior art: Infantry AI's plugin host, and what we may reuse (PM review 2026-12-10)

Infantry AI (separate repo, Apache-2.0) has `infantry-plugin-host` (wasmtime 50, component model, WASI 0.2, grants as linker
entries, a breaker `Guard`, hot swap where the old version drains in a retire thread) and `infantry-plugin-wit` (a frozen,
additive-only ABI). Same ideas as section 6; its host is the proof that drain-swap works with wasmtime.
- **Licensing:** its crates are Apache-2.0, wasmtime is Apache-2.0 WITH LLVM-exception, wasmi is MIT/Apache-2.0. BOS core is
  MPL-2.0. Apache-2.0 code may be included in an MPL-2.0 work (keep the notices and SPDX headers; the file stays Apache-2.0).
  So reuse is allowed on licence. Not allowed on dependencies: `infantry-plugin-host` depends on `infantry-core` (its event bus,
  settings) and the Infantry WIT world; BOS must not depend on the Infantry repo. So: copy ideas and small pieces
  (the retire/drain thread, the strike/cooldown guard shape), never the crate. No path or git dependency on Infantry.
- **Runtime, after PM approval:** the lead is wasmtime (same engine as the prior art; component model optional). The Android
  question becomes the spike the PM approved: wasmtime's Pulley interpreter or `.cwasm` precompiled per target, no JIT. If the
  spike fails (size, W^X), the fallback is wasmi (section 4). The ABI in section 4 (core wasm, JSON in/out, six functions)
  works on both, which is why it was chosen; this keeps the engine swappable behind it. Section 10's wasmi line is amended: the
  lead engine is wasmtime pending the spike, wasmi the fallback; step 0 (trait objects, `modules/`) is built and tested.
- **Approved by the PM:** Notifications first, the bus as `Capability`/`Dispatch` (the "Bus::call" of the Infantry doc is
  `Dispatch::call` here), WASM lead with trait-object step 0, the Android Pulley/.cwasm spike.

## 12. Phase 2 results (2026-12-10, branch os-modules-1)

Built and proven: `battalion-host::modules` (Slot/SwapCap, swap with drain, state handover, health, rollback window, trap and
fuel handling), the `notices.` module, the phone's PC-notice fetch/ack on the bus (`armory/pcnotices.rs`, `notices_jni.rs`), the
`module.json` manifest and signed loader (`armory/modloader.rs`, `sig::verify_dual`), the `bos.notices` API entry, and a
wasmtime runtime behind cargo feature `wasm` (`modules/wasm.rs`: core-wasm JSON ABI, fuel and memory caps).

Android spike: wasmtime's Cranelift JIT builds for x86_64 and aarch64 Android and RUNS on the x86_64 emulator (API 36): the
5 wasm tests pass there, and the module bytes hash the same as on Windows (one artifact). So Pulley / `.cwasm` is NOT needed for
that target; it stays the fallback for a device whose policy denies executable memory. Not verified: a real ARM phone (only the
aarch64 build compiles; no arm device or emulator was available).

Not done: the PC side's queue (`pcrepo/notices.rs`, producers `approvals.rs`, `collections.rs`) still calls its queue directly;
the real notices module as a `.wasm` file; wiring `ModuleHost` loading from `<home>/modules` into the desktop and Android start-up;
the full-app sandbox run (BATTALION_HOME) and its swap proof; the OS-feed carrying module versions. The `wasm` feature is off
by default, so no shipped build changes yet.

## 13. Slots and settings added after step 7 (backend follow-up)

| Prefix | Served by | Notes |
|---|---|---|
| `pcqueue.` | compiled-in `QueueModule` (`armory/pcrepo/noticebus.rs`) | The PC's per-device notice queue (push, pending, ack, queued, drop_device, clear). Producers and the server's fetch/ack call the slot, so a version swap keeps what is waiting. |
| `pcnotices.` | compiled-in 1.0.0 (`armory/pcnotices.rs`) or a signed wasm from `<home>/modules/pcnotices/<ver>/` (`modules/pcnotices`) | The phone's fetch/ack of PC notices: `pcnotices.fetch {pcs}`, `pcnotices.ack {pc, ids}`, `pcnotices.pending`. Permission `os.pcnotices` (the OS shell only). The wasm reaches the PC only through the granted host call `pclink.call` (14.3); state = what was fetched and not acked, handed over on a swap either way. |
| `notices.` | compiled-in 1.0.0 or a signed wasm from `<home>/modules/notices/<ver>/` | The OS notification store: `notices.post`, `notices.list`, `notices.ack`. Capped by `limit` (default 500, oldest first). |
| `modules.` | `ModulesCap` (permission `os.modules`, no app manifest can name it) | `modules.status`, `modules.swap`, `modules.rollback`. |

**Step 4(b), decided (superseded for `pcnotices.` by MOD-PCNOTICES-2, 14.3: a wasm version now exists on `pclink.call`; the built-in stays the fallback).** `pcnotices.` and `pcqueue.` stay built in. Every notice the PC queue takes (`NoticeBus::push`, which every
producer goes through) is also posted to `notices.post` (`PcRepo::mirror_notices_to`, `limit` = setting `notices_per_device`), so the
store holds what the OS shows whichever version serves it, and a swap of either slot loses nothing. No new trust surface: a wasm
`pcnotices.` would need host imports (`host.http`), which is not built; if it is, it needs a threat note here first.

**Setting `modules.watchMs`** (default 2000, 0 = off): how often the running OS looks in `<home>/modules` for a newer version
that verifies under the OS key and swaps it in live (`modhost::watch`). A refused folder logs a `not loaded (...)` line and
changes nothing; a version that was rolled back is not tried again.

**Test helper.** `scripts/install-os-module.ps1` builds `modules/<id>`, signs it with the local test key and drops it into a
sandbox instance home (it refuses any path that is not a sandbox instance). `-Feature v2|bad` picks the 1.2.0 or the trapping
build, `-Tamper` and `-NoSign` make the folders the OS must refuse. Android: `scripts/android-dev-build.sh --wasm` (cargo
feature `battalion-android/wasm`).

**Step 5 (host side, done).** `modhost::install_module` stages a module's files in `<home>/modules-staging`, verifies them under the OS key
(`load_signed`) and only then moves them to `<home>/modules/<id>/<version>`, so the watcher never sees an unsigned or half-written
folder. `lay_down_bundled` does this at first start for the modules the OS carries; `install_from_index` does it for the OS feed's
`{"modules":[{"manifest","wasm","sig","pq"?}]}` list with an injected `fetch` (one bad entry never stops the rest). NOT built yet: the
HTTP fetch in the Packages module; call `install_from_index` from there.

**Step 5 (CI side, done).** `packaging/build-modules.ps1` builds each module (`modules/<id>`, wasm32), signs `module.wasm` with the OS
key (the Tauri signer, the MSI's key and password, decoded to the minisign text the OS verifies), checks it against the OS public key
(`packaging/verify-minisig.mjs`) and writes `<bundled>/modules/<id>/<version>/{module.json,module.wasm,module.wasm.minisig}`,
`modules-index.json`, and the same file under a flat name (`<id>-<version>.wasm` + `.minisig`). `release-os.ps1 -Wasm -Bundled
<folder>` lays `modules\` into the MSI as `bundled\modules\` (refused without `-Wasm`) and writes the feed's `modules` list
(`{id, version, manifest, wasm, sig, sha256}`, the urls next to the MSI's); `release-suites.ps1 -Wasm` passes it through. The
`os-desktop-release` workflow input `wasm` runs both and its dry run checks every MSI carries `bundled\modules` with signatures;
`android-release` input `wasm` builds the APK with the runtime (the phone does not carry the module file yet). At start the desktop
calls `lay_down_bundled` on `<exe dir>/bundled/modules` before `boot` (`battalion-desktop/src/host.rs::module_caps`).

## 13. Module test key (OS-MODULES-2)

Test modules are signed with a QA key. The OS trusts it only when the home is a test home AND the build is debuggable (a debug
build, or one built with `BOS_DEBUGGABLE=true`, which the android-release `debuggable` input sets and never with publish=true).
Sources, first hit wins: env `BATTALION_MODULE_TEST_KEY`; os.json `{"modules": {"testKey": "<public line>"}}`; the text of the
`test-home` marker file (a phone app cannot get an env var). A release build ignores all three, and a normal home ignores them in
every build. A wrong-key and a tampered module stay separate refusals.

## 11. Persisted module state (OS-MODULES-3)

A module's state survives an OS restart, not only a live swap. Generic: the host does it for any `Slot`, it knows no module.
- **Where:** `<home>/module-state/<module id>/state.bin` (`Paths::module_state`), per module id and never per version, so a swap
  and a restart find the same file. The bytes are exactly what `export_state` returns (opaque, self-versioned by the module).
- **Read:** `Slot::persist(path)` hands an existing file to the serving module's `import_state` at start (before `boot` looks
  for a newer signed version, which then takes the state over by the normal swap). A file the module refuses is logged and left alone.
- **Written:** after a successful call whose state changed (skipped if the bytes are equal), at most every `modules.stateWriteMs`
  (default 500; 0 = every change); at every swap (the state handed over); at `Slot::flush` and when the slot is dropped (shutdown).
  A crash loses at most the changes of one window. Writes are atomic (temp file, rename).
- **Limit:** `modules.stateMaxBytes` (default 1 MiB). A bigger state is not written and a log line says so; the live module keeps working.
- **First user:** `notices_slot` calls `persist`; the notices module is unchanged.

## 14. OS-MODULES-4: the whole series (inventory, verdicts, order, Sync, tickets)

Ticket 3d20a8b2. Design only, on local branch `os-modules-plan` from `os-modules-3` 86682b2. It builds on sections 1 and 8 (the
first 8-module map and order) and replaces neither: section 1 grouped the code by *category*; this section gives every part a
*verdict* (module, host, later), a bus prefix, the state it hands over, and the runtime fit. Owner plan (2026-12-10): cover every
module first, then ONE end-to-end QA and ONE local-repo publish at the end of the series, not per ticket.

### 14.1 What a module can do today (the constraint behind every verdict)

- **The swap point is a `Slot`** (`modules/mod.rs`): prefix, optional permission, `Module` trait (`call`, `init`, `health`,
  `export_state`/`import_state`), drain, health gate, rollback window, bad-version list, and since OS-MODULES-3 a persisted
  state file (`<home>/module-state/<id>/state.bin`, `modules.stateWriteMs`, `modules.stateMaxBytes`).
- **Live slots today:** `notices.` (built-in 1.0.0 or signed wasm), `pcqueue.` (built-in), `pcnotices.` (built-in), plus the
  host's own `modules.` control cap.
- **A wasm module has NO host imports** (`modules/wasm.rs`: "it must import nothing"). It can only compute over the JSON it is
  given and its own memory. So any part that touches the network, files, a timer or another part can be a *built-in* slot now
  (swappable by an OS update, state handed over), but becomes *live-swappable new code* only after one generic host addition:
  **the host call** (14.3, ticket MOD-HOSTCALL-1). That is the main dependency of the series.
- **Not built yet** (from sections 2 and 12): the guard test "modules never import each other"; the phone carrying the bundled
  module files; the HTTP fetch of the OS feed's `modules` list (`install_from_index` has no caller); cargo feature `wasm` is off
  in every shipped build.

### 14.2 Inventory and verdicts

Paths are `crates/battalion-host/src` unless another crate is named. "Built-in slot" = R0 `Module` in a `Slot` (swaps on an OS
update, state handed over, callers on the bus); "wasm" = signed `.wasm` swapped live. Order = the wave in 14.4 (H = host, L = later).

| # | Part (code) | Verdict | Bus prefix | State to persist / hand over | Runtime fit | Order |
|---|---|---|---|---|---|---|
| 1 | Bus: `caps.rs` (`Capability`, `Dispatch`, `Events`, `CapsServer`, `authenticate`) | HOST | (all) | none | the bus itself; swapping it would need a bus under it | H |
| 2 | Loader + swap: `modules/`, `modhost.rs`, `armory/modloader.rs` | HOST | `modules.` | bad-version list | can't swap the swapper | H |
| 3 | Trust root: `armory/sig.rs`, `armory/trust.rs`, `armory/devicekey.rs`, `keyvault.rs`, `battalion-keystore` | HOST | `keystore.` | vault files | holds keys and decides what is trusted; a bad version could sign or leak anything | H |
| 4 | Updater + safe start: `armory/osupdate.rs`, desktop `osupdate.rs`/`update_helper.rs`/`auto_update.rs`, android `selfupdate.rs`, `boot.rs`, desktop `instance.rs`/`home_guard.rs`, `armory/recover.rs`, `firstrun.rs` | HOST | (os_* commands) | boot record | must work when every module is broken; it is the way back | H |
| 5 | Disk primitives: `paths.rs`, `store.rs` (atomic write), `lock.rs`, `journal.rs`, `state.rs` | HOST | none | n/a | used by the host itself, below the bus | H |
| 6 | File gate: `fs.rs` + `battalion-fs`, `roots.rs`, `appfiles.rs`, `tools/fs-service` | HOST | `fs.` (frame calls) | none | the one place paths are checked; modules reach files only through it | H |
| 7 | Network gate: `net.rs` (`NetCap`, grants, origin prompt), `tls.rs` (crypto provider), `armory/net.rs` (capped download) | HOST | `net.` | grants file | the one place a socket opens; modules reach the network only through it | H |
| 8 | PC link transport + mesh: `armory/pcsource.rs` `pc_call` (pinned TLS 1.3, device bearer, endpoint order, PC-TAILNET overlay), `armory/pcrepo/server.rs`, `pcrepo/tls.rs`, `pcrepo/peers.rs` | HOST | new `pclink.call` (14.3) | lastOk endpoint | holds the device bearer and the pinned cert: trust + network gate. "mesh" = these Tailscale endpoints; there is no separate mesh code | H |
| 9 | Pairing: `armory/pcrepo/pairing.rs` | HOST | (os_* commands) | devices.json | trust root: decides who is a device | H |
| 10 | Auth: `caps::authenticate`, `caps::granted_permissions`, desktop `access.rs`, `session_lock.rs` | HOST | none | none | the permission check runs before any module is reached; no "auth" module exists in code | H |
| 11 | Processes: `supervisor.rs`, `process.rs`, `job.rs`, `worker.rs`, `appenv.rs`, `win32.rs`, `applog.rs`, `armory/exit.rs` | HOST | (os_* commands) | per-app worker state | native processes and OS handles; wasm cannot own them | H |
| 12 | Pages: `uiport.rs`, desktop `serve.rs`, `sdk.rs` (served libraries) | HOST (sdk: LATER) | none | port map | loopback servers and interception; `sdk.rs` libraries could later be module assets | H / L |
| 13 | Shell: desktop `windows.rs`, `native*.rs`, `os_window.rs`, `win_calls.rs`, `front.rs`, `tray_apps.rs`, `shortcuts.rs`, `badge.rs`, `lowmem.rs`, `webview2.rs`, `commands.rs`, `frame_calls.rs`, `events.rs`, android `shell_jni.rs` | HOST | (Tauri commands) | window table | Tauri/OS-window coupled. Its split is DETACH-1's job (4b0e880a), not this series | H |
| 14 | Terminal: `terminal.rs`, desktop `terminal_win.rs` | HOST | `terminal.` | sessions | ConPTY handles | H |
| 15 | Logs: `oslog.rs` | HOST | none | n/a | must work when modules don't | H |
| 16 | Install engine: `armory/install.rs`, `update.rs`, `remove.rs`, `package.rs`, `pack.rs`, `folder.rs`, `bundled.rs`, `dev.rs`, `armory/mod.rs` core | HOST | `armory.` (os_armory_*) | journal | journaled multi-step disk work + signature check; a bad version could brick every app. Policy above it is a module (#22) | H |
| 17 | **notices** `modules/notices.rs` | MODULE (done) | `notices.` | notice list (persisted, OS-MODULES-3) | wasm, no host calls | done |
| 18 | **pcqueue** `armory/pcrepo/noticebus.rs`, `pcrepo/notices.rs` | MODULE (built-in, done) | `pcqueue.` | per-device queue | wasm-able as is (pure queue); its disk file moves to `Slot::persist` | 1 |
| 19 | **openwith** `openwith.rs` (`candidates`, `decide`, `Defaults`) | MODULE | `openwith.` | per-extension defaults (today `openwith` defaults file) | wasm, NO host calls: the host passes the manifests' `fileTypes` in the args. First pure wasm module after notices | 1 |
| 20 | **schedule** `schedule.rs` (`ScheduleCap`, `Schedules`) | MODULE | `schedule.` | registered wakes (in memory today; handed over on swap, not persisted, so no behaviour change) | built-in first; the timer thread and the waker stay host and call `schedule.due` each tick; then wasm (pure) | 1 |
| 21 | **pcnotices** `armory/pcnotices.rs` | MODULE (built-in + wasm, done) | `pcnotices.` | fetched-not-acked list (`Slot::persist`) | wasm after `pclink.call` (decision 4(b) in section 13 said: needs a threat note first; 14.3 is that note) | 2 |
| 22 | **catalog / packages policy** `armory/catalog.rs`, `sources.rs`, `info.rs`, `switch.rs`, `origin.rs`, `localrepo.rs`, `autoupdate.rs` (policy), the "Your PC" source half of `pcsource.rs`, desktop `sources.rs` | MODULE | `catalog.` | offline feed cache, source list, auto-update choice | built-in first (feeds fetched by host); wasm after `net.` via host call. The install engine (#16) stays host and is called with a decided version | 3 |
| 23 | **sync** `collsync/*` (engine, file, serve, migrate, rev, keep, synclog), `armory/pcsync.rs`, `armory/pcrepo/collections.rs` (the PC routes' logic), desktop `sync_cmds.rs`, android `collsync_jni.rs` | MODULE (hardest, 14.5) | `sync.` | link state + bookkeeping already on disk under `<home>/sync/`; slot state = only the in-round journal (14.5) | built-in first; wasm after the host call gives it `syncfs.` and `pclink.call` | 2 (built-in), 3 (wasm) |
| 24 | collections registry `collections.rs` | HOST helper | none | none (derived from manifests) | 100 lines, pure, fed to `sync.` as an argument (like `set_collections_source` today) | H |
| 25 | per-app store `appstore.rs` (`os_store_*`) | MODULE | `store.` | none in the slot: the data stays in each app's folder through the file gate | built-in; wasm needs `fs.` host calls. Low value per risk | L |
| 26 | app actions `armory/actions.rs` (CAL-AGENT-1) | MODULE | `actions.` | none | needs calls into app workers (process host); after DETACH-1 | L |
| 27 | remote approvals `armory/pcrepo/approvals.rs` (REMOTE-APPROVE-1) | LATER | `approvals.` | pending approvals | touches personal installs (trust); revisit after #22 | L |
| 28 | personal apps `armory/personal.rs` | LATER | (os_* commands) | pending installs | holds a trust decision (agent-built apps); keep in host for now | L |
| 29 | tools path `tools.rs`, `userpath.rs` | LATER | `tools.` | none | writes the user PATH and a bin folder (OS side effects); low value | L |
| 30 | SSH `battalion-ssh`, desktop `ssh_caps.rs` | LATER | `ssh.` | tunnel pool | needs raw sockets + the keystore signer; a host-call ABI for streams is out of scope | L |
| 31 | cross-root copy `xfer.rs` | LATER | (fs frame calls) | none | needs file + ssh streams | L |
| 32 | android `notices_jni.rs` | HOST adapter | none | none | JNI glue; already calls `pcnotices.`/`notices.` over the bus | H |

Not OS parts (searched, not found in the host): **calendar** (an app; the OS only has CAL-AGENT-1 app actions, #26),
**services** (an app in its own repo since SVC-APP-1; `services.manage` is a retired permission), **auth** and **mesh** (no code
of those names; they are #10 and #8). **files**, **updater**, **armory** are split over host rows and #22 as above.

**Minimal core after the series** (the chassis): rows 1-16, 24, 32. Everything an app *uses* as an OS feature, notices, queue,
open-with, wakes, sync, catalog, is a slot.

### 14.3 The shared host addition: the host call (needed by Sync, pcnotices, catalog, store)

Options weighed:
- **A. One generic import `host_call(ptr,len) -> i64`** (JSON in, JSON out) routed to `Dispatch::call` with caller = the module
  (`module:<id>`, permissions = its signed manifest's `permissions`). Network and files arrive as ordinary host caps (`net.`,
  `syncfs.`, `pclink.`), gated like an app's call. One function added to the six-function ABI; additive, so old modules still load.
- B. Typed imports per need (`http_fetch`, `file_read`...). Faster, but the ABI grows with every module and freezes at the first
  release (section 10). Rejected.
- C. Component model / WIT with WASI. Clean types, but it is the runtime question the owner still holds (Q1) and WASI hands out
  file/socket handles, a wider gate than the bus. Rejected for this series.

**Choice: A.** Rules it brings (all settings, cheapest default): `modules.hostCallMs` (per-call timeout), `modules.hostCallsPerCall`
(fan-out cap); a module may not call its own prefix (re-entry deadlock with the drain gate); a module may not call `modules.`,
`keystore.` or anything with a privileged permission (`trust.rs` list) unless the OS key signed it AND the manifest names it. The
calls a module makes are logged per module id (`oslog`).

New host caps it needs (thin, in the host, behind existing gates):
- `pclink.call {pc, method, path, body}`: `pcsource::pc_call` exposed. The device bearer never leaves the host; the module sees
  status + JSON body only. Used by sync (phone side), pcnotices, catalog's "Your PC" source.
- `syncfs.*` (read, write, list, append, rename) scoped to two roots only: `Collections/` under the Files root and `<home>/sync/`.
  Atomic writes via `store::write_atomic`. Used by sync. A general `fs.` for modules (store, #25) is later.
- `net.fetch` already exists; a module caller gets grants from its manifest (no person to prompt), checked against the same
  `Grants` origin rules.
Threat note (asked for by section 13 decision 4(b)): a hostile *signed* module could read/write any collection record and the
sync bookkeeping, and talk to the paired PC as this device. It cannot read keys, pair, install apps, open a raw socket, or reach
any file outside the two roots. Signing (Q2) is therefore the real gate.

**As built (MOD-HOSTCALL-1, `crates/battalion-host/src/hostcall.rs`).**
- The import goes to `HostBus::call`, which hands it to the same `Dispatch` as an app's call with caller `module:<id>`. The
  permissions of that caller are the signed `module.json` `permissions` (new optional field) AND the grants of that module id,
  kept by the OS in `<home>/state/module-grants.json` and changed only through `modules.grant {id, permissions}`,
  `modules.revoke {id, permissions?}`, `modules.grants` (on `modules.`, permission `os.modules`, so only the OS shell). A revoke
  applies to the next host call. A missing piece answers `permission` with which one is missing ("does not declare" / "was not
  granted"). Grant policy: see "Grants (MOD-PCNOTICES-2)" below.
- **Grants (MOD-PCNOTICES-2, a default the owner reviews).** A module that is BUNDLED with the OS and signed with the OS key is
  granted, at lay-down (`modhost::lay_down_bundled_with`, only when that version is newly installed, so a revoke stays revoked),
  the non-privileged permissions its signed `module.json` declares; `module-grants.json` records `"sources": {id: "bundled"}`
  (`modules.grants` shows it). Every other module (the feed's `install_from_index`, a dropped-in folder) gets NO automatic grant and
  needs `modules.grant`. A privileged or forbidden permission is skipped at lay-down and logged, never granted. A module whose
  declared permissions are not all granted (or that declares one no module may hold) is REFUSED at the swap
  (`HostBus::check_declared`): the serving version, the compiled-in one included, stays, and the reason names the missing grant.
- `pcnotices.` as wasm: `modules/pcnotices` (permission `pclink`, nothing else). The host passes the paired PCs' `id` and `name` in
  `pcnotices.fetch` (no key, certificate or endpoint leaves the host); the module GETs `v1/notices` and POSTs `v1/notices/ack`
  through `pclink.call`. A PC that is offline, unpaired or refuses is skipped; a missing permission fails the call (`permission`),
  which counts toward the slot's rollback. Not bundled by default: the compiled-in version serves until a signed module is
  installed and granted. The `notices.post` mirroring of the PC queue (`PcRepo::mirror_notices_to`) is on the PC side and unchanged.
- Never a module's, whatever it declares or is granted (`modules.grant` refuses them too): `keystore`, `ssh`, `terminal`,
  `process.spawn`, every `os.*` and every privileged permission (`PRIVILEGED_PERMISSIONS`). Refused before the dispatch: the
  module's own prefix, `modules.`, `keystore.`, and `net.request_origin` (no person to ask). The plan's "unless the OS key signed
  it AND the manifest names it" was NOT built: the stricter rule (never) holds until a module needs one of these.
- Bounds (os.json `modules`, cheapest defaults): `hostCallMs` 15000 (each host call runs on its own thread and is answered
  `timeout` after it; while a timed-out call of that module still runs, its next host calls answer `busy` at once, so a hung PC
  holds a module for at most one timeout and never piles up threads), `hostCallsPerCall` 256 (more answer `too-many`),
  `hostCallFuel` 1000000 (each host call, refused or not, costs this much of `wasmFuel`, so a spamming module traps out of fuel
  like a looping one and counts toward the slot's rollback), `syncfsMaxBytes` 16 MiB.
- `pclink.call {pc, method?, path, body?}` (permission `pclink`): `pcsource::pc_call`; answers `{status: 200, body}` or
  `{status, error}` for a non-2xx; `offline`, `unpaired`, `wrong-pc`, `refused` errors. The bearer never leaves the host.
- `syncfs.read|write|append|list|rename|exists|remove {root: "collections"|"sync", path}` (permission `syncfs`; `remove` since MOD-SYNC-2, files only): `Collections/` under
  the Files root and `<home>/sync/`. Plain relative segments only (no `..`, `.`, empty, absolute, drive, `:` stream); every
  existing component on the way is checked: a symlink is refused, and a junction / reparse point is refused when its real path
  leaves the root; `list` never shows a link; a rename stays in its root. Writes are atomic (`store::write_atomic`).
- Apps never reach `pclink.` or `syncfs.`: an app manifest cannot name those permissions (unknown permissions are refused).
- Not built here (follow-up for MOD-CATALOG-1): module grants for `net.fetch` origins. A module granted `net.user-origins`
  today holds the origins granted to `module:<id>` in `net/grants.json`, which nothing writes yet.
- Logged per module id (`oslog`): every refusal and error; a success only with `modules.logCalls`.

### 14.4 Order (by dependency and risk)

- **Wave 0, base (one ticket):** the "modules never import each other" guard; the phone lays down `bundled/modules` like the
  desktop; `pcqueue.` moves its disk file to `Slot::persist`. Small, unblocks the rest.
- **Wave 1, pure modules, no host calls:** `openwith.`, `schedule.`. Low risk, proves a module whose *caller* is the shell and one
  driven by a host timer.
- **Wave 2, the host call + the built-in Sync slot (parallel, no shared files):** MOD-HOSTCALL-1 (`host_call`, `pclink.`,
  `syncfs.`, module grants); MOD-SYNC-1 (Sync as a built-in slot, every caller on the bus, the round journal). Then `pcnotices.`
  as wasm (first real user of `pclink.call`, small).
- **Wave 3, wasm for the I/O modules:** MOD-SYNC-2 (Sync engine compiled to wasm on `syncfs.` + `pclink.`), MOD-CATALOG
  (built-in slot, then wasm on `net.fetch`; also gives `install_from_index` its fetch).
- **Wave 4, end of series:** feature `wasm` on in the release config (owner question Q4), ONE E2E QA, ONE local-repo publish.
- **Later (not in this series):** store, actions, approvals, personal, tools, ssh, xfer, sdk assets; shell split = DETACH-1.

Shared host additions: `pclink.call` serves sync, pcnotices and catalog; `syncfs.` only sync (kept narrow on purpose); `net.fetch`
module grants serve catalog and later store.

### 14.5 Sync in detail

**Boundary `sync.`** (one module, both sides, because they share the rev format, the decision table and the bookkeeping layout):
- phone/client verbs (today `pcsync.rs`): `sync.round {pc,slug,force}`, `sync.now {slug?}`, `sync.status`, `sync.request`,
  `sync.request_again`, `sync.not_now`, `sync.turn_off`, `sync.on_app_open`, `sync.local_change`, `sync.run_due`, `sync.on_notices`,
  `sync.resolve`, `sync.restore`, `sync.check_pc`;
- serving verbs (today `collsync/serve.rs` + `pcrepo/collections.rs`): `sync.serve.changes`, `.heads`, `.push`, `.keep`,
  `.resolve`. The PC's HTTPS routes stay in the host (`pcrepo/server.rs`) and become one-line forwards to these.
- one-time `sync.migrate {app}` (COLL-SYNC-8, `collsync/migrate.rs`).
Callers moved to the bus: desktop `sync_cmds.rs`, android `collsync_jni.rs`, the scheduler hooks (app open, notices), the PC routes.
Settings stay `sync` in os.json (read by the host and passed in), so a swap never resets them.

**State and the swap in the middle of a round.** The durable state is already on disk and atomic: `heads.json`, `journal.jsonl`
(PC), `revs/`, `peers/<peer>/<slug>.json` (link + cursor), `client.json` (consent). `engine::sync` saves the link per record
(`save_link`) and record files are written before heads. So a round cut anywhere is already *restartable*: the next round re-scans
and re-asks from the last saved cursor; a pushed record whose answer was lost comes back as the same rev and is a no-op. What is
NOT on disk is the in-flight round (which page, which pushes were sent). Options:
- A. **Swap at a round boundary only:** the slot's drain already waits for in-flight calls; `sync.round` is one call, so the drain
  waits for the round (bounded by `modules.drainMs`; a round longer than that makes the swap fail and the old version keeps
  serving, which is safe). Chosen for MOD-SYNC-1.
- B. A round journal handed over (`export_state` = `{pc, slug, cursor, sentPushIds}`) so the new version resumes mid-round. Needed
  only once rounds are split into many calls (wasm with host calls may yield between pages). Chosen for MOD-SYNC-2: rounds become
  resumable steps (`sync.step`), the round journal is the slot state (persisted, small), and the new version must accept the old
  journal's version or the swap fails at `import_state` (old one keeps serving).
Never handed over: the bookkeeping itself (it stays on disk, owned by the format, not the version). Rule for every future Sync
version: the on-disk format is versioned (`heads.json` `v`), a new version may *read* the old format and *write* the new one only
after a successful health; a downgrade (rollback) must read what the newer one wrote, so format changes ship in two steps
(read-both first, write-new one release later).

**What a bad version can damage** (and the guard for each):
- record files and revisions of every synced collection: overwrite or delete. Guard: tombstones + kept revisions
  (`max_revisions`, protected heads) make it recoverable; `syncfs.` cannot reach outside `Collections/` and `<home>/sync/`; a
  health canary does a dry round on a scratch collection before the switch.
- the PC's data, through `push`: the PC keeps revisions and conflicts both sides, so a bad phone version creates conflicts, not
  loss. Guard: the PC side's own version is separate (different device) and validates every doc (`check_doc`, `max_record_bytes`).
- the cursor/link state: worst case a full re-read (`reset`), costly but safe.
- consent (`client.json`): a bad version could mark a collection granted. Guard: consent is granted by the PC (`request` ->
  pending/granted on the PC side); the phone flag only caches the answer, so a forged flag moves no data the PC did not allow.
- the rollback window (`modules.rollbackMs`, `maxErrors`) catches a version that errors; a version that *silently* corrupts is only
  caught by the canary and by revisions. That is why Sync is wave 2/3, after the host call has proven itself on pcnotices.

**Phone vs desktop.** Phone: runs the engine as client (no journal), driven by app open / notices job / `sync_now`; background
runs come from the Android notice job (`PcNotices.kt` -> `collsync_jni`), which must call `sync.` through the same slot (one
version per process). The wasm engine runs on the phone with wasmtime (proven on x86_64 emulator, section 12; a real ARM phone is
unverified, Q1). Desktop/PC: serves (journal on) and also runs rounds if it links to another PC later. The two devices update
independently, so the HTTP wire (`/v1/collections/...`) is the compatibility contract, not the module version: a module may add
fields, never change their meaning, and `/v1/hello` advertises the collections capability as today.

**As built (MOD-SYNC-1).** The compiled-in 1.0.0 is `collsync::module::Sync` (beside the engine it wraps, like `pcqueue.`'s
`QueueModule`; a file under `modules/` may use only the bus). `modules::sync_slot(paths)` is ONE slot per home per process, so the
shell (`Host::sync_bus`, over the dispatch, permission `os.sync`), the phone's JNI (`collsync_jni`), the PC's routes
(`pcrepo/collections.rs`, now forwards to `sync.serve.{info,changes,heads,push,keep,resolve}`), the fs hook (`sync.local_change`) and
the migration (`sync.migrate`) all reach the same version. Extra verbs beyond the list above: `sync.conflicts`,
`sync.conflict_count`, `sync.deleted`, `sync.serve.info`. Swap at a round boundary: the slot's drain and queue wait are at least the
new setting `sync.swapWaitMs` (default 120000), so a swap asked mid-round waits for it and new calls queue; a round longer than that
fails the swap (`Drain`) and the old version finishes it. A PC route answers 503 while a call is refused `busy`. The module has no
state (`export_state` empty, no state file): the journal and every bookkeeping file stay on disk. Tests: `tests/modules_sync.rs`.

**As built (MOD-SYNC-2).** The engine as a signed wasm module, `modules/sync` (permissions `syncfs` and `pclink`), built from the
host's OWN engine source: `collsync/{types,engine,rev,keep,file,memory,canary}.rs` are included by path, so the module and the
compiled-in engine cannot drift. What changed in the host to make that possible: the types moved to `collsync/types.rs`; the file
replica runs on a `Disk` (`collsync::StdDisk` here, `syncfs.*` in the module); `now_ms` / `safe_id` have a wasm32 branch (the host
passes `now`; a test checks the id rule matches pcrepo's).
- **Resumable steps.** A round is `collsync::step` over a `Round` journal (phases start/pull/decide/keep/push/finish, at most one
  remote call each); `collsync::sync` = every step in one go, so the compiled-in rounds are unchanged (same tests). The round's
  link changes stay in the journal and reach the disk only at the finish, as before; a dropped journal leaves a cut round, which
  is restartable. The module answers `sync.step {pc, slug}` (`{done, phase|report, conflicts}`), `sync.dry`, `sync.journal`,
  `sync.abandon`. Its slot state is the round journal (`module-state/sync/state.bin`, persisted). A journal resumes only while the
  disk is exactly as its last step left it (heads and link); otherwise it is dropped and the round starts over.
- **Journal formats.** 1 (`{"v":1,"rounds":{"<pc>/<slug>":..}}`, 1.1.0) and 2 (`{"v":2,"rounds":[..],"compat":<format 1>}`,
  feature `v2`). A version reads every format it knows, else the `compat` copy, else refuses at `import_state` (the swap fails,
  the old version serves). So an upgrade reads the old journal and a rollback reads the new one.
- **The slot's adapter** (`Slot::set_adapter`, a generic seam: the owner of a slot wraps every version loaded from a file; `modhost`
  applies it). For `sync.` it is `collsync::module::Stepped`: the policy around a round (back-off, PC check, consent, Settings > Sync,
  the PC's `serve.*` routes, the migration, conflict picks) stays the compiled-in code and is the fallback for every call the module
  does not serve; it drives the module's steps for the data part (`pcsync::RoundEngine`, compiled-in = `pcsync::Builtin`) under the
  replica lock, bounded by the new setting `sync.maxStepsPerRound` (10000); the settings (os.json `sync`) are read by the host and
  passed in; a trap inside a round answers the round with that error, so it counts toward the rollback.
- **Canary.** `Stepped::health` (the swap's health gate, after the journal is handed over): the module's own `health`, then a dry
  round (`sync.dry`) of a fixed scratch script (every row of the decision table, three rounds) on the in-memory replica and remote,
  while `HostBus::hold_read_only` lets that module only `syncfs.read|list|exists`. Its answer must equal what the compiled-in
  engine computes (`module::canary_expected`, pinned by a host test). Any difference or refusal fails the swap; the old version
  (wasm or compiled-in) keeps serving.
- On-disk format: unchanged (same `file.rs`), so no read-both/write-new step was needed in this ticket.
- Not built here: the module is not bundled (`build-modules.ps1 -Ids` unchanged), so the compiled-in 1.0.0 serves until a signed
  `sync` module is installed and granted; the module runs the phone (client) side only, the PC keeps serving with the compiled-in
  code. Tests: `tests/modules_sync_wasm.rs`, the collsync unit tests.

### 14.6 Ticket breakdown (one implementation ticket per module or small group)

Every ticket: local branch from the previous one in the series (starting at `os-modules-3`), SCOPED tests only (its new tests, the
existing tests of the area, `cargo check -p battalion-host -p battalion-desktop` and with `--features wasm`; android `cargo check`
for the target when the ticket touches it). No E2E, no emulator, no publish per ticket.

1. **MOD-BASE-1 (wave 0).** Goal: the series' base. Steps: guard test `modules_never_import_each_other` (a module file under
   `modules/` or a slot module names no other module's path); android start lays down `bundled/modules` (same call as desktop
   `module_caps`); `pcqueue.` state via `Slot::persist` with a one-time read of the old queue file. Done: guard green, the
   pcqueue tests and `modules_bundle.rs`/`modules_live.rs` green, an old queue file is read once. Tests: `cargo test -p battalion-host modules noticebus pcrepo` + the new guard.
2. **MOD-OPENWITH-1 (wave 1).** Goal: `openwith.` slot (built-in 1.0.0 + the same code as wasm). Steps: `Module` around
   `candidates`/`decide`/`Defaults`, host passes manifests' `fileTypes`; defaults in `Slot::persist` (one-time import of the old
   file); callers in desktop/android go through the slot; no new OS API entry (open-with stays part of the existing page calls).
   Done: existing `tests/openwith.rs` green unchanged, swap test keeps defaults. Tests: `openwith.rs`, `modules` unit tests.
3. **MOD-SCHEDULE-1 (wave 1).** Goal: `schedule.` slot. Steps: timer thread + waker stay host and call `schedule.due {now}`;
   wakes handed over on swap; settings `schedule` unchanged. Done: `schedule.rs` tests green, a swap keeps every registered wake.
4. **MOD-HOSTCALL-1 (wave 2).** Goal: the generic host call (14.3). Steps: wasm import `host_call`, caller `module:<id>` with
   manifest permissions, `modules.hostCallMs`/`hostCallsPerCall`, no self-prefix, privileged list refused; new host caps
   `pclink.call` and `syncfs.*` (two roots); module grants for `net.fetch`; ABI doc in section 4 updated (additive). Done: wasm
   unit tests for each refusal (own prefix, privileged, outside root, timeout), an old no-import module still loads.
5. **MOD-SYNC-1 (wave 2, parallel to 4).** Goal: Sync as a built-in `sync.` slot. Steps: `Module` over `collsync` + `pcsync`
   (verbs 14.5); move `sync_cmds.rs`, `collsync_jni.rs`, the scheduler hooks and the PC routes to the slot; swap only at a round
   boundary (drain); settings passed in. Done: `collsync/tests.rs`, `pcsync_e2e.rs`, `collections_sync_e2e.rs`, `pcrepo.rs` green
   unchanged (these are the area's existing tests, run scoped), a swap during a long round fails cleanly and the old version
   finishes it. No wire change.
6. **MOD-PCNOTICES-2 (wave 2, after 4).** Goal: `pcnotices.` as wasm over `pclink.call`. Done: `pc_notices_e2e.rs` green with the
   built-in and with the wasm version (in-process, no device).
7. **MOD-SYNC-2 (wave 3, after 4 and 5).** Goal: Sync engine as wasm. Steps: build `collsync` for wasm32 behind a `Replica` on
   `syncfs.` and a `Remote` on `pclink.call`; rounds as resumable `sync.step`s with the round journal as slot state; health canary
   = dry round on a scratch collection; on-disk format versioned read-both/write-new. Done: the same engine tests pass against the
   wasm build in-process, a swap between two steps resumes the round, a format downgrade reads.
8. **MOD-CATALOG-1 (wave 3, after 4).** Goal: `catalog.` slot (feeds, sources, resolution, auto-update policy); install engine stays
   host. Steps: built-in first, then wasm on `net.fetch`/`pclink.call`; give `modhost::install_from_index` its fetch through it.
   Done: `armory.rs`, `local_repo.rs`, `pc_source.rs`, `auto_update_e2e.rs`, `key_mismatch_update.rs` green unchanged.
9. **OS-MODULES-QA (update 063e46ea, wave 4, the ONE E2E).** New scope: one debuggable desktop build and APK (feature `wasm`) of the
   series head, sandbox homes only. Per module: live swap N -> N+1 while in use, a bad (trapping) version rolls back, a tampered
   one is refused, state survives swap AND restart (notices, pcqueue, openwith defaults, schedule wakes, sync round journal);
   Sync: phone<->PC round, swap the phone's sync mid-round, no record lost, conflicts kept; the restart checks 063e46ea already
   lists (2a-d, 3, 4) folded in. Logcat/os.log crash grep. Cleanup as written there.
10. **OS-MODULES-PUBLISH (wave 4, after 9 PASS).** Goal: ONE local-repo publish of the series build (LOCAL-REPO-1 folder, the
    owner's local repo, never D:), modules signed with the OS release key per Q2, `modules-index.json` in the feed. Done: the
    owner's OS sees the update from the local repo; no push to GitHub unless the owner says.

### 14.7 Open questions for the owner (the architect's default in brackets; work proceeds on the default)

- **Q1 Runtime.** wasmtime + core-wasm JSON ABI, as built (proven on desktop and x86_64 emulator), vs wasmi (interpreter, smaller,
  no JIT) vs WIT/component model. [Keep wasmtime + JSON; add only `host_call`. Verify a real ARM phone in the QA ticket; Pulley/
  `.cwasm` stays the fallback. Expensive to reverse once third parties ship modules: the ABI freezes at first release.]
- **Q2 Signing key.** Modules signed with the OS release key (+ the QA test key on debuggable test homes, OS-MODULES-2), vs a
  separate module key. [OS release key for this series: one trust root, already wired. A separate key is worth it only if module
  releases go out more often than OS releases or are signed by someone else; switching later = add a second accepted key, cheap.]
- **Q3 DETACH-1 timing (4b0e880a).** It splits the shell (#13) from the core and owns the WebSocket bus. [After this series: this
  series touches no Tauri code, and the bus it relies on (`Dispatch`) is what DETACH-1 exposes, so neither blocks the other; doing
  DETACH-1 first would move the callers MOD-SYNC-1 moves.]
- **Q4 Feature `wasm` in release builds.** Off today in every shipped build. [Turn it on in the publish ticket (10) after the QA
  PASS, desktop and Android together.]
- **Q5 Sync wasm at all?** MOD-SYNC-2 is the riskiest ticket; a built-in `sync.` slot (MOD-SYNC-1) already gives swaps with every
  OS update and the bus boundary. [Do it, last, behind the canary; the owner may stop the series after MOD-SYNC-1.]
- **Q6 Order of waves 1 and 2.** [As written: pure modules first to prove the pattern cheaply.]

MOD-CATALOG-1 (done): `catalog.` slot (`armory/catalogmod.rs`, built-in 1.0.0, permission `os.catalog`). `catalog.sources`,
`catalog.sync_modules` (reads `armory.moduleFeeds` and each local repo's `modules-index.json`, calls `install_from_index`, swaps a
newer verified module in; a feed module gets no grant), `catalog.last_sync`. State (sources, last sync) survives a swap.
Wasm catalog and the desktop's wiring of `ModuleSync` (key + swapper) come after.

**Headless (MOD-HEADLESS-1).** `bos-server` built with feature `wasm` runs the same feed sync as the desktop: once at start, then
every `modules.feedSyncMs` (os.json `modules`, default 6 h, 0 = start only) while `armory.autoUpdate.os` is on
(`battalion_server::start_module_feeds`). The shell command `os_modules {cmd, args}` (right `os.update`, so over the gateway too)
forwards `modules.status`, `modules.swap`, `modules.rollback`, `modules.grants`, `modules.grant`, `modules.revoke` and runs
`modules.sync` (the feeds now, the answer per feed). A module that came by a feed holds no host-call grant until `modules.grant`.
Tests: `crates/battalion-server/tests/module_feeds.rs`, `crates/battalion-host/tests/modules_catalog_wiring.rs` (port 0).
