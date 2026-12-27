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
| Uninstall the OS | removes the install folder only; the OS home (apps, their state, the marker) stays. OS-BIN-1: first runs `BattalionOS --remove-user-path`, which takes the OS tools folder out of the user PATH (the registry entry; on Linux the profile.d snippet) (put there only when "Also make these available in outside terminals" was on) |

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
(`verify-minisig.mjs`). An entry with `"route": "build"` is always built at its `ref` and signed with the OS key, even
when its repo has releases: Files (RELEASE-0.2.21), whose releases are signed with the apps publisher key since STORE-1. A release run without `-Bundled`, or with one of those apps missing, fails; only a
`-TestBuild` may leave them out (with a warning). `os-desktop-release.yml` runs both steps. The apps update on
their own afterwards, from their catalog entries (battalionOS-apps), with no OS release.

## First-install kit for Windows Sandbox

`packaging/make-sandbox-kit.ps1` builds a folder (outside the repos) with a real app package, a local catalog and feed
(`file:` urls, a throwaway public key), an MSI whose `first-run.json` points at that catalog (the committed file is
swapped for the build only, then restored), and `bos-sandbox.wsb`. Double-click the `.wsb`: a clean Sandbox opens
with the kit mapped read-only, `start.ps1` copies it to `C:\BattalionOSKit` and opens the folder, and you run the MSI.
`check\bos-sandbox-check.wsb` does the same, then installs silently and writes results to a second, writable folder
(`check.ps1`). `test-msi.ps1` refuses to run outside Windows Sandbox unless `-AllowHost` is given.

## Installer suites (SUITES-1)

A suite is a ready-made download: the OS plus the apps it installs at first start. Suites are data, one file each in
`suites/`:

```json
{ "id": "infantry", "name": "BattalionOS with Infantry AI", "description": "...", "default": true,
  "sources": ["https://raw.githubusercontent.com/SuperiorSoft-LLC/battalionOS-apps/main/catalog.json"],
  "apps": [{ "id": "infantry-ai", "channel": "stable" }] }
```

| Suite | Apps at first start |
|---|---|
| `core` | none (the OS; the Armory and Files ship in every MSI) |
| `infantry` (default) | Infantry AI |

**Add a suite:** add `suites/<id>.json` (the `id` equals the file name, `[a-z0-9-]+`; `name`, `description`, `apps`;
`channel` is `stable` or `prerelease`; app ids must be in the catalog). Check it with `pwsh packaging/check-suites.ps1`
and `pwsh packaging/tests/check-suites.test.ps1`. Nothing else changes: the next release builds its MSI.

The release (`os-desktop-release.yml`, which runs `release-suites.ps1`) builds one signed MSI per suite,
`BattalionOS_<ver>_<suite>_x64.msi` with its `.sig`, each carrying that suite's `first-run.json` (written by
`check-suites.ps1 -Emit`); everything else is identical. Exactly one suite has `"default": true`: its MSI is also published
under today's name `BattalionOS_<ver>_x64_en-US.msi`, which `latest.json` points at, so the in-app updater path does not
change. A suite that fails the check fails the release before anything is built. `workflow_dispatch` with `dry_run`
builds and signs every MSI, prints each one's `first-run.json` and keeps them as a workflow artifact, publishing nothing.
