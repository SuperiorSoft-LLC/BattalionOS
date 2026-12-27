# The local repo: test OS updates and app installs with no GitHub release

BOS-LOCALREPO-1. One folder on this PC serves what GitHub serves for a release: the OS update feed (`latest.json` and the
signed MSI) and an app catalog (`catalog.json`, each app's feed and signed `.bosapp`). A **test build** of the OS, in a
**sandboxed instance**, reads it instead of GitHub. Use it to test an OS update end to end (install build N, publish N+1,
watch it update and relaunch) and to install locally built apps. BOS-P0-1 uses it to reproduce the update crash.

Truth: `scripts/local-os-repo.ps1` (the tool), `scripts/local-repo/` (its server, signer, test identity, app list),
`packaging/release-os.ps1` (the MSI build it runs), `crates/battalion-desktop/src/osupdate.rs` (the test build's doors) and
`crates/battalion-desktop/tests/local_repo_guard.rs` (what a release never carries).

## One command: the update scenario

```
pwsh scripts/local-os-repo.ps1 demo                     # N=0.90.0 -> N+1=0.90.1, from HEAD
pwsh scripts/local-os-repo.ps1 demo -From 0.90.0 -To 0.90.1 -Ref <branch|commit> -Cleanup
```

It makes the key if there is none, builds N and N+1 (the first build takes long; the second only rebuilds the desktop
crate), packs the catalog, starts the server, publishes N, installs N into the instance `test` and starts it. The instance
checks the feed every `-PollSec` seconds (default 5) and installs a newer build itself, with no click (the test build's
`BATTALION_OS_UPDATE_POLL_SECS`). The demo checks that N runs with its window, that three polls of a feed offering N change
nothing, and that every package of the local catalog matches its feed (size, sha256). Then it publishes N+1 and checks: the
installer ran and exited 0, the OS relaunched, the installed product and the exe are N+1, and after 10 s the same new
process is alive with its window. Everything is read from outside the instance (the installed product's version, the exe's
version, its process and window, its `os\logs\os-update.log`). Each check prints `PASS` or `FAIL`; the result is in `<root>\demo-result.json`, and the update's
details in `<root>\instances\test\update-result.json`. `-Cleanup` uninstalls the instance and stops the server afterwards.
`-SkipCatalog` leaves the apps out.

## The steps, one by one

| Command | What it does |
|---|---|
| `keys` | Makes the LOCAL TEST key with `bos-pack --new-key`: `keys\local-test.key` (minisign, no password) and its `.pub`. Never a real signing key: a root under `battalionos-signing` or `.infantry-keys` is refused. |
| `build -Version <v> [-Ref <ref>] [-NoPublish] [-Notes '...']` | Checks the ref out in a throwaway worktree (`work\src`), runs THIS checkout's `packaging/release-os.ps1 -TestBuild -NoSign -Overlay scripts/local-repo/identity.json` there (cargo target `work\target`), signs the MSI with the local key and writes `os\<v>\latest.json` in the feed's format (the same fields `release-os.ps1` writes for a release; the signature is the base64 of the `.minisig` text). Then publishes it, unless `-NoPublish`. |
| `publish -Version <v>` | `os\latest.json` becomes `os\<v>\latest.json`: the feed now offers that build. Its installer url is relative to `os\`, so a BattalionOS that links this folder needs no server; `os\latest-http.json` is the same offer with server urls, for the test instance. |
| `publish-app -App <folder> [-Platforms a,b] [-Downgrade <id>]` | **The way to publish an app.** Packs and signs the one built app in `<folder>` (it holds `app.json`) and puts it in `catalog.json`. Nothing else changes: `apps.json` is not read, every other app keeps its files and its entry. See "Publish one app". |
| `catalog [-BuildApps] [-Remove <id,..>] [-Downgrade <id,..>]` | For a new folder, or to pack everything again. Refused, with nothing written, when a published app would disappear or go to a lower version (see "Publish one app"). Packs each app of the app list with `bos-pack` (signed with the local key, urls on the local server) and writes `catalog.json` (schema 2, the battalionOS-apps format, with each app's permissions and licence) and `catalog.json.minisig`. The app list is `<root>\apps.json`, else `scripts/local-repo/apps.example.json` (Blog, Calendar, Writer, Files, Armory): each entry names the app's checkout and its built folder, read only, and optionally its `platforms` (default `["windows-x86_64"]`; a page app for the phone OS adds `"android-aarch64"`). `-BuildApps` exports each checkout's HEAD into `work\apps` and builds it there (`pnpm install`, `pnpm build`), never in the checkout. Each app is packed under `work\pack` and replaces `apps\<id>` only when the pack succeeds; a failed one keeps its old folder and catalog entry, the others are still packed, and the command exits 1 naming it. A failed `-BuildApps` build is treated the same way. A name in `platforms` that `bos-pack` does not know (`windows-x86_64`, `linux-x86_64`, `linux-aarch64`, `macos-x86_64`, `macos-aarch64`, `android-aarch64`) fails that app's pack. |
| `serve [-Foreground]` / `stop` | The static server, `scripts/local-repo/serve.py`, on `127.0.0.1:18981` only. It serves `/os/...`, `/apps/...` and `/catalog.json(.minisig)`; everything else (`keys\`, `work\`, `instances\`, directory listings, `..`) answers 404. It runs from a copy in `<root>	ools`, started through WMI so it outlives the terminal or agent session that started it (not a reboot). Stopped by pid. |
| `install -Version <v> [-Instance <name>]` | Installs that build's MSI per user, silently, into `instances\<name>\app`, and writes the instance's `os.json` (the local catalog, loopback http allowed). |
| `start` / `check` / `update` | Starts the installed instance (sandboxed, polling the feed every `-PollSec` s); prints its installed and exe versions, its process and what the feed offers; waits for it to take the build the feed now offers (old OS exits, installer, relaunch) and writes `update-result.json`. |
| `status` | Root, key, server, what the feed offers, builds, catalog, instance. |
| `clean [-Instance <name>] [-Build] [-Everything]` | Stops the instance (by pid and by its own exe path), uninstalls its MSI, deletes the instance folder and the test identity's WebView2 data. `-Build` also stops the server and removes `work\` (the source worktree and the cargo target: several GB). `-Everything` also removes the feed and catalog; the key stays. |

`scripts/local-os-repo.sh` hands the same arguments to the PowerShell script (the build is Windows only: an MSI). Every
long command (`build`, `catalog -BuildApps`, `demo`) is worth running through `infantry run --label <name> -- ...` so its
progress shows.

## Keeping the server up

A BattalionOS that links the folder reads it from disk and needs no server. Only test instances and other http readers do.

**Rule:** never start the server (port 18981) from an agent session with `Start-Process` or `run_in_background`: the session's
job object kills it when the session ends. Use `scripts/local-os-repo.ps1 serve`.

## The folder

Default `%USERPROFILE%\BattalionOS Files\Dev\local-repo` (`-Root` changes it):

```
keys\        local-test.key, local-test.key.pub          never served
os\          latest.json (what the feed offers now); <version>\ MSI, .minisig, .sig, latest.json, build.json (ref, commit)
apps\<id>\   <id>-<v>-windows-x86_64.bosapp + .minisig, feed.json, catalog-entry.json, source.json (checkout, commit)
catalog.json, catalog.json.minisig
work\        src (throwaway worktree), target (cargo), apps (with -BuildApps)
instances\<name>\  app (the installed OS), os (its BATTALION_HOME), home, roaming, local, logs
logs\        serve.log
```

## Why it cannot touch the installed BattalionOS

- **Own identity.** The test MSI is built with `scripts/local-repo/identity.json` laid over the MSI config: product name
  `BattalionOS-LocalTest`, identifier `org.battalionos.desktop.localtest` (its own single-instance id and WebView2 data),
  its own upgrade code. It never upgrades, replaces or shares a registry key or shortcut with BattalionOS. It does add a
  `BattalionOS-LocalTest` shortcut on the desktop while it is installed; `clean` removes it.
- **Own data.** The instance runs with `BATTALION_HOME`, `HOME`, `USERPROFILE`, `APPDATA` and `LOCALAPPDATA` in its folder
  and every `INFANTRY_*`, `AGENTHQ_*` and `BATTALION_*` variable removed (as `scripts/bos-dev.ps1`). The installer helper and
  the relaunched OS inherit that environment.
- **Loopback only.** The server binds `127.0.0.1`; nothing else listens. Port 18990 is refused.
- **Nothing from GitHub.** The instance's pre-release list also points at the local server.

## Why a release never trusts the local key

Only a build with the cargo feature `test-update` reads `BATTALION_OS_UPDATE_FEED`, `BATTALION_OS_UPDATE_PUBKEY`,
`BATTALION_OS_UPDATE_PRERELEASE_LIST` and `BATTALION_OS_UPDATE_POLL_SECS` (the unattended poll that installs; `osupdate.rs`
`test_poll_secs`, used by the check loop in `main.rs`); that build also trusts the given key as the OS publisher key (so a
locally signed Armory may hold `armory.manage` in it). `release-os.ps1` adds the feature for `-TestBuild` only, and
`-Overlay`, `-NoSign` and a non-https base url are refused without it. The guards:

- `crates/battalion-desktop/tests/commands_frozen.rs`: the overrides sit behind `test-update`; it is not a default feature.
- `crates/battalion-desktop/tests/local_repo_guard.rs`: the shipped config pins the GitHub feed and key `6F8ADF0B3874237E`
  and the real identifier; no source, config, packaging file or workflow names the local repo's address, key or test
  identity; the poll sits behind `test-update` and no build turns WebView2 DevTools on; the release workflow names no test
  build; `release-os.ps1` keeps its test-only refusals; the local repo builds
  only test builds and its server is loopback-only and never serves `keys\`.

Run them with `cargo test -p battalion-desktop --no-default-features --test local_repo_guard` and
`cargo test -p battalion-desktop --test commands_frozen` (it names the desktop's own modules, so it needs the default features).
`pwsh scripts/local-repo/test-doors.test.ps1` checks that a test build is refused.

## Publish one app

LOCAL-REPO-GUARD. Build the app, then name its built folder (the one with `app.json` in it):

```
pwsh scripts/local-os-repo.ps1 publish-app -App <checkout>\dist-app
```

- Only that app's folder (`apps\<id>`, replaced whole) and its entry in `catalog.json` change; the catalog is signed again. A
  new app is added at the end. The entry takes the shape the catalog already has (paths for a linked folder, or server urls).
- A lower version than the published one is refused, unless you name it: `-Downgrade <id>`.
- Without `-Platforms` a page app is packed for `windows-x86_64,linux-x86_64`, any other for `windows-x86_64`. When the
  published app is there for a platform that would be lost, it is refused until you name the platforms, e.g. Calendar:
  `-Platforms windows-x86_64,android-aarch64`. One folder is packed for every platform named: an app with a different build for
  each (starbase-cli) cannot be published whole this way.
- A failed pack leaves everything as it was.

`catalog` writes the whole catalog from `<root>\apps.json`, so an out-of-date list would drop or downgrade what was published
since. It compares first, with the version each app's own feed offers, and refuses with every app named. To really do it, name
exactly those apps: `-Remove <id,..>` takes one out of the catalog (its folder `apps\<id>` stays), `-Downgrade <id,..>` lets one
go to a lower version. A name that does not apply is refused too, so a saved command line never becomes a blanket yes. An app
whose published version cannot be read counts as lower. An app that would lose a platform is refused until its `platforms` are
named in `apps.json`. Test: `pwsh scripts/local-repo/catalog-guard.test.ps1`.

## Your own BattalionOS reads it (apps)

SVC-APP-1. The local repo is a source like GitHub: your installed BattalionOS can install apps from it, with no test build and
no second OS. Make the folder once with relative urls, then link it (afterwards use `publish-app`, which keeps the shape):

```
pwsh scripts/local-os-repo.ps1 catalog -Linkable
```

In BattalionOS: Armory > Local repos > type a name > **Add folder...** > pick `%USERPROFILE%\BattalionOS Files\Dev\local-repo`.
That is a linked local repo (ARMORY-LOCAL-2, in every release since 0.2.13). It is read from disk: no server, no loopback
http, no developer setting. Each channel url is relative to `catalog.json` and each package url relative to its feed, so every
url is a file inside the folder. Each entry's own key is pinned at the first install, as for any catalog. An app that asks for
a privileged permission (`armory.manage`) still needs the OS publisher key, so the local Armory entry is listed but refused.
An id that a remote source already lists keeps the remote entry.

Without `-Linkable` the catalog keeps absolute `http://127.0.0.1:18981/...` urls for the test instances below. A linked repo
refuses those. From SVC-APP-2 on, an http(s) catalog resolves plain relative urls too (each channel against the catalog's url,
each package against its feed's url; no `..`, no leading `/`), so a `-Linkable` folder served over http works for an OS of that
version or later; an older OS (0.2.16 and before) still needs the absolute shape over http.

The OS notices a change here by itself (SOURCES-LIVE-1, [sources.md](sources.md)): a repo folder or repo.json dropped in by hand, a
catalog.json or feed republished into a linked folder, os.json `localRepos` edited. Every app page hears `os_sources_changed`
and Browse reads the catalog again; an installed app offered a newer version shows it at once. On 0.2.16 and before, reopen the
Armory after a change.

OS updates do not come from here: a release build takes them only from its compiled-in GitHub feed and key (owner decision,
SVC-APP-1). A build reaches you through the normal release.

## A dev build against the local repo

```
pwsh scripts/local-os-repo.ps1 serve
pwsh scripts/bos-dev.ps1 -LocalRepo [-App <folder>]
```

`-LocalRepo` passes the local feed and key as `-TestUpdateEnv` (so the dev OS builds with `test-update`) and writes the
local catalog and the loopback-http setting into `<DevRoot>\os\os.json`. The Armory of that dev OS lists the local apps and
checks the local feed. The full install, update and relaunch needs an installed MSI: use `demo` (or `install` + `update`).

## A release BattalionOS takes a release build from a local repo (the `local` OS channel)

OS-LOCAL-CHANNEL-1. A release BattalionOS has a third OS update channel, `local`, offered in the Armory's BattalionOS row only
while at least one local repo is added (Armory > Local repos). It reads `os/latest.json` from every local repo and offers the
newest version. Nothing about trust changes:

- the installer must verify under the OS release key this device pins (`os-key.json`, else the build's); a local feed never
  brings a key (its `publicKeyPq`, `publicKeyPqRotations` and `publicKeyRotations` are dropped);
- an installer signed by any other key (the LocalTest key above) is refused before it is read, with a message naming both keys;
- the installer url is a path relative to the feed or a `file:` url inside the repo, or loopback http on `127.0.0.1` / `[::1]`
  with no redirect. A LAN or remote http host, https, `localhost` and anything outside the repo folder are refused.

OS-LOCAL-CHANNEL-2:

- the feeds are tried newest first and the first valid one is offered: a repo whose feed is broken, names a refused installer
  url or has no entry for this platform never blocks the others. What was passed over, and why a check failed, is the OS
  state's `error` (`os_update_state` / `os_armory_os_state`), shown under the BattalionOS row;
- an installer the OS refused (wrong signing key, broken signature) clears its offer at once (the "is ready" notice goes), is
  never offered again while the OS runs, and the next newest valid build is offered instead. The refusal is the state's
  `refused` (`{version, reason}`); the failed call ends with `[update_refused]` (a download or an app that would not stop:
  `[update_failed]`), so it is never read as an Armory app that cannot reach the OS;
- adding, removing or linking a local repo, or publishing its `os/latest.json`, is a source change: the OS sends its update
  state again (`os://os-update`, the Armory's `os_armory_os_update`), so an open BattalionOS row shows the new channel list;
- when the last local repo goes, a device on `local` is put back on the channel it was on before (else `stable`), stored in
  `os-channel.json`, so a repo added later does not move it back to `local`.

OS-LOCAL-OFFER-1: `stable` and `prerelease` read the local repos' `os/latest.json` too and offer the newer of the two (the
channel's own on a tie), so nobody has to pick `local` to see a newer local build. The same trust rules apply. A broken local
feed is shown as the state's `error` and never hides the channel's answer.

To publish a CI-signed release MSI for it (the MSI, its `.msi.sig`, and the CI `latest.json` when it is beside them):

```powershell
scripts/local-os-repo.ps1 publish-release -Msi <folder>\BattalionOS_0.2.19_x64_en-US.msi
```

It writes `<ReleaseRoot>\os\<version>\` and `<ReleaseRoot>\os\latest.json` (default `ReleaseRoot`:
`%USERPROFILE%\BattalionOS Files\Dev\local-os-release`, never the test repo, so the 0.90.x test feed is untouched) and an
empty `catalog.json` so the folder can be linked: Armory > Local repos > Add folder..., then BattalionOS > Channel: `local`.
An MSI signed by the local test key is refused. So is a test build (`-TestBuild`), whoever signed it:
`packaging/test-doors.ps1` reads the program in the MSI. `publish` takes one only under the LocalTest identity and the local test key,
and `release-os.ps1` signs no test build with the release key.

## Dev builds and the MSI version

INTEG-13. A local QA build of the OS carries the version of the NEXT release with `-dev.<N>`: after 0.2.19 the QA builds
are `0.2.20-dev.1`, `0.2.20-dev.2`, ..., and the release is `0.2.20`. The OS compares versions with semver precedence
(`battalion_app_api::Version`, used by `os_newer`): numeric tag parts compare as numbers, and a release comes after every
pre-release of it. So the local channel offers `0.2.20-dev.1` over an installed 0.2.19, `dev.10` after `dev.9`, the release
`0.2.20` over every dev build, and never a dev build to the release it leads to (tests: `net.rs`
`dev_builds_order_between_the_last_release_and_the_next`, `tests/osupdate.rs`
`the_local_channel_offers_dev_builds_in_order_and_the_release_after_them`).

An MSI ProductVersion is numeric only, and Windows Installer compares only its first three fields (major and minor at most
255, the third at most 65535); a fourth field is ignored, so it cannot tell dev.1 from dev.2. `packaging/msi-version.ps1`
maps the OS version into the third field, and `release-os.ps1` sets it as `bundle.windows.wix.version` for every build:

| OS version | MSI ProductVersion |
|---|---|
| `<major>.<minor>.<patch>-dev.<N>` (N = 1..98) | `<major>.<minor>.<patch * 100 + N>` |
| `<major>.<minor>.<patch>` (a release) | `<major>.<minor>.<patch * 100 + 99>` |

| Build | MSI | Upgrades over |
|---|---|---|
| 0.2.19 (installed, before the mapping) | 0.2.19 | |
| 0.2.20-dev.1 | 0.2.2001 | 0.2.19 |
| 0.2.20-dev.2 | 0.2.2002 | 0.2.20-dev.1, 0.2.19 |
| 0.2.20 | 0.2.2099 | every 0.2.20 dev build, 0.2.19 |
| 0.2.21-dev.1 | 0.2.2101 | 0.2.20 |
| 0.3.0-dev.1 / 0.3.0 | 0.3.1 / 0.3.99 | any 0.2.x |

Each build gets a new ProductCode and the same UpgradeCode, so each one is a major upgrade of the one before
(`packaging/windows/main.wxs` `MajorUpgrade`); an older one is refused with the downgrade message. The mapping is one way:
once a release uses it, no later build may go back to a plain `x.y.z` MSI version (0.2.21 as `0.2.21` would be below
0.2.2099). Limits: patch at most 654, N at most 98. The file name and `latest.json` keep the OS version
(`BattalionOS_0.2.20-dev.1_x64_en-US.msi`); Apps & features shows the MSI version. The local repo demo compares the installed
product with the mapped version. Test: `pwsh packaging/tests/msi-version.test.ps1` (also run by the release workflow).

A dev build is built by the release workflow as a dry run only (`os-desktop-release`, `version=0.2.20-dev.1`, `dry_run=true`;
the workflow refuses a `-dev.N` version that is neither a dry run nor a pre-release), signed with the release key, and staged in
`%USERPROFILE%\BattalionOS Files\Dev\local-repo-staging\os\<version>\` for QA; after QA it is published to a local repo with
`scripts/local-os-repo.ps1 publish-release -Msi <staged MSI> -ReleaseRoot <repo>`. A bundled app's package name may carry a
pre-release too (`armory-1.4.0-dev.1-windows-x86_64.bosapp`).

## Install updates automatically (AUTO-UPDATE-1)

Settings > Updates (Armory > the BattalionOS row) has "Install updates automatically", per device, for the OS and for apps,
with optional quiet hours and "only when I am away". It is `<home>/auto-update.json`; the apps default to on, the OS to on
only in the real product home on a desktop (a sandbox or test home never installs a build by itself unless a test installer
stands in for msiexec: `BATTALION_OS_UPDATE_INSTALLER`, test builds only). A newer signed build found on the device's channel
(the `local` channel included) goes through the same download, verify, stop-apps and BOS-P0-1 helper path as the button; it is
never a downgrade, never a build this device refused, and the helper rolls back an unhealthy start. A paired phone is offered
the pending build as an `os.update` request over the approval seam ("Update PC now"); an approval runs the same path, ignoring
quiet hours, and the phone gets a notice at the start and, after the restart, the result. NEVER run msiexec on a dev PC to
prove it: use the stand-in installer in a sandbox home.

When it runs (AUTO-UPDATE-LIVE-1): at start, after every change of the local repos the OS notices (a build published to
`os/latest.json` installs within seconds), and on a timer: every `armory.osLocalCheckMs` (os.json, default 15 min, 0 = daily)
on the `local` channel, once a day on the others. Every pass writes one `auto (timer|sources): ...` line to
`<home>/logs/os-update.log` (and os.log): nothing newer, installing X -> Y, or why the build waits (`QuietHours`, `NotIdle`,
`Off`, `Refused`, `Sandbox`). With no `auto-update.json` nothing holds an install: no quiet hours and no "only when away".
