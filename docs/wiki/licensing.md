# Licensing

**BattalionOS is licensed under the Mozilla Public License 2.0 (MPL-2.0).** It is the foundation that apps rely on, so
it is licensed to keep the core open and stable: changes to its files stay open, while anything built on top may use
any license.

Not legal advice. The full text is `LICENSE-MPL-2.0` at the repository root. Each crate states its license in the
`license` field of its `Cargo.toml`, and each source file carries an `SPDX-License-Identifier` header.

## What MPL-2.0 means

- **File-level copyleft.** If you change a BattalionOS file and ship it, that file stays MPL-2.0 and its source stays
  available.
- **Larger works are yours.** You may combine MPL-2.0 code with code under any other license, open or closed. Only the
  MPL files themselves carry the obligation.
- **Patent grant.** Contributors grant a patent license for their contributions.

## For an app author

Your app is yours: license it as you like. An app talks to BattalionOS through the app contract (`app.json`, the
catalog and feed formats, the C ABI, the page messages and the capability endpoint), so the OS's license does not
reach your app's own code. Name your app's license in its `app.json` `license` field (an SPDX id); the Armory shows it.

Apps made by SuperiorSoft LLC (the Armory, Files, Services and others) live in their own repositories, each with its own
license file.

## The name

The license covers the code, not the name or logo. SuperiorSoft LLC owns the BattalionOS name; forks should rename.
