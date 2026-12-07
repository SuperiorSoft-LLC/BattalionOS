<!-- SPDX-License-Identifier: MPL-2.0 -->
# Changelog

Version numbers are not committed: the release workflows stamp them at build time
([Releasing](docs/wiki/contributing/releasing.md)). Each section below is the release notes for that release.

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
