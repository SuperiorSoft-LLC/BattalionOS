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
| `pcnotices.` | built in Rust (`armory/pcnotices.rs`) | The phone's fetch/ack of PC notices. Stays built in: it needs network I/O and a wasm module has no imports (decision 4(b), below). |
| `notices.` | compiled-in 1.0.0 or a signed wasm from `<home>/modules/notices/<ver>/` | The OS notification store: `notices.post`, `notices.list`, `notices.ack`. Capped by `limit` (default 500, oldest first). |
| `modules.` | `ModulesCap` (permission `os.modules`, no app manifest can name it) | `modules.status`, `modules.swap`, `modules.rollback`. |

**Step 4(b), decided.** `pcnotices.` and `pcqueue.` stay built in. Every notice the PC queue takes (`NoticeBus::push`, which every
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
