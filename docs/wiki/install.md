# Install BattalionOS

## Windows

1. Download an MSI from the [releases page](https://github.com/SuperiorSoft-LLC/BattalionOS/releases). Desktop releases
   are tagged `bos-v<version>`.
2. Run it. It installs **for your user only**; no admin rights are needed.
3. The installer has one extra page, **Install apps**, listing the apps to add at first start.

### Which MSI

Each release builds one MSI per **suite**: the OS plus the apps it installs on first start. Suites are data files in
`packaging/suites/` (see `packaging/README.md`).

| Suite | File | Apps at first start |
|---|---|---|
| `core` | `BattalionOS_<ver>_core_x64.msi` | none: just the OS, with the Armory and Files |
| `infantry` (default) | `BattalionOS_<ver>_infantry_x64.msi`, also published as `BattalionOS_<ver>_x64_en-US.msi` | Infantry AI |

Every MSI carries the **Armory** and **Files** as bundled apps, signed with the OS publisher key. At every start the
OS reinstalls a bundled app that is missing, broken or older than the bundled copy (Start > Repair Armory does the same
by hand). After that they update from their own catalog entries, with no OS release.

Silent install without the first-start apps:

```
msiexec /i BattalionOS.msi /qn INSTALL_INFANTRY=0
```

### First start

The first time it opens, BattalionOS installs the apps the installer left checked, in the background, through the
Armory. If you are offline, nothing is half installed; it tries again at the next start (or press Retry). It runs only
once: an app you remove later is not put back. (`crates/battalion-host/src/firstrun.rs`)

### Where your data lives

| What | Where |
|---|---|
| The OS home (settings, apps, logs, keystore) | `%LOCALAPPDATA%\SuperiorSoft\BattalionOS` (`crates/battalion-host/src/paths.rs`) |
| Settings | `os.json` in the OS home ([reference](reference/settings.md)) |
| Each app's data | `<home>/data/<app id>/`, unless the app names its own folder |
| The OS's own log | `<home>/logs/os.log`; each app's log is `<home>/logs/<app id>.log` |

Uninstalling the OS removes the program folder only. The OS home (apps, their data) stays.

### Updates

BattalionOS updates itself from its own signed feed. The Armory shows the OS as one row in **Installed**, with its
channel (`stable` or `prerelease`). An update downloads and verifies the signature first, then stops every app cleanly,
runs the installer (per user) and starts again; the apps that were running start again. A new version that does not
start healthy is rolled back automatically.

### Start an app from outside

`BattalionOS.exe --open <app id>` opens that app (or hands the request to the running OS). The OS keeps one Start menu
shortcut per installed app under **BattalionOS Apps**.

## Android

BattalionOS also runs as one Android app (package id `org.battalionos.os`). That app **is the OS**: the same shell, the
same Armory, the same app states. Apps on a phone are page-only (see [BattalionOS on a phone](phone.md)).

1. Download the APK from the release tagged `bos-android-v<version>` on the
   [releases page](https://github.com/SuperiorSoft-LLC/BattalionOS/releases). Android builds are published as
   **pre-releases** today.
2. Allow installs from your browser or file manager when Android asks, and install it.
3. Needs Android 9 (API 28) or later, arm64.

Updates: the Android OS reads its own feed (`bos-android.json`) and downloads the new APK; Android then shows its own
update confirm. Your apps and their data are kept. (`crates/battalion-android/src/selfupdate.rs`)

## Planned

- **Install profiles** (planned): download-time profiles replace suites, so no OS build carries a default app; the
  apps suggested at first start come from the profile you picked.
