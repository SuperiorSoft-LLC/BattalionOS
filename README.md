# BattalionOS

<p align="center"><img src="https://img.shields.io/badge/status-alpha-orange" alt="Status: alpha"></p>

> **BattalionOS is in alpha.** Expect breaking changes, rough edges and missing features. Please [report issues](https://github.com/SuperiorSoft-LLC/BattalionOS/issues).

The core and shell that Infantry AI runs on: an OS that installs, runs, updates and removes **apps**, on Windows and as
an Android app. Work happens on the `battalion-os` branch.

## The core is abstract

The OS core is abstract: it names no app and carries no app's engine. Every tool is an app, installed, updated and removed
through the Armory like any other. An app that needs native code (a server, Docker, SSH, a database) ships it as a sidecar
through the one generic capability, its `app.json` `process` part: a library in the app's own signed package that the OS
runs in its own worker process and Job Object, with the app's own state folder and no OS secrets, and whose loopback url
only that app's page may reach ([docs/app-abi.md](docs/app-abi.md)). The Services app (SVC-APP-1) is one:
[SuperiorSoft-LLC/battalionos-services](https://github.com/SuperiorSoft-LLC/battalionos-services) holds the app and its
engine; this repository holds nothing of it.

## Docs

| Page | For |
|---|---|
| [docs/apps/overview.md](docs/apps/overview.md) | What an app is and who manages it |
| [docs/apps/create.md](docs/apps/create.md) | `app.json`, every field; developing an app with live reload (`scripts/bos-dev.ps1`) |
| [docs/apps/package-and-sign.md](docs/apps/package-and-sign.md) | The `.bosapp` package, the author key, the feed |
| [docs/apps/armory.md](docs/apps/armory.md) | The Armory (the OS's app manager and updater): catalogs, install, update, rollback, remove |
| [docs/apps/android.md](docs/apps/android.md) | BattalionOS on Android: page-only apps |
| [docs/apps/path.md](docs/apps/path.md) | The BattalionOS Path: the OS's own search path for command-line tools; an app's `cli` tools |
| [docs/app-abi.md](docs/app-abi.md) | The C ABI of an app's library |
| [docs/commands.md](docs/commands.md) | The OS window's commands, events and the frame an app page runs in |
| [packaging/README.md](packaging/README.md) | The Windows installer (MSI) and first run |
| [docs/local-repo.md](docs/local-repo.md) | A local OS update feed and app catalog: test an OS update (N to N+1) and app installs with no GitHub release |
| [docs/signing-keys.md](docs/signing-keys.md) | Settings > Signing keys: keep, back up and use the keys that sign updates; what a release job can and cannot get |
| [docs/remote-apps.md](docs/remote-apps.md) | What an app must do to run remotely: nothing. One address per app, and what still does not work |
| [docs/pairing.md](docs/pairing.md) | Pairing two BattalionOS installs: a generic peer link with per-device grants (Files first), the store, the commands |

## Layout

| Part | Path | Licence |
|---|---|---|
| OS host (app manager, Armory, page runner) | `crates/battalion-host` | MPL-2.0 |
| OS desktop shell and its UI | `crates/battalion-desktop` | MPL-2.0 |
| OS as an Android app | `crates/battalion-android` | MPL-2.0 |
| App contract (`app.json`, catalog, feed, ABI) | `crates/battalion-app-api` | MPL-2.0 |
| App page client (`@battalionos/app-api`) | `packages/app-api` | MPL-2.0 |
| Demo app and page-only app fixtures | `fixtures/` | MPL-2.0 |
| App templates (what a new app is copied from) | `templates/` | Apache-2.0 |

BattalionOS is licensed under the Mozilla Public License 2.0 (LICENSE-2, owner decision 2026-12-04): the full text is the root [LICENSE](LICENSE), and each crate holding its own `LICENSE` carries the same text. Source files carry an `SPDX-License-Identifier: MPL-2.0` header (`crates/battalion-host/tests/licence.rs` checks it). MPL-2.0 is file-level: an app that uses the app contract or the client unchanged keeps its own licence for its own files. Third-party code keeps its own licence. The app templates under `templates/` are the exception (LICENSE-FIX-1, 2026-12-06): they are Apache-2.0, each with its own `LICENSE`, so an app copied from one starts as Apache-2.0.
