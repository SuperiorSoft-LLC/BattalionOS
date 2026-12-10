<!-- SPDX-License-Identifier: MPL-2.0 -->
# Changelog

Version numbers are not committed: the release workflows stamp them at build time
([Releasing](docs/wiki/contributing/releasing.md)). Each section below is the release notes for that release.

## Next release (desktop and Android, not released yet): update channels

- **Updates just work on every channel.** The OS update channels are the same on the PC and the phone: stable, prerelease,
  nightly, and local while a local repo is added (PC) or a PC is paired (phone). Nightly reads a local repo's
  `os/nightly.json` for now.
- The BattalionOS row says "Checking…", when it last checked, and what it could not read (GitHub down, no pre-release feed),
  and has **Check now**. BattalionOS checks every 4 hours (`os.json` `osUpdate.checkEveryMinutes`) and when the Armory opens.
- The prerelease channel never quietly falls back to stable: other builds filling the release list are read past, and a
  failed read is shown.
- A LocalTest-signed build in a linked repo is no longer offered (it could never install); the reason is shown instead.
- A build the device refused (wrong key, wrong certificate, wrong hash) is remembered and not offered again, for the OS on
  the PC, the OS on the phone, and apps. A fixed build of the same version is offered.
- An app installed from a folder shows "Update" when a source has a newer build under its key.
- An app channel with no feed says "No builds on the 'nightly' channel yet".
- Phone dev builds: versions are `<next>-dev.N` and the versionCode encodes N, so each dev build updates the last and the
  release updates its dev builds ([docs/versions.md](docs/versions.md)).

## BattalionOS 0.2.19 (desktop, not released yet)

- **BattalionOS terminal.** Command-line tools open in a BattalionOS window of their own, never an outside console
  window. Services "Open in Starbase CLI" uses it.
- **Settings > Path: Open in a terminal.** Runs the tool from your command shell, which stays open after the tool exits.
- **Tool-only apps update.** An app with only command-line tools now updates from the Armory or a folder: the new
  version takes over and its tools follow on the Path. Apps with a process part still roll back if the new version does
  not start.
- **Apps' tools get a writable folder and find each other.** Every program BattalionOS starts, including a tool opened from
  Settings > Path, gets `BOS_APP_DATA` (its app's own data folder, with `XDG_CONFIG_HOME` and `XDG_DATA_HOME` under it), so a
  command-line tool can save its drafts and settings. An app may export variables to every terminal and program
  (`exports.env` in app.json, named after the app); Services uses it so the Starbase CLI from Settings > Path finds Services.
- **Services to Starbase CLI contract.** Services opens an instance with `starbase tui --target services:<target>/<service>`;
  `BOS_SERVICES_TARGET` is the fallback when no `--target` is given, and `BOS_SERVICES_HOME` stays.
- The built-in Armory is 1.3.5: catalog cards line up and strips no longer clip their first card, the update list
  shows a new version without a reload, and a raised Armory window reads the update list again.
- **Notifications inside BattalionOS.** An app's notification shows as a card at the bottom right of the BattalionOS
  desktop and in a new bell list in the taskbar tray, never as a Windows toast. Clicking one opens the app, as before.
  The "BattalionOS recovered" notice shows there too.
- **App rollback.** An app update that rolls back now waits for the new version's process to finish exiting before its
  files are removed.

## BattalionOS for Android 0.1.23 (versionCode 123, not released yet)

- The built-in Armory is 1.3.5: catalog cards line up, the update list shows a new version without a reload, and a
  raised Armory window reads the update list again.

## BattalionOS 0.2.18 (desktop, not released yet)

- **BattalionOS Path.** The OS has its own search path for command-line tools. Apps can ship CLI tools and MCP (stdio)
  servers, which every process the OS starts can find by name. Settings > Path adds folders and can make the tools
  available in outside terminals. Works on Linux and Windows.
- **Tool-only packages.** A package with only command-line entries is valid: it appears in the Armory and Settings >
  Path, with no desktop icon. Catalog entries show this before you install, and developer mode accepts a tool-only folder
  and links its tools.
- **Phone to PC over Tailscale** or any private overlay network: the phone learns the PC's current addresses.
- **Linux.** Programs keep their execute permission through packaging and install, page apps pack for Linux by default,
  app child processes end with the OS, and the workspace compiles and passes its tests.
- **App manifests.** The schema requires `library` for a process part (`exec` is refused); `bos-pack` says which
  `--platforms` to pass.
- **Security.** Hybrid post-quantum TLS, dual-signature (Ed25519 + ML-DSA-65) verification for app packages and OS
  updates, signing-key rotation records, algorithm tags with SHA-384 pins, and a per-start token that fails closed.
- **SSH.** One-time password login.
- **Licensing.** App templates are Apache-2.0; the OS stays MPL-2.0.

## BattalionOS for Android 0.1.22 (versionCode 122, not released yet)

- Reaches your PC over Tailscale or any private overlay network.
- The security changes listed for 0.2.18 (post-quantum TLS, dual signatures, key rotation, algorithm tags).
- Tool-only packages are accepted and listed.
- The built-in Armory is 1.3.2: catalog entries show a Tool badge and the tool list before you install, and tool-only
  apps get no Open button.
