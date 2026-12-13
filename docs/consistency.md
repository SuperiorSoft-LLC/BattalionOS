# Consistency check (CONSIST-1)

Owner rule (2026-12-12): desktop, browser and phone behave the same. The only allowed differences are how windows open on
mobile, the UI-to-Rust transport, and what a platform physically cannot do. Each allowed difference is written down with its
reason in `packaging/consistency/allowed.json`; any other difference is a FAIL.

One command checks it:

```
packaging/consistency/check.sh            # = node packaging/consistency/check.mjs
```

It prints one PASS/FAIL/SKIP line per check per platform, then a table, and writes a JSON report to
`<checkout>\.qa-build\consist\reports\<timestamp>.json` (`<checkout>` = the main checkout, also when run from a worktree) (screenshots and logs of the run beside it, under
`runs\<timestamp>\`). It exits 1 when any check FAILs. A full run takes a few minutes; the window checks are most of it.

## What it checks

| Check | Platforms | What a PASS means |
|---|---|---|
| `guard <name>` | all | The command-table guards pass: `shell_table_guard`, `commands_frozen`, `handlers_guard` (battalion-desktop), `mobile_cfg_guard`, `test_home_guard` (battalion-host). Scoped `cargo test -p <crate> --test <guard>` runs. |
| `windows` | browser, desktop | `packaging/server/parity.spec.mjs` for every core app: own window, its page inside it, minimize to the taskbar and back, maximize/restore (button and title double-click), drag, resize, close. The phone is SKIP (allowed: apps open full screen). |
| `apps` | all | The same app ids at the same versions on every platform (`os_list_apps`). The diff names each `+id@version` / `-id@version`. |
| `apps = store versions` | each | Every installed app the store offers (`os_catalog`, from the battalionOS-apps catalog) is at the store's version. An app the store does not list (a local build) is named, not failed. |
| `shell: exactly one Armory in Start` | each | The Start menu has one Armory entry ("Repair Armory" is a separate action). |
| `shell.startMenu` | all | The same Start menu entries. |
| `shell.settings` | all | The same Settings pages (the section titles of the Settings sheet). |
| `shell.tray` | all | The notifications tray and the lock indicator are on every platform. |
| `smoke: launches / reaches the desktop / opens <app>` | phone | The APK installs, starts without a crash (logcat has no FATAL EXCEPTION or native crash for the app), shows the desktop, and opens one app from Start (screenshots `phone-desktop.png`, `phone-app-<name>.png`). |

The shell checks run the same probe in each platform's own shell page: the browser through Playwright (signed in), the desktop
through its WebView2's devtools port, the phone through its WebView's devtools socket over adb.

## The platforms

| Platform | What the check uses | Default |
|---|---|---|
| browser | a running bos-server: `BOS_URL`, signed in as `BOS_USER` with the password in `BOS_PASSWORD_FILE` | the devloop test server `http://127.0.0.1:8820` (`packaging/server/devloop.sh up`) and its password file |
| desktop | a desktop build started on a sandbox `BATTALION_HOME` (`<run folder>\desktop-home`, new every run: the OS remembers window sizes, so a shared home carried one run's leftovers into the next) with WebView2's devtools port; the apps of `CONSIST_WIN_APPS` are installed through the Armory's own `os_install_from_folder`; the store sources are seeded from `packaging/first-run.json` as the installer does | `--desktop-exe`, default `<CARGO_TARGET_DIR>\debug\battalion-desktop.exe` (`<checkout>\.qa-build\cargo-new`), or `--desktop-cdp <url>` for one already running |
| phone | the emulator or phone `adb devices` lists; `--apk <file>` installs that APK first | the package `org.battalionos.os.dev` (`CONSIST_PHONE_PKG`) |

The phone APK must be debuggable AND built with `--devtools` (tauri/devtools: a release WebView answers over adb only then). Build it on a shared target with

```
ORG_GRADLE_PROJECT_bosDebuggable=true CARGO_TARGET_DIR=<shared target> BOS_DEV_APK_DIR=<out>/android/apk \
  scripts/android-dev-build.sh --keep-build --no-install --wasm --devtools \
  --bundled <checkout>/.qa-build/win-apps-cache --os-key <dev key .pub>
```

PHONE-PARITY-1: `--bundled` makes the APK carry the OS's core apps (packaging/bundled-apps.json: the Armory, Files) from the
same package cache the desktop installs, as a release APK carries them; `--os-key` names the dev key those packages are signed
with as the APK's OS publisher key, as the dev bos-server image does. Without them the phone has no Armory app and the apps row
FAILs.

Options: `--no-browser`, `--no-desktop`, `--no-phone` (with no emulator attached the phone is SKIP by itself; `--phone` makes
that a FAIL), `--no-guards`, `--no-windows`, `--out <dir>` (never the D: drive). Environment: `BOS_URL`, `BOS_PASSWORD_FILE`,
`CARGO_TARGET_DIR`, `CONSIST_QA` (the `.qa-build` folder), `CONSIST_WIN_APPS`, `CONSIST_APK`, `CONSIST_OUT`, `ANDROID_HOME`.

Never point it at a server or a desktop someone uses: it opens and closes windows there.

## Add an allowed difference

Only for something a platform physically cannot do (or the two owner rules above). Add an entry to
`packaging/consistency/allowed.json`:

```json
{ "check": "shell.settings", "item": "Browser access", "missing": ["browser"], "reason": "..." }
```

- `check`: `apps`, `shell.startMenu`, `shell.settings`, `shell.tray` or `windows`.
- `item`: the exact entry as the FAIL line prints it (without `+`/`-`), or `*`.
- `missing`: the platforms that may lack it; or `only`: the platforms that may be the only ones to have it.
- `reason`: why the platform cannot do it. An entry without a reason a platform physically can't do it is refused in review.

## When it runs

- By hand, after every OS change: `packaging/consistency/check.sh`.
- On every pull request: `.github/workflows/consistency.yml` runs the guards and the browser part against a dev bos-server
  image (no apps in it, so the window checks cover the OS bar only).
- In Infantry AI: the project script `consistency-check` (source: `packaging/consistency/consistency-check.lua`), hooked on
  `lane enter done`. When the ticket touched BattalionOS it runs the check in the BattalionOS checkout and posts the table as a
  comment on the ticket; a FAIL says "needs owner" (the needs-owner alert) and goes on the owner's attention list. The hook's
  args name the checkout (`repo`, required) and optional `flags`, `match`, `timeoutSec`. A checkout that does not carry the
  check yet gets a plain resolved note, never an alert. It runs `node` through `powershell -Command`, because the daemon's
  `scripting.exec.allow` names powershell (a `.ps1` file is not used: the execution policy may refuse it).
