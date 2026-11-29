# BOS-ARMORY-APP-1: the Armory becomes its own preinstalled app

Owner: "armory should be its own app too ... a preinstalled app that boots up with the OS, not be part of the OS". "You should
be able to update the armor app without restarting the OS". "A window is a window." This replaces BOS-ARMORY-WINDOW-1
(aae8422b, stopped before any push).

## What exists (searched first, reused)

| Need | Already there | Used for |
|---|---|---|
| An app in its own repo | `battalionos-files` (React + Vite page app, vendored `@battalionos/app-api`, `scripts/package.mjs`) | the layout of `battalionos-armory` |
| Packing without Node | `bos-pack` / `armory::pack` (bfc63ef) | packing and signing the bundled copy in tests |
| Page calls from a frame | `frames.ts` `answer()` + `os_frame_*` commands + `access::authorize_frame` (main and native `win-*` windows) | the new `os_armory_*` page calls |
| Manifest permissions | `battalion-app-api` `manifest.rs` `PERMISSIONS`, `frame_calls::require` | the new `armory.manage` permission |
| The engine | `battalion-host/src/armory/*` and the shell commands in `commands.rs` (`os_catalog`, `os_install_app`, `os_update_*`, `os_local_repo_*`, `os_install_from_folder`, ...) | every Armory page call: the shell commands' bodies become shared functions; nothing is re-implemented |
| The OS publisher key | `osupdate::feed().pubkey` (`tauri.conf.json` `plugins.updater.pubkey`, test builds: `BATTALION_OS_UPDATE_PUBKEY`) | the only key that may sign an app holding `armory.manage` |
| A package beside the OS exe | `firstrun::plan_path` (`first-run.json` beside the exe, laid down by the MSI) | `bundled/` beside the exe |
| Install from a package file | `folder.rs` `check_picked` (size, signature, unpack, manifest) | installing the bundled copy |
| Pickers in a frame | `os_pick_folder` / `os_pick_file` (`files.user`) | "Install from folder..." and "Package file..." in the app |
| The standard window | WINDOW-MODEL-1/2: an app's main window (`ui.window.mode`) | the Armory opens like any app |

## Shape

```
battalionos-armory (own repo)          BattalionOS (this repo)
  app.json  permissions:                 battalion-app-api   PERM_ARMORY_MANAGE ("armory.manage"), PRIVILEGED_PERMISSIONS
    armory.manage, files.user            battalion-host      Armory::os_keys + check_privileged (every install path)
  src/  Browse, Installed, My apps,                          armory::bundled: ensure (missing, broken, older) + repair
        Local repos, app page            battalion-desktop   os_frame_armory(id, cmd, args): authorize_frame, then
  vendor/app-api, vendor/kit                                   holder check (manifest + pinned key = OS key), then the
  scripts/package.mjs (+ bos-pack)                             same function the shell command runs
                                                             os_armory_repair (shell only): Start menu "Repair Armory"
                                                             list_apps: `manager: true` on the trusted holder
                                         ui                  frames.ts: os_armory_* -> be.armory; progress / changed /
                                                               os-update events go only to a frame whose app made a
                                                               successful os_armory_* call
                                                             App.tsx: desktop Armory panel gone; "Open Armory" opens the
                                                               manager app; the update badge sits on its icon
                                         packaging           MSI: bundled\armory-<v>-windows-x86_64.bosapp + .minisig
```

## The permission (the contract)

- `armory.manage` lets a page call `os_armory_*` (catalog, list, install, update, update later, rollback, remove, channel,
  install from folder, local repos, the OS update row, open an app). Each is the shell command of the same job, same answer.
- Only an app whose package verified against the **OS publisher key** may hold it. Checked at install, in the one manifest
  check every path goes through (catalog, update, folder, package file, personal app, bundled copy): any other key, no key,
  or unsigned is refused (`ArmoryError::Privileged`). Checked again at every call: the installed manifest has the permission
  and `current.json`'s pinned key is the OS key. A dev app (`--dev-app`) has no pinned key, so it never holds it.
- Events the app needs (`os_armory_progress`, `os_armory_changed`, `os_armory_os_update`) reach only the frame of an app
  that made a successful `os_armory_*` call.
- The personal-app **approval prompt stays in the shell**: an approval must be asked by the OS, never by an app (the
  engine and the prompt are the OS's; "My apps" in the Armory lists what was approved).

Expensive to reverse: the permission name and the `os_armory_*` names (frozen in docs/commands.md once an app ships on
them), and "the OS key signs the Armory" (a release must sign the armory package with the OS updater key; changing that
later strands installed Armories on a key the OS no longer trusts, so their catalog updates are refused as `KeyChanged`).

## Boot: installed with the OS, not started

The Armory is a page-only app: it has no process to start. "Boots up with the OS" = at every start the OS makes sure it is
installed (first start, missing, broken, or older than the bundled copy) before the desktop reads its list, so its icon is
on the desktop at once; the OS's own update check and the app-update data (`available`) are the engine's and run at boot as
today, and the shell draws the update badge on the manager app's icon. Its page loads only when opened (no memory or CPU
until then). Alternative rejected: starting it hidden at boot to check updates itself: costs a webview at every boot for
work the engine already does.

## Self-update with no OS restart

The Armory's catalog entry (`publicKey` = the OS key) has its own feed. Update is the normal app update: switch versions,
the page server follows the new version folder (same origin), the open view reloads (UPDATE-LIVE-1). The OS process is the
same before and after.

## Safety net

- Start menu (desktop): **Repair Armory** (`os_armory_repair`, shell only): removes a broken copy (its data stays) and
  installs the bundled copy. Also offered by the shell notice when "Open Armory" finds no Armory.
- The OS update does not depend on the Armory: the shell keeps the "BattalionOS X is ready" notice; with no Armory its
  Update button runs the OS update itself (the same `os_update_install`).

## Android

Today the phone shell draws the Armory as a shell panel (`Armory.tsx`) over the same engine and shell commands (AND-1/2).
It keeps that path for now: the panel stays for the phone layout only; the desktop never draws it. Moving the phone onto
the app needs the bundled copy in the APK and the `os_frame_armory` call on the phone's frame backend: a follow-up.

## Steps (each a pushed commit)

1. This plan.
2. `armory.manage` + the install gate + `bundled` (ensure / repair) in the engine, with tests.
3. Desktop: shared command bodies, `os_frame_armory`, `os_armory_repair`, boot ensure, `manager` in the list, docs and
   commands_frozen.
4. Shell UI: frame routing and events, desktop panel removed, Open Armory / badge / Repair.
5. `battalionos-armory` repo (local only): the app, its tests, its package.
6. MSI wiring (`packaging/`), `bos-dev.ps1 -Bundled`, then the dev-OS run and screenshots.

Still needed after this ticket: the GitHub repo for battalionos-armory (owner's word), the release wiring (sign the armory
package with the OS updater key in the release job, its catalog entry and feed), the phone move.
