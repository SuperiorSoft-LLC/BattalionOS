# UNIFY-0: every remaining platform deviation, and the all-platform builds (design)

**The owner's rule (2026-12-11).** "Everything as unified as possible; very few deviations of code on all platforms, except how
windows open on mobile vs desktop and how the UI communicates with the Rust layer (headless)." Then: "builds for all platforms;
we can't test iOS, mark on GitHub that it needs testers/devs."

This is a design only. It was written against `web-series` at `eb4d4c9`. No product code changed.

**Two allowed deviations** (the owner's words), used as the test for every row below:

- **W (window-opening):** how a window, sheet or login surface appears: native Tauri windows on the desktop, full-screen
  pages on a phone, in-page floats in a browser.
- **T (transport):** how the UI reaches the Rust layer: Tauri `invoke` on desktop/mobile, `/v1` HTTP and `/v1/ws` from a browser.
  This also covers how an app page is served (a loopback page server, interception on Android, a host name on the server).

Everything else is either **U (should be unified)** or **P (genuinely a platform API)**. A P row is allowed only behind a
seam (a `ShellHooks` method or one small `sys` module per concern), never as a `cfg` inside feature logic.

## 0. NO-REDO check

Searched: BattalionOS `git log --all --grep=UNIFY` (only UNIFY-1 `caddeca`), `docs/` and `docs/plans/` (no unify, platform or
build-matrix doc), the `design/*` branches (`web-0`, `user-roles-0`: browser and users designs, not platforms or builds). This doc
builds on:

| Earlier work | What it gives this plan | Not redone here |
|---|---|---|
| WEB-1/1B (ShellApi table, `shell_lists.rs`) | the transport-neutral command table and the `DESKTOP_ONLY` list | the table itself |
| WEB-2/3 (`bos-server`, `/v1`, web sign-in) | the T path for browsers | the gateway |
| WEB-4 (`webOs`, `PlatformInfo.features`) | "hide what is not in `features`", no device `if`s in screens | the UI seam |
| WEB-6 (files in a browser, in-app picker) | the browser half of the picker seam | upload and download routes |
| WEB-9 (Linux parts) | `process.rs` / `job.rs` unix branches, "not available on this server" | Linux process code |
| UNIFY-1 (`caddeca`) | the window manager in `battalion-host`, `ShellHooks` native step | `os_win_*` logic |
| WEB-8 (branch `web-8`, **not merged** into `web-series`) | the `bos-server` Docker image (`packaging/server/`) | the Dockerfile. This doc points to it and does not touch the branch |
| AND-1, AND-UI-1, BOS-AND-SELFUPDATE-1, `android-release.yml` | the Android shell, phone layout, APK pipeline | the APK pipeline |

## 1. Inventory

Counts are main sources only: tests are left out unless noted. Notation: `file:line`, paths under `crates/`.

### 1.1 `battalion-host` (the shared core)

| Site | What it does | Class | Note / target |
|---|---|---|---|
| `host/src/process.rs` (17 blocks), `job.rs` (10) | spawn flags, kill-on-close job object vs process group, kill tree | **P** (Win32 Job Objects / POSIX `setpgid`+`killpg`) | already one module per concern. Keep. iOS: no child processes at all (see 4) |
| `host/src/win32.rs:13` | kernel32 externs | **P** | keep. The only `extern` block |
| `host/src/userpath.rs:189-600` (7) | the user's PATH: registry `HKCU\Environment` vs shell rc files; none on Android | **P** | keep. The "none" branch must cover iOS too (`not(mobile)`, see UNIFY-3) |
| `host/src/tools.rs:381-886` (6) | tool links: symlink (unix) vs hard link / `.cmd` shim (Windows) | **P** | keep |
| `host/src/terminal.rs` (3) plus `lib.rs:40` `cfg(not(android))` | PTY sessions; the module is left out on Android | **P** (ConPTY / openpty) | the gate must become `not(mobile)` |
| `host/src/paths.rs:83` `default_home` | `%LOCALAPPDATA%\SuperiorSoft\BattalionOS` vs `~/.local/share/BattalionOS` | **P, wrong on macOS** | macOS should use `~/Library/Application Support/BattalionOS`. **Expensive to reverse once macOS users exist** (a migration). Decide before the first mac build (UNIFY-6, Q3) |
| `host/src/usermigrate.rs:601` `free_space` | `GetDiskFreeSpaceExW`; `None` elsewhere | **U** (the unix side is missing) | `statvfs` on unix. Today a Linux server skips the UR-2 free-space check. **Done in UNIFY-5**: `battalion_host::diskspace::disk_space`, read by `free_space` and both probes |
| `host/src/oslog.rs:56` | point a GUI exe's missing stderr at the log | **P** (Win32 `SetStdHandle`) | keep. A no-op elsewhere is right |
| `host/src/telemetry/probe.rs:29` | Linux `/proc` probe; `NullProbe` elsewhere | **U** | Windows desktop and Android show empty telemetry. `cfg(target_os = "linux")` also leaves out Android, which has `/proc`. Use `any(linux, android)` now; add a Windows probe (`GetProcessMemoryInfo`, `GetSystemTimes`) later (UNIFY-5). **Done in UNIFY-5**: `any(linux, android)` plus `WindowsProbe` (memory, CPU, disk, per-process working set, CPU and handles; no load, steal, net or disk throughput) |
| `host/src/armory/modloader.rs:56` `is_test_home` | the phone's test home is a marker file | **U** | the marker-file rule works on every OS. One rule (UNIFY-5, done): the marker file makes a test home on every system; a default home, where one exists, adds the "not the default home" case. The only `cfg!` left says a phone has no default home |
| `host/src/armory/pack.rs:217`, `package.rs:116`, `install.rs:374`, `pcsource.rs:334` | Unix execute bit on pack and unpack | **P** (POSIX mode bits) | keep |
| `host/src/shell/cmds.rs:1350` `os_frame_notify` | Android: refuses (a phone notice goes through `os_frame_phone_call`); else an in-OS toast plus phone push | **U** | the in-OS notice (`os://os-notice`) is shell logic and works on a phone screen too. Only the "also push to paired phones" step depends on the device role. Remove the `cfg`; the phone's own system notification stays in `os_frame_phone_call` (UNIFY-4) |
| `host/src/shell/frame_calls.rs:538`, `hostcall.rs:752` | tests: junction vs symlink | P (tests) | keep |

### 1.2 `battalion-fs`

| Site | Class | Note |
|---|---|---|
| `fs/src/lib.rs:376` `open_any` (backup semantics, share-all) | **P** (Win32 `CreateFile` flags) | keep |
| `fs/src/lib.rs:390/411/417` `final_path` | **P**; the macOS/iOS fallback is weak | Windows `GetFinalPathNameByHandleW`, Linux/Android `/proc/self/fd`. Everything else uses `canonicalize(p)`, which re-resolves the *path*, not the open handle (a TOCTOU gap in the escape check). macOS/iOS have `fcntl(F_GETPATH)`. Add it before the first macOS build (UNIFY-6) |
| `fs/src/lib.rs:1005-1060` `is_link`, `link_is_dir`, `recycle` | **P** | `recycle` refuses off Windows. Linux: freedesktop Trash spec (`trash` crate); macOS: `NSFileManager trashItemAtURL` (also `trash` crate). Android/iOS/server: none (the feature stays off). Today Linux desktop users get "refused" instead of the trash (UNIFY-6) |

### 1.3 `battalion-desktop` (the Tauri shell; Android links it as a library)

| Site | What | Class |
|---|---|---|
| `src/commands.rs` 33 `cfg` sites | see the three groups below | mixed |
| ... `:154, :274, :1818, :1992, :2120` `bring_main_to_front` / `get_webview_window(MAIN)` not on Android | W | the window step, allowed. Should go behind `ShellHooks::bring_main_to_front` so the commands carry no `cfg` (UNIFY-4) |
| ... `:161, :380, :458-471` `#[cfg(desktop)]` minimize / login window size | W | allowed |
| ... `:213, :233, :1639` pickers refuse on Android (`rfd`) | **P** (rfd vs Android SAF `ACTION_OPEN_DOCUMENT` vs iOS `UIDocumentPicker`) | move behind `ShellHooks::pick` (UNIFY-4). Android gets the system picker through `tauri-plugin-dialog` (it supports Android and iOS file pick) |
| ... `:1663` Developer installs required on Android | **U** (policy) | a setting/rule, not a platform: "a package from outside the catalog needs Developer installs" should hold on every OS, or be a per-platform *default* of one setting. Owner question Q4 |
| ... `:417-436` `paint_window_badge` (overlay dot / `set_badge_label` / `set_badge_count`) | **P** (taskbar overlay / Dock badge / Unity launcher count) | keep, already one function |
| ... `:1204` `spawn_installer` (MSI) | **P** | moves into the OS-update seam (2.2) |
| ... `:2281-2348` `os_terminal_open`, `os_term_*` refuse on Android | W + P | keep native; gate by `features` (`terminal`) instead of per-command `cfg` |
| `src/host.rs:59-197` (8) tray refresh, `desktop_caps` | W (tray) + P | tray = desktop window chrome. `desktop_caps` adds the SSH caps (`ssh_caps.rs` not on Android). Should be **U**: `battalion-ssh` is pure Rust and runs on a phone; the cap is left out for no platform reason. Owner question Q5 |
| `src/native_tauri.rs` (13) `NativeWindows` desktop vs mobile impls, WebView2 memory level | W + P (WebView2 `ICoreWebView2_19` memory target) | keep: this is exactly the W seam |
| `src/instance.rs` (6) single-instance guard: named mutex + window-message signal on Windows; **no-op elsewhere** | **P, missing on macOS/Linux** | Linux/macOS: a lock file plus a local socket (or `tauri-plugin-single-instance`, which does both). Without it a second launch on Linux/macOS opens a second OS on the same home (UNIFY-6) |
| `src/session_lock.rs` (4) WTS lock/unlock watch | **P** (WTSRegisterSessionNotification) | keep. Linux: logind `Lock` D-Bus signal; macOS: `com.apple.screenIsLocked`. Optional, low value: "lock BattalionOS when the PC locks" (Q6) |
| `src/shortcuts.rs` (2) Start-menu `.lnk` for apps | **P** | Linux: `.desktop` files under `~/.local/share/applications`; macOS: none (Dock), so keep the no-op. UNIFY-6 |
| `src/sources.rs` (7) network-change watch (Windows), file watch (not Android) | P + **U** | `notify` file watching works on Android. The `cfg` exists only because the folder sources are desktop-only. Gate on the source kind, not the OS |
| `src/auto_update.rs` (5), `update_helper.rs` (4), `osupdate.rs`, `os_updater.rs` | **P** install step + **U** state machine | see 2.2 |
| `src/webview2.rs` (2), `os_window.rs:32` | **P** (WebView2 runtime detection, QA browser args) | keep |
| `src/front.rs:22` foreground lock | **P** (`AllowSetForegroundWindow`) | keep |
| `src/main.rs` (3) `windows_subsystem`, refuse box, nonce | P | keep |
| `src/lib.rs:24-51` `ssh_caps`, `front`, `terminal_win` not on Android | W / see `desktop_caps` | `front` and `terminal_win` are W. `ssh_caps` see Q5 |

### 1.4 `battalion-android` (766 lines)

| File | What | Class |
|---|---|---|
| `src/lib.rs` `run()` | **hand-written `generate_handler!` with 76 commands** (desktop `main.rs:173` has 154), its own `setup` copying about 80 % of the desktop setup (home, first-run plan, carried apps and modules, recover, progress sink, sources, resume, update loop) | **U**: the biggest deviation in the repo (3) |
| `src/selfupdate.rs` | APK feed, download, `PackageInstaller` hand-off; its own `os_update_state/check/install/abort`; auth = `authorize_shell` only (`:84`) | P install step + **U** state machine and auth (UR-5 gap; 2.2) |
| `src/notices_jni.rs`, `shell_jni.rs`, `collsync_jni.rs` | JNI entry points for the Kotlin background jobs (WorkManager notice fetch, collection sync) | **P** (Android WorkManager / JNI). iOS equivalent: `BGAppRefreshTask` plus Swift-to-Rust FFI |
| `build.rs` | reads desktop `build.rs` `COMMANDS` and capabilities (good: one ACL list) plus carried apps and modules | keep |
| `tauri.conf.json` `frontendDist: ../battalion-desktop/ui/dist` | `tauri::generate_context!` needs the folder **at compile time**, so `cargo check -p battalion-android` (and `cargo clippy --workspace`) fails on a clean checkout until `pnpm --dir crates/battalion-desktop/ui build` ran. The desktop crate has the same rule, but its build normally runs from `cargo tauri` | **T** build issue (3.3) |

### 1.5 `battalion-server` (`bos-server`)

No `cfg(target_os)` at all: it runs where `battalion-host` runs, Linux in the WEB-8 image. Its deviations are **T** only: the
gateway (`gateway.rs`), sessions and cookies (`signin.rs`, `sessions.rs`), static shell bundle under `web.root`, host-name app
origins (WEB-5). Known gaps carried in from WEB-4/WEB-6:

- `os_platform` is answered **client-side** (`ui/src/os.ts:791` hard-codes `{platform: "server", features: SERVER_FEATURES}`).
  The host should answer it (UNIFY-2).
- `/v1/upload` and `/v1/files/<path>` serve local Files only, not FS-REMOTE roots (WEB-6). This is a Files feature gap, not a
  platform deviation. It stays out of this plan; listed so it is not lost.

### 1.6 The UI (`battalion-desktop/ui`)

| Site | Class | Note |
|---|---|---|
| `src/os.ts:370` `__TAURI__ ?? webHost`, `:712` `isDesktopHost`, `:815` choose `hostOs` vs WebSocket `Os` | **T** | the one place that reads `__TAURI__`. Allowed |
| `src/login.ts:161` `isDesktopHost()` | **T** | native login window vs HTTP sign-in. Allowed (it is the transport plus W) |
| `src/phone.ts:9` `PHONE_PLATFORMS`, `layoutFor(platform, userAgent)`; `App.tsx:63/68` | **W** | the layout choice. Allowed. The user-agent fallback should go once every host answers `platform` (UNIFY-2) |
| `*.phone.tsx` (`ActionPrompt.phone.tsx`, `KeystoreSheet.phone.tsx`), `PhoneSettings.tsx`, `phoneNotices.ts` | W | sheets instead of windows. Allowed |
| `src/os.ts:419` `hostOs.platform()` returns `DESKTOP_FEATURES` **on Android too** | **U (bug)** | Android advertises `terminal`, `nativeDialogs`, `osUpdate` (MSI meaning), `localRepos`, `tray`. Screens show buttons whose commands are not registered on the phone, or that refuse with `not_available`. Fix: the host answers `features` (UNIFY-2) |
| `src/os.ts:791` `SERVER_FEATURES` in the client | **U** | same fix |

## 2. The 29 `DESKTOP_ONLY` commands (`battalion-desktop/src/shell_lists.rs`)

**Rule:** a command moves to the ShellApi table when its *decision* (auth, state, which user, what to answer) is shell logic and
only one *step* is native. The step becomes a `ShellHooks` method (UNIFY-1's pattern): desktop = Tauri, Android/iOS = Tauri mobile
or a plugin, server = refuse or the browser does it client-side. A command stays native when the whole body is the native window.

### 2.1 The table

| # | Command | Verdict | Why / seam |
|---|---|---|---|
| 1 | `os_main_inset` | **stay native** (W) | measures the native window against the monitor |
| 2 | `os_window_info` | **split** | `label` stays native. `platform`, `features`, `dev`, `groupWindows` move to a ShellApi `os_platform` that every host answers (closes the WEB-4 gap) |
| 3 | `os_exit` | **stay native** | ends the desktop process; a server stops with its container; a phone app is never "exited" |
| 4 | `os_show_desktop` | stay native (W) | |
| 5 | `os_open_app_window` | stay native (W) | |
| 6 | `os_close_app_window` | stay native (W) | |
| 7 | `os_notice_click` | stay native (W) | brings the main window forward |
| 8 | `os_open_login` | stay native (W) | |
| 9 | `os_lock` | **move** | the lock state already lives in the shell (`shell::access::shell_locked`). Body = set locked plus `ShellHooks::show_login()`. A server session locks by dropping to its sign-in page (the same state) |
| 10 | `os_login_users` | **move** | the same list `signin.rs` builds for the browser. One function in the host, two transports |
| 11 | `os_login_submit` | **move** | password check plus session principal are host logic (USER-ROLES). Native step = `ShellHooks::login_done()` (close login, show main) |
| 12 | `os_login_guest` | **move** | as 11 |
| 13 | `os_login_done` | stay native (W) | closes the login window |
| 14 | `os_frame_login_open` | stay native (W) | an app's own sign-in in a native webview. A browser opens a popup client-side |
| 15 | `os_frame_login_close` | stay native (W) | |
| 16 | `os_frame_pick_file` | **move** | permission check (`files.user`) is shell logic. Native step = `ShellHooks::pick(Pick::File{title})`: desktop `rfd`, Android/iOS `tauri-plugin-dialog`, server refuses `[client_picks]` (the browser's in-app picker, WEB-6) |
| 17 | `os_frame_pick_folder` | **move** | as 16 with `Pick::Folder`. A phone has no general folder pick: answer `not_available` from the hook, not from a `cfg` |
| 18 | `os_install_from_folder` | **move** | install, signing and confirm flow is Armory logic already in the host. Only the picker step is native (same hook). On a server: install from an uploaded package (WEB-6 upload) |
| 19 | `os_local_repo_link` | **move** | as 18; the repo list logic is host |
| 20 | `os_frame_open_external` | **move** | scheme check (http/https/mailto) plus `network` permission are logic. Step = `ShellHooks::open_external(url)`: desktop `open::that_detached`, mobile `tauri-plugin-opener`, server answers `{client_opens: url}` and the browser calls `window.open` |
| 21 | `os_app_page` | **stay native** (T) | how an app page is served: loopback port (`serve.rs`), interception (Android), host name (server) |
| 22 | `os_terminal_open` | stay native (W + P) | native terminal window; no shell on the server (WEB design 10.7); none on a phone |
| 23 | `os_term_attach` | stay native | the terminal window's own call |
| 24 | `os_term_write` | stay native | |
| 25 | `os_term_resize` | stay native | |
| 26 | `os_update_state` | **move** | see 2.2 |
| 27 | `os_update_check` | **move** | |
| 28 | `os_update_install` | **move** (step stays P) | |
| 29 | `os_update_set_channel` | **move** | |

**Result:** 15 stay native (1, 3-8, 13-15, 21-25), 14 move or split (2, 9-12, 16-20, 26-29). `DESKTOP_ONLY` goes from 29 to 15.
Every one of the 15 is W or T, which is the owner's allowed set.

### 2.2 One OS-update state machine

Today there are two: desktop (`osupdate.rs` and `update_helper.rs`, MSI, a channel) and Android (`selfupdate.rs`, APK feed,
`authorize_shell` only, plus `os_update_abort`). The same four questions are answered twice: what is current, is there newer
on my channel, download and verify, hand it to the installer.

- **Host:** `battalion_host::osupdate`: feed per platform (`latest.json` platforms key: `windows-x86_64`, `darwin-universal`,
  `linux-x86_64`, `android-aarch64`), channel, state, minisign check, download with progress, `os_update_abort`. Auth =
  `authorize_os(... "os_update_*")` with the UR-5 right (closes the "Android uses `authorize_shell` only" gap).
- **Seam:** `ShellHooks::install_os_update(file) -> Result<Exit|Pending>`: Windows `msiexec` (with the Restart Manager flags
  `update_helper.rs` already uses), macOS replace `.app` from `.app.tar.gz` (Tauri updater format), Linux AppImage swap (a deb
  install refuses: "update with your package manager"), Android `PackageInstaller`, iOS **none** (App Store / TestFlight only;
  the feature `osUpdate` is absent), server **none** (image tag).

**Trade-off recorded:** option B was "adopt `tauri-plugin-updater` everywhere". Rejected for now: it has no Android/iOS support
and does not know our channels, suites (SUITES-1), carried modules or the "resume apps after update" step. It would replace the
MSI step only and keep a second state machine. Option A (our state machine plus a per-OS install hook) keeps one.

## 3. Android today vs the desktop

### 3.1 Commands the phone does not register (79, from `main.rs:173` vs `android/src/lib.rs`)

| Group | Commands | Should the phone have it? |
|---|---|---|
| Window manager (UNIFY-1) | `os_win_*` (9), `os_frame_win_*` (9), `os_shell_win`, `os_shell_win_bounds`, `os_shell_win_main`, `os_shell_win_pop_out` | **yes, registered.** Phone layout never calls them, but an *app frame* may (`os_frame_win_open`). Today it gets "command not found". With them registered the table answers a defined result (full-screen open). The logic is already in the host |
| Login and users (UR-7/8) | `os_login_status`, `os_login_set`, `os_login_password_set`, `os_guest_set`, `os_users_list/add/remove/set_role/password_set`, `os_users_backups_list`, `os_users_backup_delete`, `os_lock`, `os_login_users/submit/guest` | **yes.** A phone is one person today, but the phone is also an owner device that manages users (Q2: default = users management yes, the lock screen yes, guest off) |
| Telemetry (WEB-7) | `os_telemetry_get/range/set/clear` | **yes** (plus the Android probe, 1.1) |
| Actions, personal, collection prompts | `os_action_requests/answer`, `os_frame_action_take/done`, `os_personal_requests/answer`, `os_pc_collection_requests/answer` | **yes.** These are app-to-person prompts. The phone screens exist (`ActionPrompt.phone.tsx`) |
| Notices | `os_frame_notify`, `os_take_os_notices` | **yes** after 1.1 (`os_frame_notify` loses its `cfg`) |
| Auto-update of apps | `os_auto_update_get/set` | **yes** |
| PC repo (the PC serves phones) | `os_pc_repo_*` (12) | **role, not platform.** Off on the phone by the `pcRepo` feature (the phone is the client side, `os_pc_sources` and so on) |
| Local repos | `os_local_repos`, `os_local_repo_*` | **yes** (LOCALREPO-PHONE-1): a phone keeps a local repo in its own Files; "Add folder..." opens the in-app Files picker (`os_fs_info {path}`, `os_local_repo_link {inFiles}`) |
| Path, terminal | `os_path_get/set_folders`, `os_path_outside_terminals`, `os_terminal_open`, `os_term_*` | **no:** feature `terminal` absent on mobile |
| Desktop-only W | `os_main_inset`, `os_notice_click`, `os_update_set_channel` | `os_update_set_channel` **yes** after 2.2; the other two W, no |

The phone also registers `os_update_abort` (desktop has none: it joins the shared state machine, 2.2).

### 3.2 Root cause and fix

Two hand-written handler lists plus two `setup` functions. **Recommended (UNIFY-2): one list, one setup.**

- **Option A (chosen):** `battalion_desktop::bos_handlers!()`, a `macro_rules!` that expands to `tauri::generate_handler![...]`
  with `$crate::` paths. The mobile-only and desktop-only entries sit inside it behind *one* `cfg(mobile)` / `cfg(desktop)` block
  each. Desktop `main.rs` and the mobile crate both call it. `battalion_desktop::boot::setup(app, Platform)` holds the shared
  setup; the platform parts (tray, single instance, selfupdate loop) are `Platform` hooks. A guard test extends
  `shell_table_guard.rs`: every table command is in `bos_handlers!`, and every `cfg` group in it holds only `DESKTOP_ONLY` or
  feature-gated commands.
- **Option B (later, not now):** one Tauri command `os_call {cmd, args}` dispatching into the ShellApi table (the server's
  `/v1/ws` already does exactly this). It removes the list entirely, but it gives up Tauri's per-command capability ACL
  (`build.rs` `COMMANDS` plus `capabilities/*.json`), breaks the `commands_frozen` contract and changes every UI call site.
  **Expensive to reverse** (ACL model plus UI wire shape). Revisit only if the macro list keeps drifting.

### 3.3 What blocks an Android build

1. **`frontendDist` at compile time.** Fix (UNIFY-2): `scripts/ui-dist.(sh|ps1)` builds `battalion-desktop/ui/dist` once, and
   every build path calls it before cargo: CI jobs, `android-dev-build.sh`, the scoped `cargo check` in the gate. Alternative
   recorded and rejected: a `build.rs` that writes a placeholder `index.html` when `dist` is missing. Rejected because a
   placeholder can ship by accident in a release.
2. Toolchain on this PC: the Android targets are installed (aarch64, armv7, i686, x86_64). The release pipeline is
   `android-release.yml` (ubuntu-24.04, Java 17, `cargo tauri android build --apk --target aarch64`).

### 3.4 Auth paths

| Path | Desktop | Android today | Target |
|---|---|---|---|
| Shell commands | `authorize_shell` plus `authorize_os` (UR-5 rights) via the table | same for the table commands it registers | same (it registers them all) |
| OS update | `authorize_os` | `selfupdate.rs:84` `authorize_shell` only | `authorize_os` (2.2) |
| Sign-in | native login window, users from `usermigrate`/UR | `os_open_login`/`os_login_done` registered, `os_login_submit` **not**, so no way to sign in as another user | the moved `os_login_*` (2.1 #10-12) |
| Background jobs | none | JNI calls (`notices_jni`, `collsync_jni`) as the owner | unchanged; P |

### 3.5 How the phone's shell calls ShellApi

Exactly like the desktop: the same `hostOs` (`__TAURI__` exists in the mobile webview), the same Tauri adapters, the same table.
Only two things differ: the `ShellHooks` impl (`native_tauri.rs` `#[cfg(mobile)]`, already present) and the `features` it
answers. No phone-specific command.

## 4. iOS

### 4.1 What exists

Nothing. No `gen/apple`, no iOS config, no iOS Rust target installed on this PC (`rustup target list --installed`: no
`aarch64-apple-ios*`). Tauri 2 supports iOS (`cargo tauri ios init|dev|build`), with the same `tauri::mobile_entry_point`
that `battalion-android` already uses.

### 4.2 Shape (recommended)

Rename `battalion-android` to **`battalion-mobile`** (one crate, `gen/android` and `gen/apple`). JNI files stay under
`cfg(target_os = "android")`; Swift glue for iOS under `cfg(target_os = "ios")`. The rename is cheap now, while the
only consumer is the workflow, and expensive later (CI paths, docs, scripts). Bundle id: keep `org.battalionos.os` for both
mobile platforms. **Expensive to reverse:** an App Store bundle id can never change for a published app (Q7).

### 4.3 What iOS forbids, and the consequence

| Thing | iOS rule | Consequence |
|---|---|---|
| App process parts (child processes) | no `fork`/`exec` | apps run as pages only (same as Android today). `process.rs`/`job.rs` need a "none" branch (`cfg(target_os="ios")`, refuse `[not_available]`). Supervisor already has "no process part for this host" (WEB-9) |
| Downloaded executable code | App Review 2.5.2 | **risk.** Web-page apps are tolerated in practice (JS in WKWebView). Signed `.wasm` OS modules (OS-MODULES-1) run in wasmtime: **JIT is not allowed** on iOS. Needs wasmtime's Pulley interpreter, or compiled-in modules only (`wasm` feature off). Default: feature `wasm` off on iOS |
| Self-update | App Store / TestFlight only | `osUpdate` absent |
| Terminal, PATH, tool links | no shell | `terminal` absent; `userpath`/`tools` "none" branch |
| Background work | `BGAppRefreshTask`, limited | notices/collsync jobs need Swift glue; v1 can poll while open |
| TLS (`aws-lc-rs`, PQ-TLS-1) | builds on iOS with Xcode clang plus cmake | builds only on a Mac; `pq-tls` off is the ring fallback if it fails |
| `rfd`, `open`, tray, WebView2 | not on iOS | already behind `cfg(desktop)` / `not(android)`. Must become `not(mobile)` (UNIFY-3) |

### 4.4 What a build needs on a Mac

macOS 14+ with Xcode 16+, `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`, cocoapods (Tauri iOS uses it),
pnpm/node 22, `cargo install tauri-cli`. Simulator build: no Apple account. Device or TestFlight: an Apple Developer Program
membership (team id, signing certificate, provisioning profile, App Store Connect API key).

Commands: `cargo tauri ios init` (generates `gen/apple`, commit it), `cargo tauri ios build --target aarch64-sim` (simulator),
`cargo tauri ios build --export-method app-store-connect` (TestFlight).

### 4.5 What we can verify without a Mac

- **Not verified in this ticket:** `cargo check --target aarch64-apple-ios` needs the target. It is not installed and this
  ticket must not install it. Even with the target, crates with C parts (`aws-lc-sys`, `ring`) need the Apple SDK, so a check
  on Windows would fail for reasons that say nothing about our code.
- **What CI can do:** a `macos-latest` GitHub runner can run `cargo check -p battalion-mobile --target aarch64-apple-ios` and a
  simulator build with no Apple account. That is the cheapest real signal (UNIFY-8). An unsigned simulator `.app` can be a
  workflow artifact for volunteer testers.
- **What this PC can do now:** keep iOS compile-correct by construction: every `target_os = "android"` that really means
  "mobile" becomes `cfg(mobile)` (UNIFY-3). A grep guard then refuses a new `target_os = "android"` outside the mobile crate's
  JNI files.

### 4.6 GitHub issue text (the owner decides whether to post it)

> **Title:** iOS build: needs testers and an iOS developer
>
> BattalionOS builds for Windows, macOS, Linux, Android and as a server image. The iOS target is set up (Tauri 2 mobile, the
> same Rust core and the same UI as Android), and CI builds it for the iOS simulator, but **nobody on the team owns a Mac or an
> iPhone**, so it has never run on real hardware.
>
> **We are looking for:**
> - **Testers** with an iPhone or iPad (iOS 16+) willing to install TestFlight builds and report what breaks.
> - **An iOS developer** (Swift plus Xcode) to own the iOS glue: background refresh for notices (`BGAppRefreshTask`), the
>   document picker hand-off, and App Store submission.
>
> **What works on Android today and should on iOS:** the desktop shell in a phone layout, the Armory (install and update apps
> that run as pages), the keystore, collections sync, pairing with a BattalionOS PC.
>
> **Known iOS limits (by Apple's rules):** no app process parts, no terminal, no self-update (App Store/TestFlight only),
> OS modules compiled in (no JIT).
>
> **How to start:** `docs/unify.md` section 4 (build steps on a Mac). The simulator build artifact is on every `ios-check`
> workflow run. Comment here or open a draft PR.
>
> Labels: `help wanted`, `platform: ios`, `needs testers`

## 5. Build matrix

The signing secret values are never printed. Names only.

| Target | Command | Runner | Signing | Exists today | Owner supplies |
|---|---|---|---|---|---|
| **Windows MSI** | `os-desktop-release.yml` (`packaging/release-os.ps1`, `tauri.msi.conf.json`) | `windows-latest`, and local (`scripts/bos-dev.ps1`) | updater: minisign (`BOS_UPDATER_PRIVATE_KEY`, `BOS_UPDATER_KEY_PASSWORD`); Authenticode: **none** today (the workflow says so) | yes | optional: an Authenticode certificate (OV/EV) to stop SmartScreen warnings (Q8) |
| **macOS** (.app, .dmg, .app.tar.gz for the updater) | `cargo tauri build --target universal-apple-darwin --bundles app,dmg` | `macos-latest` (CI only; no Mac here) | same minisign key for `.app.tar.gz`; Apple Developer ID plus notarization (`APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD` (app-specific), `APPLE_TEAM_ID`) | no | Apple Developer Program ($99/yr). Without it: unsigned builds for testers (Gatekeeper: right-click Open / `xattr -cr`) |
| **Linux** (AppImage, deb) | `cargo tauri build --bundles appimage,deb` | `ubuntu-22.04` (the glibc baseline; apt `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf`); local via WSL is possible but not required | minisign for the AppImage updater bundle; deb unsigned (an apt repo with GPG later) | no (Linux *host* parts exist, WEB-9) | nothing |
| **Android APK** | `android-release.yml` (`cargo tauri android build --apk --target aarch64`) | `ubuntu-24.04`; local `scripts/android-dev-build.sh` | release keystore (`BOS_ANDROID_KEYSTORE_B64`, `BOS_ANDROID_KEYSTORE_PASSWORD`, `BOS_ANDROID_KEY_ALIAS`, `BOS_ANDROID_KEY_PASSWORD`) | yes | nothing |
| **Android AAB** (Play) | same job plus `--aab` | same | the same upload key; Play App Signing | no | a Play Console account ($25 once) if Play is wanted (Q9) |
| **iOS** | `cargo tauri ios build` (sim: `--target aarch64-sim`; TestFlight: `--export-method app-store-connect`) | `macos-latest` only | `APPLE_DEVELOPMENT_TEAM`, distribution cert (p12 plus password), provisioning profile, App Store Connect API key (`APPLE_API_KEY_ID`, `APPLE_API_ISSUER`, key file) | no | the same Apple Developer account as macOS; testers (4.6) |
| **Server image** | `docker build -f packaging/server/Dockerfile` plus `packaging/server/check.sh` (**branch `web-8`**, not on `web-series`) | local (Docker Desktop) and `ubuntu-24.04` | bundled apps are signature-verified in the image (WEB-8); image signing (cosign) optional | on `web-8` | where to push (GHCR `ghcr.io/superiorsoft-llc/battalionos` is the default). Pushing is an outward action: owner OK first (Q10) |

**One version, one trigger.** Today: `bos-v*` (desktop) and `bos-android-v*` (Android) are separate tags. Recommended:
one `release-all.yml` with `workflow_dispatch` that fans out to the per-target jobs (reusable workflows, `workflow_call`).
Each job uploads its artifacts. One `latest.json` carries every platform key (2.2). Per-target workflows stay callable on
their own. **CI vs local:** Windows MSI, Android APK and the server image build locally too. macOS and iOS are CI-only. Linux is
CI by default.

## 6. Tickets (ordered by risk, lowest first)

Every ticket: BattalionOS repo, its own branch off `web-series`, scoped tests only (the full suite runs at staging promotion).

**UNIFY-2: one handler list, one setup, the host answers `os_platform`** (risk: low-medium; the biggest drift removed)
- Steps: `bos_handlers!()` in `battalion-desktop` (3.2 option A); desktop `main.rs` and `battalion-android` use it.
  `boot::setup(app, Platform)` shared. ShellApi `os_platform` -> `{platform, features, dev, groupWindows}`; features from the
  host (desktop list, mobile list, server list). `hostOs.platform()` and `webOs` read it; `DESKTOP_FEATURES`/`SERVER_FEATURES`
  leave the UI. `scripts/ui-dist.*` (3.3).
- Done when: Android registers every table command except the feature-gated ones (3.1); a phone build answers `features`
  without `terminal`/`localRepos`/`tray`; `os_window_info` keeps only `label`.
- Tests: `battalion-desktop` `shell_table_guard`, `commands_frozen`; new guard "every table command in `bos_handlers!`";
  `ui` vitest `parity.test.ts`, the phone layout tests; `cargo check -p battalion-android --target aarch64-linux-android`
  (after `ui-dist`).

**UNIFY-3: `cfg(mobile)` instead of `target_os = "android"`** (risk: low, mechanical)
- Steps: a `build.rs` cfg alias `bos_mobile` in `battalion-host` (`any(android, ios)`); replace the 4 host sites plus about 30
  desktop sites that mean "mobile"; JNI sites stay `android`. A grep guard: no `target_os = "android"` outside
  `battalion-android/src/*_jni.rs` and `selfupdate.rs`.
- Done when: the guard passes; desktop and Android check clean.
- Tests: the new guard; `cargo check` desktop (Windows) plus Android target.

**UNIFY-4: move 10 DESKTOP_ONLY commands behind `ShellHooks`** (risk: medium; auth paths)
- Steps: 2.1 #2, #9-12 (lock and login), #16-20 (pickers, install from folder, repo link, open external), plus
  `bring_main_to_front` as a hook. `tauri-plugin-dialog` and `tauri-plugin-opener` for mobile. `os_frame_notify` loses its
  `cfg` (1.1). Server answers per 2.1.
- Done when: `DESKTOP_ONLY` = 19 (15 plus the 4 update commands that UNIFY-7 moves); the phone can sign in as another user and pick a file.
- Tests: `shell::access` tests, `shell_table_guard`, `approvals_guard`, `local_repo_guard`; host unit tests for each moved
  command with a fake `ShellHooks`; server `signin` tests.

**UNIFY-5: unify the small core gaps** (risk: low)
- Steps: `free_space` on unix (`statvfs`), telemetry probe for `any(linux, android)` plus a Windows probe, `is_test_home`
  one rule, `ssh_caps` on mobile if Q5 = yes, file-watch sources gated by kind.
- Left out on purpose: `ssh_caps` on mobile (Q5, an owner call, not taken here) and the file-watch source gating (`sources.rs`, needs the folder-source decision); UR-5 (Android selfupdate rights) belongs to UNIFY-7 (`authorize_os` for every `os_update_*`). Added: WEB-6 `POST /v1/upload` and `GET /v1/files` take `root=<id>` and reach a remote root through its `os_fs_*` calls in chunks.
- Done when: telemetry shows numbers on the Windows desktop; UR-2 free-space check runs on Linux.
- Tests: `usermigrate` tests, `telemetry` tests, `modloader` tests.

**UNIFY-6: macOS and Linux desktop correctness** (risk: medium; touches home paths)
- Steps: macOS `default_home` (Q3) plus migration if any mac home exists (none today); `final_path` via `F_GETPATH`;
  single-instance guard on unix (`tauri-plugin-single-instance` or lock file plus socket); `recycle` via `trash` crate on
  Linux/macOS; Linux `.desktop` shortcuts; `session_lock` stays Windows (Q6).
- Done when: a CI `cargo check` on `macos-latest` and a Linux desktop build pass; a unit test proves `final_path` follows the handle.
- Tests: `battalion-fs` tests (escape/link), `paths` tests, `instance` tests (Linux CI).
- Done (ticket UNIFY-6): `paths::default_home_for` (pure, per OS; Windows unchanged; macOS `~/Library/Application Support/BattalionOS`,
  no migration since no mac home exists); `final_path` via `fcntl(F_GETPATH)` on macOS/iOS and `/proc/self/fd` on Android too (a test
  proves it follows a moved handle); the unix single-instance guard: `<home>/instance.lock` held for the desktop's life plus a local
  socket (`<home>/run/instance.sock`, or `$XDG_RUNTIME_DIR`/temp when too long) carrying the same NUL payload and busy/ack answer as
  Windows; no answer means a refusal with a message (nothing is ended off Windows).
- Left out (the ticket named only home path, single instance and `final_path`): `recycle` via `trash` on Linux/macOS, Linux `.desktop`
  shortcuts, and a page probe before "ack" on macOS/Linux (they ack once the window is shown).

**UNIFY-7: one OS-update state machine** (risk: high; it can brick updates)
- Steps: 2.2. `battalion_host::osupdate` with the platform feed keys, `ShellHooks::install_os_update`, Android
  `selfupdate.rs` becomes the hook plus the JNI part; `authorize_os` for every `os_update_*`; `os_update_abort` on desktop.
  The `latest.json` writer (`release-os.ps1`) adds platform keys and keeps the old keys (old clients must still update).
- Done when: a desktop on the old build updates from a new `latest.json` (old-client compatibility); the phone updates from the
  test feed (`test-update` feature).
- Tests: `osupdate` unit tests (feed parse old and new, channel, signature refusal); `update_helper` tests;
  `battalion-android` `selfupdate` tests; `verify-minisig.mjs` on the produced feed.
- Done (ticket UNIFY-7): `battalion_host::osupdate` holds the one state machine (`OsUpdateState`: idle -> staging -> handed over,
  `begin_install`, `staging_failed`, `handed_over`, `abort`, `checked`), the platform keys and lookup (`platform_entry`, the
  `<key>-msi`-then-`<key>` rule every client has), one state answer (`state_json`) and `feed_compat_problems` (what would break an old
  client: every `platforms` entry needs a string `url` and `signature`, or a BOS-30 parser drops the WHOLE feed). The five
  `os_update_*` are shell table rows with `authorize_os` (UR-5 closed on the phone); `ShellHooks::os_update_call` is the per-host seam
  (desktop MSI: `InstallStep::Exit`; phone APK: `InstallStep::Pending`; server: `managed: "image"`). `DESKTOP_ONLY` is 15.
  `packaging/latest-feed.ps1` builds `latest.json` (Windows key unchanged plus additive keys, from `release-os.ps1 -Platforms`).
  Tests: `tests/osupdate_unify7.rs` (a frozen dev.9 parser reads the new feed; the install path stages from 0.2.21-dev.9; the old feed
  as rollback), `packaging/tests/latest-feed.test.ps1`, the server gateway test.
- Left out (named in 2.2 but not reachable without a build or a device): the macOS `.app` swap and Linux AppImage swap install steps
  (no mac/linux desktop updater yet: `osupdate::feed` is the Windows feed; the keys are ready), and the phone reading `latest.json`
  `android-aarch64` (it keeps reading `bos-android.json`, sha256-checked). The name `ShellHooks::install_os_update` became
  `ShellHooks::os_update_call` + `InstallStep` (the install step needs the Tauri app handle, which the host crate does not have).

**UNIFY-8: macOS, Linux and iOS CI builds** (risk: medium; new pipelines, nothing shipped)
- Steps: rename `battalion-android` to `battalion-mobile` (4.2); `cargo tauri ios init`, commit `gen/apple` (needs a Mac:
  done on the `macos-latest` runner, output committed from the artifact); iOS "none" branches for process, terminal, tools,
  userpath (via UNIFY-3's alias); `wasm` off on iOS. Workflows: `os-macos.yml`, `os-linux.yml`, `ios-check.yml`
  (simulator, unsigned artifact), reusable from `release-all.yml`. Linux AppImage plus deb; macOS unsigned unless Apple secrets
  exist (the job skips signing, never fails on a missing secret).
- Done when: the three workflows are green on `workflow_dispatch` with publish off; artifacts exist.
- Tests: the workflows themselves; `scripts/check-release-apk.sh` still passes after the rename.

**UNIFY-9: the server image joins the matrix** (risk: low; after WEB-8 merges)
- Steps: `release-all.yml` calls a `server-image` job (build plus `check.sh`, push only with owner OK, Q10).
- Done when: the image builds in CI from the same commit as the other targets.
- Tests: `packaging/server/check.sh`.

**UNIFY-QA: build-all and smoke on every platform we can reach** (last)
- Steps: `release-all.yml` with publish off at one commit. Windows MSI installed in the sandbox kit
  (`packaging/windows/make-sandbox-kit.ps1`, `sandbox-kit-check.ps1`); Android APK on the phone/emulator (`check-release-apk.sh`);
  Linux AppImage started under CI `xvfb-run` (main window loads, `os_platform` = linux); server image `check.sh` plus a browser
  sign-in (Playwright); macOS and iOS: CI build artifacts only, marked "needs testers" (4.6).
- Done when: every row of section 5 has an artifact from the same commit, with each smoke PASS or "untestable here" written down.
- Tests: those smoke checks only.

## 7. Owner questions (each has a default; work proceeds on the default)

| # | Question | Default |
|---|---|---|
| Q1 | Register the window-manager commands on the phone (defined answers) rather than leave them missing? | yes |
| Q2 | Users management and the lock screen on the phone? | users yes, lock yes, guest off on mobile |
| Q3 | macOS home folder: `~/Library/Application Support/BattalionOS` (the macOS convention) instead of `~/.local/share`? | yes, decided before the first mac build |
| Q4 | "Install from file needs Developer installs": every OS, or phone only? | one setting everywhere; default on for desktop, off for mobile |
| Q5 | SSH capabilities (`ssh.*`) on the phone? | yes (pure Rust, no platform reason to leave it out) |
| Q6 | Lock BattalionOS when the PC locks, on Linux and macOS too? | no (Windows only, as today) |
| Q7 | One bundle id `org.battalionos.os` for Android and iOS? | yes |
| Q8 | Buy an Authenticode certificate for Windows? | not now (SmartScreen warning stays) |
| Q9 | Publish to Google Play (AAB)? | not now; APK feed only. The AAB is built in CI so it is ready |
| Q10 | Push the server image to GHCR? | build only; push after an explicit OK |
| Q11 | Post the iOS "needs testers/devs" issue (text in 4.6)? | owner posts; nothing is posted by an agent |

## 8. Decisions that are expensive to reverse

1. **The macOS home path** (Q3): after release, changing it needs a migration on every mac.
2. **The iOS/Android bundle id** (Q7): permanent on the stores.
3. **Option B (one `os_call` command)** if ever taken: it changes the ACL model and the UI wire shape. This plan takes option A.
4. **The `latest.json` platform keys** (UNIFY-7): old clients read the feed forever, so the new keys must be additive.
5. **The crate rename to `battalion-mobile`**: cheap now, costly once more workflows and scripts name it.
