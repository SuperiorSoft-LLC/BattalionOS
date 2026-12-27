// SPDX-License-Identifier: MPL-2.0
// SERVER-KIT-2: put a signed server kit (release-kit.ps1) in a local repo a BattalionOS links, beside the OS of the same version.
//
//   node packaging/server/publish-kit.mjs <folder of release-kit.ps1> <local repo> [--conf <tauri.conf.json>]
//
// After the OS itself: the repo's os/latest.json must offer the kit's version already. Nobody downloads the kit because of this; a
// desktop gets it when a person uses "Add a server" (or updates a paired server).
// Checked before anything is written: the kit's SHA-256, and its signature by the key of --conf (default: this checkout's). Then
//   os/<version>/bos-server-<version>-linux-x86_64.tar.gz   the kit, copied whole before anything names it
//   os/<version>/latest.json, os/latest-http.json, os/latest.json   get the entry `linux-x86_64-server`; nothing else in them changes
// Only the newest kit is kept: the kits of other versions are removed there, with their entries. Their installers stay.
import { copyFileSync, existsSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { verifyMinisig } from "../verify-minisig.mjs";
import { sha256 } from "./gather-kit-apps.mjs";
import { trustedKey } from "./os-key.mjs";

const KEY = "linux-x86_64-server";
const KIT = /^bos-server-.+-linux-x86_64\.tar\.gz$/;
const fail = (m) => {
  console.error(`publish-kit: ${m}. Nothing was published.`);
  process.exit(1);
};
const read = (f) => JSON.parse(readFileSync(f, "utf8").replace(/^﻿/, ""));
const write = (f, v) => {
  writeFileSync(`${f}.tmp`, `${JSON.stringify(v, null, 2)}\n`);
  renameSync(`${f}.tmp`, f);
};
const mb = (n) => `${(n / 1e6).toFixed(1)} MB`;

const [from, repo, flag, value] = process.argv.slice(2);
if (!from || !repo || (flag !== undefined && (flag !== "--conf" || !value))) fail("usage: publish-kit.mjs <folder of release-kit.ps1> <local repo> [--conf <tauri.conf.json>]");
const conf = value ?? fileURLToPath(new URL("../../crates/battalion-desktop/tauri.conf.json", import.meta.url));
const os = join(repo, "os");
const offered = join(os, "latest.json");
for (const f of [join(from, "latest.json"), offered]) if (!existsSync(f)) fail(`there is no ${f}`);
const made = read(join(from, "latest.json"));
const { version } = made;
const entry = made.platforms?.[KEY];
if (!entry || basename(entry.url) !== `bos-server-${version}-linux-x86_64.tar.gz`) fail(`${from} holds no server kit`);
const feed = read(offered);
if (feed.version !== version) fail(`this repo offers BattalionOS ${feed.version}, the kit is ${version}: publish BattalionOS ${version} first`);
const dir = join(os, version);
if (!existsSync(join(dir, "latest.json"))) fail(`there is no ${join(dir, "latest.json")}`);

const name = basename(entry.url);
const kit = join(from, name);
if (!existsSync(kit)) fail(`there is no ${kit}`);
const bytes = readFileSync(kit);
if (sha256(bytes) !== entry.sha256) fail("the kit is not the one its feed entry describes (SHA-256)");
try {
  verifyMinisig(bytes, Buffer.from(entry.signature, "base64").toString("utf8"), trustedKey(conf));
} catch (e) {
  fail(`the kit's signature: ${e.message}`);
}

copyFileSync(kit, join(dir, `${name}.part`));
if (sha256(readFileSync(join(dir, `${name}.part`))) !== entry.sha256) fail("the copy is not whole");
renameSync(join(dir, `${name}.part`), join(dir, name));
const put = (f, v, url) => {
  v.platforms[KEY] = { ...entry, url };
  write(f, v);
};
const at = `${version}/${name}`;
put(join(dir, "latest.json"), read(join(dir, "latest.json")), at);
// The same offer with server urls, for test instances (local-os-repo.ps1): the part before the version is the server's.
const httpFile = join(os, "latest-http.json");
if (existsSync(httpFile)) {
  const http = read(httpFile);
  const url = http.platforms["windows-x86_64"]?.url ?? "";
  if (http.version === version && url.includes(`/os/${version}/`)) put(httpFile, http, url.slice(0, url.indexOf(`/os/${version}/`) + 4) + at);
}
// Last: what a desktop reads.
put(offered, feed, at);
console.log(`published the server kit ${version} (${mb(bytes.length)}): ${join(dir, name)}`);

for (const v of readdirSync(os)) {
  const d = join(os, v);
  if (v === version || !statSync(d).isDirectory()) continue;
  for (const old of readdirSync(d).filter((f) => KIT.test(f))) {
    const f = join(d, "latest.json");
    const l = existsSync(f) ? read(f) : null;
    if (l?.platforms?.[KEY]) {
      delete l.platforms[KEY];
      write(f, l);
    }
    console.log(`removed the old server kit ${old} (${mb(statSync(join(d, old)).size)})`);
    rmSync(join(d, old));
  }
}
