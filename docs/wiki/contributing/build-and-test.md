# Build and test

BattalionOS is a Rust workspace (`Cargo.toml` at the root) with a React shell UI and a TypeScript client package.

| Path | What |
|---|---|
| `crates/battalion-app-api` | The app contract: manifest, catalog, feed, ABI |
| `crates/battalion-host` | The app manager, Armory engine, capability server; the `bos-pack` and `bos-app` tools |
| `crates/battalion-desktop` | The Windows shell (Tauri 2); its UI is `crates/battalion-desktop/ui` |
| `crates/battalion-android` | The Android shell (Tauri 2 mobile) |
| `crates/battalion-keystore`, `crates/battalion-ssh`, `crates/battalion-fs` | Generic OS tools |
| `packages/app-api` | `@battalionos/app-api`, the typed client for app pages |
| `templates/` | App starters (`page-app`, `plain-app`) |
| `packaging/` | The MSI, suites, bundled apps, the release script |
| `scripts/` | The dev OS, the local repo, the publish scan |

## Build

```
cargo build -p battalion-desktop                          # the desktop OS
cargo build --release -p battalion-host --bin bos-pack    # the packer
cargo build -p battalion-host --bin bos-app               # the agent install tool
pnpm --dir crates/battalion-desktop/ui install --frozen-lockfile
pnpm --dir crates/battalion-desktop/ui build              # the shell UI (needed once before an MSI)
```

The Android build is `cargo tauri android build` from `crates/battalion-android` (the release workflow shows the exact
steps); `scripts/android-dev-build.sh` makes a dev build.

After a change in `battalion-desktop`, `battalion-host` or `battalion-fs`, check that the phone app still compiles:
`scripts/phone-check.sh` (a type-check for an arm64 phone; needs the Android NDK, builds no APK). The quick half needs nothing and
runs with the normal tests: `cargo test -p battalion-desktop --no-default-features --test phone_build_guard`.

## Run a dev OS

```powershell
scripts/bos-dev.ps1 -App C:\work\my-app             # a developer build, with an app from its folder
scripts/bos-dev.ps1 -App C:\work\my-app -OsWatch     # also rebuild and restart the OS when its Rust changes
scripts/bos-dev.ps1 -Stop                            # stop it (by recorded pid, never by image name)
```

The dev OS has its own identity and data folder, so it runs beside an installed BattalionOS without touching it.

## Test

Run the tests of what you changed:

```
cargo test -p battalion-host                       # one crate
cargo test -p battalion-host --test armory         # one test file
cargo test -p battalion-desktop --no-default-features --test local_repo_guard --test commands_frozen
pnpm --dir crates/battalion-desktop/ui test
```

Guards worth knowing (they fail the build when a rule is broken):

| Guard | Keeps true |
|---|---|
| `crates/battalion-host/tests/line.rs` | No OS crate depends on an app's plugin host or SDK |
| `crates/battalion-desktop/tests/commands_frozen.rs` | The frozen command list; test-only doors stay behind the `test-update` feature |
| `crates/battalion-desktop/tests/local_repo_guard.rs` | A release never carries the local repo's address, key or test identity |
| `crates/battalion-desktop/tests/dev_tooling_guard.rs` | Developer tooling (catalog submission) stays out of the OS library |

## The publish scan

Before you push, run `scripts/scan`. It fails on secrets, e-mail addresses, private hosts and IPs, absolute user paths,
or a commit author that is not a GitHub noreply identity.

```
scripts/scan                    # every tracked file
scripts/scan --range A..B       # lines added in a range, plus author identities
```

## Rules

- **The core names no app.** If a feature needs the OS, add a generic tool behind a permission, never the feature.
- **One heavy build at a time** on a machine.
- Each source file carries an `SPDX-License-Identifier` header ([Licensing](../licensing.md)).
