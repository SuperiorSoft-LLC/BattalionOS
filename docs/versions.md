<!-- SPDX-License-Identifier: MPL-2.0 -->
# Version numbers: releases, dev builds and the codes the installers compare

UPDATE-CHANNELS-2 (Infantry ticket 0a90a84e). Owner rule: **an iteration never takes a new release number.** Between two
releases every build is `<next release>-dev.<N>`: after 0.2.20 the builds are `0.2.21-dev.1`, `0.2.21-dev.2`, ..., then the
release `0.2.21`. The same rule holds for the desktop OS, the phone OS and apps.

## The order

Versions compare by semver precedence (`battalion_app_api::Version`, used by `os_newer` and every app update):

```text
0.2.20  <  0.2.21-dev.1  <  0.2.21-dev.2  <  ...  <  0.2.21-dev.10  <  0.2.21  <  0.2.22-dev.1
```

Numeric tag parts compare as numbers (`dev.10` after `dev.9`), and a release comes after every one of its dev builds. So on
every channel each dev build is offered over the one before, and the release over its dev builds. No build is ever offered
below the installed one (a channel switch never downgrades: the device waits until the channel passes it).

## Desktop OS: the MSI ProductVersion

Windows Installer compares only three numeric fields, so `packaging/msi-version.ps1` maps the OS version into the third
([local-repo.md](local-repo.md), "Dev builds and the MSI version"):

| OS version | MSI ProductVersion |
|---|---|
| `X.Y.Z-dev.N` (N = 1..98) | `X.Y.(Z*100 + N)` |
| `X.Y.Z` | `X.Y.(Z*100 + 99)` |

## Phone OS: the Android versionCode

Android installs only a build whose `versionCode` is above the installed one. The code encodes the dev number the same way:

```text
versionCode = major*1000000 + minor*10000 + patch*100 + N        N = 1..98 for X.Y.Z-dev.N, 99 for the release X.Y.Z
```

| Version | versionCode |
|---|---|
| 0.1.27-dev.1 | 12701 |
| 0.1.27-dev.2 | 12702 |
| 0.1.27 | 12799 |
| 0.1.28-dev.1 | 12801 |
| 1.2.3 | 1020399 |

Limits: minor and patch below 100, N at most 98. One rule, three places that must agree:

- `crates/battalion-host/src/armory/osupdate.rs` `version_code` (what the phone's update check compares a feed against);
- `scripts/version-code.sh` (`--test` checks it);
- `.github/workflows/android-release.yml` (computes it from the version; a `version_code` input must equal it, or stay empty).

Builds up to 0.1.26 used `major*10000 + minor*100 + patch` (0.1.22 = 122). Every new code is above every old one, so a phone
on an old build takes the first new one. A feed whose code is below 10000 is read under the old rule (`code_above`).

The workflow publishes a `-dev.N` build to the pre-release feed (`bos-android.json` on the `bos-android-prerelease` release)
and a release to the stable feed (`bos-android-stable`). A phone on `prerelease` or `nightly` reads both; `stable` reads the
stable one only. The `.dev` debug app (`scripts/android-dev-build.sh`) is a separate app id and reads no feed.

## Apps

An app's version is `X.Y.Z` or `X.Y.Z-dev.N` in its `app.json` and feed; the Armory compares by the same semver precedence.
A dev build goes on the app's `prerelease` (or `nightly`) channel feed, the release on `stable`.

## Channels (all three: desktop OS, phone OS, apps)

| Channel | Reads |
|---|---|
| `stable` | the release feed; plus the local repos (desktop) or paired PCs (phone) when they hold a newer build |
| `prerelease` | stable's sources plus the pre-release builds |
| `nightly` | prerelease's sources plus the nightly feed: a local repo's `os/nightly.json` (desktop), a paired PC's `os/android-nightly.json` (phone). No public nightly is published yet |
| `local` | only the local repos (desktop) or paired PCs (phone); offered while one is added or paired |

The pinned key (desktop) or the installed certificate (phone) decides what installs, on every channel.
