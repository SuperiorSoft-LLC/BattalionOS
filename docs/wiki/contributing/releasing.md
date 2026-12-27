# Releasing

Every release is built and signed in CI. Signing keys come from repository secrets only; no workflow ever generates a
key, because an installed OS accepts only updates signed with the key it already trusts.

## Desktop (Windows)

Workflow: `.github/workflows/os-desktop-release.yml`. Started by pushing an annotated tag `bos-v<major>.<minor>.<patch>`
(the tag message becomes the release notes), or by hand with a version.

1. Gathers the bundled apps (`packaging/fetch-bundled.ps1`): each from its own repo's latest release, verified against
   the OS publisher key. A release without them fails. An app whose releases are signed with another key (Files: the
   apps publisher key, STORE-1) carries `"route": "build"` in `packaging/bundled-apps.json`: the OS builds it at its pinned
   `ref` and signs it with the OS key.
2. Runs `packaging/release-suites.ps1`, which builds one MSI per suite with `packaging/release-os.ps1`, signs each with
   the updater (minisign) key, and writes `latest.json`.
3. Publishes to the GitHub release `v<version>`, marked latest. The default suite's MSI is also published as
   `BattalionOS_<ver>_x64_en-US.msi`, which `latest.json` points at, so the in-app updater path never changes.

A `workflow_dispatch` dry run builds and signs every MSI and publishes nothing.

Add a suite: add `packaging/suites/<id>.json` and check it with `pwsh packaging/check-suites.ps1`.

## Android

Workflow: `.github/workflows/android-release.yml`. Started by hand or by an annotated tag `bos-android-v<version>`.

- The release keystore comes from CI secrets; a missing secret fails the run.
- The release is a **pre-release**, never latest.
- The update feed is `bos-android.json` on the repo's own `bos-android-stable` pre-release.
- `versionCode` must be strictly above the installed one.

## Apps

Apps are released from their own repositories, on their own schedule, and reach users through their catalog entries.
No OS release is needed for an app update.

## Before a release

- Run the tests of what changed and the guards ([Build and test](build-and-test.md)).
- Test the update path with the [local repo tool](local-repo.md) (`demo`).
- Run `scripts/scan`.
