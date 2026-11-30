# Packaging: the BattalionOS installer and first run

Two steps, like a normal install.

1. **The OS.** `BattalionOS_<version>_x64_en-US.msi` (per user, no admin). Its pages are the WixUI_InstallDir set plus
   one more, **Install apps**, with *Infantry AI (from the Infantry AI repository)* checked by default.
2. **The app.** The first time BattalionOS opens, it installs the apps that were checked, with progress, and their
   icons appear on its desktop.

How the checkbox reaches the OS: the box is the property `INSTALL_INFANTRY` (default 1). `first-run.json` is a
component with the condition `INSTALL_INFANTRY = "1"`, so it is laid beside the executable only when chosen.
Not chosen means no file, and the OS has nothing to do. Silent: `msiexec /i BattalionOS.msi /qn INSTALL_INFANTRY=0`.

`first-run.json` (data, edit it, not the code): `{"sources": [catalog urls], "apps": [{"id", "channel"}]}`. `sources` is
written to `os.json` (`armory.sources`) only when the person has none.

First open (`battalion-host/src/firstrun.rs`, wired in `battalion-desktop`):

| Case | Result |
|---|---|
| No `first-run.json` | nothing happens, no marker |
| Chosen | every listed app is installed through the Armory (all or nothing each), then `first-run.state.json` is written in the OS home: the done marker |
| Offline or fetch error | nothing half installed, no marker, `os://first-run` says `offline`; the next open or `os_first_run_retry` runs it again |
| An app fails (bad package) | the other apps still install; no marker; retry runs the rest |
| Killed mid-install | the Armory journal is recovered first (finished or undone), then the run resumes; the marker is written last |
| Already done | never runs again, so an app the person removed is not put back |
| Uninstall the OS | removes the install folder only; the OS home (apps, their state, the marker) stays |

Build the MSI (Windows; needs the UI built once, see `crates/battalion-desktop/ui`):

```
cd crates/battalion-desktop
pnpm --dir ui install --frozen-lockfile && pnpm --dir ui build
pnpm dlx @tauri-apps/cli@2 build --config ../../packaging/tauri.msi.conf.json --bundles msi
pwsh packaging/test-msi.ps1          # installs it silently both ways and checks the plan file
```

The template is `windows/main.wxs` (from the Infantry AI per-user template, cut down, plus the page); the plan
component is `windows/first-run.wxs`.

## The bundled Armory (BOS-ARMORY-APP-1)

The Armory is an app of its own (repo battalionos-armory), preinstalled with the OS. `release-os.ps1 -Bundled <folder>`
lays its package (`armory-<v>-windows-x86_64.bosapp` + `.minisig`, signed with the OS updater key) beside the executable
as `bundled\`. At every start the OS installs it when it is missing, broken or older than that copy (a newer one, updated
from the catalog, is kept); Start > Repair Armory puts it back from the same copy.

BOS-PREINSTALL-1: Files is preinstalled the same way. `bundled-apps.json` names the apps every release carries;
`fetch-bundled.ps1 -OutDir <folder>` gathers them: each from its repo's latest release (made by that repo's
`release.yml`, signed in CI with the OS updater key), or, while a repo has no release, its public repo at the pinned
commit built and signed with the key in `BOS_APP_SIGNING_KEY`. Each package is checked against the OS key
(`verify-minisig.mjs`). A release run without `-Bundled`, or with one of those apps missing, fails; only a
`-TestBuild` may leave them out (with a warning). `os-desktop-release.yml` runs both steps. The apps update on
their own afterwards, from their catalog entries (battalionOS-apps), with no OS release.

## First-install kit for Windows Sandbox

`packaging/make-sandbox-kit.ps1` builds a folder (outside the repos) with a real app package, a local catalog and feed
(`file:` urls, a throwaway public key), an MSI whose `first-run.json` points at that catalog (the committed file is
swapped for the build only, then restored), and `bos-sandbox.wsb`. Double-click the `.wsb`: a clean Sandbox opens
with the kit mapped read-only, `start.ps1` copies it to `C:\BattalionOSKit` and opens the folder, and you run the MSI.
`check\bos-sandbox-check.wsb` does the same, then installs silently and writes results to a second, writable folder
(`check.ps1`). `test-msi.ps1` refuses to run outside Windows Sandbox unless `-AllowHost` is given.
