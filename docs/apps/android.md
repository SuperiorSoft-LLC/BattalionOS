# Apps on Android

BattalionOS also builds as one Android app (`crates/battalion-android`, Tauri 2 mobile). That Android app **is the
OS**: the same shell page, the same Armory and the same app states as on the desktop. What differs is only what a
phone has. Truth: `crates/battalion-android/src/lib.rs`, `crates/battalion-host/src/armory/package.rs`
(`pages_only_check`), `crates/battalion-host/src/supervisor.rs` (`platform_key`, the page runner).

## An app on Android is a page-only app

An Android OS runs app **pages** only. An app runs on the page runner: same states as anywhere (starting, running,
stopped), no worker, no library, and it opens as its page in the shell's app area.

To run on Android an app needs:

- a `ui` in its `app.json` ([create.md](create.md#ui)) and no `init`;
- a feed entry for **`android-aarch64`** ([package-and-sign.md](package-and-sign.md#the-feed)). Every Android device,
  the x86_64 emulator included, takes that one entry, because the package holds no native code. Do not add an
  `android-aarch64` key under `process`: its library would be refused as native code.

A package for Android holds `app.json`, the page files and the icon. Signing, the catalog and updates are the same as on
the desktop ([armory.md](armory.md)).

## What Android refuses

The Armory's `pagesOnly` setting is on for Android (off elsewhere). With it, after the package is unpacked and before
anything is installed, the OS refuses:

| Refused | Message |
|---|---|
| An app with `init` | "the app runs a program at install (init)" |
| Any file whose first bytes say it is native code, judged by content, never by name | "the package holds native code (<kind>: <path>)" |

Native content it recognises: ELF libraries or programs (`\x7fELF`), Android dex code (`dex\n`), JAR or APK archives
(`PK\x03\x04`; a zip inside the package counts), Windows DLL or EXE (`MZ`), Mach-O programs, and Java classes. Keep the
page files plain (HTML, JS, CSS, images, fonts, JSON, wasm).

An app with no `ui` cannot run on Android: with no process part for `android-aarch64`, no page and no `cli` file for
it, its manifest is refused ("app has no UI part, and no process part or command-line tool for this platform"). A
[tool-only package](path.md#tool-only-packages) whose `cli` entry has an `exec` is accepted, but Android starts no tools.

## What the phone shell does differently

- The shell keeps the desktop, the Armory and the taskbar (the app switcher). Each open app's page runs in its **own
  Android process slot** (AND-3), not in the shell's window: see "App slots" below.
- One tap opens an icon; the back gesture closes the Armory, then takes an open app back to the desktop.
- The layout keeps clear of the system bars, the cutout and the keyboard.
- No tray, no single-instance, no Start-menu shortcuts and no self update: the
  OS updates through its store.

## App slots (one process per app)

Truth: `crates/battalion-android/gen/android/app/src/main/java/org/battalionos/os/{SlotHub,AppSlot}.kt`,
`crates/battalion-desktop/ui/src/slots.ts`, `AppFrames.tsx`.

- The manifest declares a fixed pool of 4 slot activities, `AppSlot0..3`, each with its own process (`:app0`..`:app3`).
  Android creates and ends those processes; the OS's hub (`SlotHub`, in the OS's own process) gives a slot to an app
  while it is open and ends the slot's process before the slot serves another app.
- Each slot sets the WebView data folder suffix to the app id (`app_webview_app-<id>` under the OS's private folder), so
  an app's cookies, localStorage and cache are its own: one app cannot read another's, or the shell's.
- A slot shows a small OS-owned host page that holds the app's page in one frame at the app's own origin. The page
  contract does not change: the app still calls `window.parent.postMessage({bos: 1, ...})`, and the shell answers with
  the same `frames.ts` rules as on the desktop. The OS knows the app from the slot it gave, never from a message.
- The page is served by the slot itself, by request interception, at `http://<app-id>.bos.localhost/` (one host name
  per app, so each app has its own origin). No page server and no port: any other Android app can reach a loopback
  port. The rules are the desktop page server's (`PageFiles.kt` follows `serve.rs`): GET and HEAD only, only files under
  the app's version folder, a file missing at the root is looked up in the entry page's folder, and each answer carries
  the same Content-Security-Policy, `nosniff` and `no-store`. `os_app_page` gives the shell those files (`files`:
  `root`, `pageDir`, `csp`); the hub opens a slot only when the root is inside the OS's private folder and the origin
  is the app's own. `http`, not `https`: a `.localhost` origin is a secure context either way, and an `https` page
  could not reach a daemon at a plain `ws://` address (mixed content). The desktop keeps its loopback page server.
- Back in an app returns to the shell's desktop; the app keeps running in its slot. A taskbar tap shows it again (same
  process, same state). Each slot is also its own entry in Android's Recents.
- How many slots may be in use at once is the setting `inUse` (shared preferences `bos_slots`), 1 to 4; default 4. The person sets
  it in Start > Settings, "Apps open at once" (AND-6); apps already open keep their slots.
- A slot that Android ends (crash, memory) or that is reused stays on the taskbar, marked "ended"; a tap opens the app fresh (AND-6).
- Closing an app is Exit, the same on the phone as on the desktop (PHONE-CLOSE-X-1): the shell's X on the app, End on its
  taskbar button, or swiping the app's own entry away in Recents (PHONE-TASKS-1) closes the view, ends its slot, stops the app
  (`os_stop_app`, so its worker ends too) and drops it from the taskbar. Back, Start or another app only switches: the app keeps
  running and keeps its button.
- Swiping the BattalionOS entry itself away in Recents closes every app: the shell's activity finishes, so `ShellTask.kt` ends
  every open slot and stops every running app (`nativeShellClosed`, the supervisor's `stop_all`, as on the OS's Exit). When
  Android kills the OS process instead, its workers die with it, a slot ends by itself once the hub's process is gone, and the
  next start stops any leftover worker by its recorded pid (`recover_all`). A rotation is not a close.
- The sign-in window (`os_login_window_open`, permission `login.window`) is a sign-in view over the app's own slot: every web
  address it reaches is sent to the app's page (`os_login_url`), and back or `os_login_window_close` ends it (`os_login_closed`).
  It runs in the app's slot process, so it shares that app's web storage (the desktop gives it a separate data folder).
  When all are busy, the slot used longest ago is closed and the shell says so plainly ("All 2 app slots were in use,
  so Slot A (the one used longest ago) was closed to open Slot C."). A slot that Android ends (crash, low memory)
  is reported the same way ("... was ended by Android").
- Needs Android 9 (API 28, `minSdk 28`) and a WebView with the message-listener feature.

## Build it

The Android project is generated by Tauri under `crates/battalion-android/gen/android`. The build is debug-signed only
today, with the package id `org.battalionos.os`.

> Android: in progress. The Armory on the phone reading the real `https` catalog and feeds and installing, updating and
> removing apps there is being finished (AND-2); this page describes what is in `battalion-os` today.

## Trying "Your PC" on the emulator

The emulator reaches the PC's loopback share (Settings > Your phone, LAN off) at its host alias, but the emulator's
user-mode network loses single bytes on a large host-to-guest download (measured with plain TCP and no BattalionOS code;
Android Emulator 36.3.10). Pairing and the list work; a package over about 60 KB then fails with "cannot decrypt peer's
message", which is TLS refusing the damaged bytes. On the emulator, use `adb reverse tcp:18994 tcp:18994` and paste the
QR text as the PC prints it (its `127.0.0.1` endpoint). A real phone on Wi-Fi or Tailscale is not affected.

## Test apps from the PC's local repos (DEV-INSTALL-1)

A paired phone can install an app straight from one of the PC's local repos (Armory > Local repos on the PC, linked
checkouts such as `Dev\local-repo` included) before anything is released. Two switches, both off by default:

- On the PC: Settings > Your phone > **Share my local repos with my phone** (share.json `localRepos`). The PC then also
  serves each of its other local repos at `/v1/repos/<slug>/...`, with the trust rule of its own Armory: a linked repo's
  entries carry their own publisher key, any other repo's must be signed with the PC's device key.
- On the phone: Armory > Your PC > **Developer installs** (os.json `armory.developerInstalls`). Only then does the phone
  list those test apps (marked "Test app"). The first install shows the fingerprint of the app's own publisher key; once
  installed, the app is pinned to that key like any other, so its updates must come signed by the same key. Turning it off
  hides them again and stops their updates; installed apps stay.

A republish in the repo shows on the phone like any update from Your PC: a "New from your PC" notice, and the newer
version on the next read (`pcRepo.pollMinutes`, a tab switch, or coming back to the front).

### Away from home

The phone reaches the PC at the addresses the pairing code names. With "Allow on my home network" off, the PC listens on
loopback only and the code names `127.0.0.1`. To reach it remotely with no LAN mode and no firewall change, forward a
Tailscale address to that loopback port and advertise it:

1. On the PC (Tailscale on): `tailscale serve --bg --tcp 18994 tcp://127.0.0.1:18994`.
2. In the PC's os.json: `"pcRepo": {"advertise": ["<pc-name>.<tailnet>.ts.net"]}` (`host` or `host:port`).
3. Pair the phone again (Tailscale on the phone too). The code names the advertised address first, then `127.0.0.1`.

The TLS stays pinned end to end: the forwarder only passes the bytes on.

## BattalionOS itself from the PC (PHONE-LOCAL-UPD-2)

UPDATE-CHANNELS-2: the phone has the desktop's OS channels (stable, prerelease, nightly, local while a PC is paired; Armory >
BattalionOS > Channel) and the rules of [versions.md](../versions.md). On stable the phone's OS update reads two sources: each
paired PC first, then the release feed (`os-feed.json`). Nightly also reads each PC's `os/android-nightly.json`; local reads
only the PCs. The highest version
offered wins and its APK is read from the source that offered it. Whatever the source, the feed's `versionCode` must be
above the installed one, the APK must match the feed's `sha256`, and Android itself checks that the APK is signed with the
installed app's certificate, so the update is in place and keeps the data.

On the PC, put the build in any of its local repos (Armory > Local repos), in the same layout as the desktop's local OS
channel (`os/latest.json`):

```text
<repo>/os/android.json           {"version": "0.1.23", "versionCode": 123, "url": "android/BattalionOS_0.1.23_arm64.apk", "sha256": "<hex>"}
<repo>/os/android/BattalionOS_0.1.23_arm64.apk
```

The PC serves it to its paired devices over the pairing's pinned TLS and bearer (pcrepo, `server.rs` / `repo.rs`):
`GET /v1/os/<name>.json` is the newest `os/<name>.json` across the PC's local repos, with its relative package urls
rewritten to `/v1/<prefix>os/<path>`; `GET /v1/os/<path>` and `/v1/repos/<slug>/os/<path>` serve an OS package (`.apk`,
`.msi`, `.exe`, `.sig`, `.minisig`, `.sha256`) from inside `os/`. Nothing there is about phones: a device asks for the feed
name it reads. "Share my local repos" does not apply (that switch is about apps); the phone checks what it installs.
A paired PC's feed may only name files of that same PC.

A signed APK for this comes from `android-release.yml` run by hand with `publish=false`: the same build and the same release
keystore secrets, and nothing published (no GitHub release, no feed upload). The workflow artifact holds the APK, its
`.sha256` and an `android.json` already in the layout above:

```text
gh workflow run android-release.yml --ref <branch> -f version=0.1.23 -f version_code=123 -f publish=false
gh run download <run id> -n BattalionOS_0.1.23_arm64
```

A phone running a build from before this (0.1.22 and older) reads only the release feed, so its first build with the PC
source is installed with Android's own package installer from the APK file (same app id and key: an in-place update, data
kept). After that, every build arrives through Armory > the OS row > Update.
