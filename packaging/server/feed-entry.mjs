// SPDX-License-Identifier: MPL-2.0
// PEER-UPDATE-1: sign a server bundle (make-bundle.sh) and put it in an OS feed, so a desktop that reads that feed offers it to its
// paired servers (feed key `linux-x86_64-server`).
//
//   node packaging/server/feed-entry.mjs <latest.json> <bos-server-<version>-linux-x86_64.tar.gz> <secret.key> [--url <https url>] [--kit-json <kit.json>]
//
// For a local repo linked in BattalionOS: <latest.json> is <repo>/os/latest.json and the bundle lies beside it or in a folder below it
// (its url is then its path from there, which only a linked repo's feed may hold). A published feed needs --url. The other
// platforms of the feed stay as they are, so the version must be the feed's; a feed that is not there yet is made. The key is read
// from the file given and its password from BATTALION_UPDATER_KEY_PASSWORD (os-key.mjs), never printed. Writes nothing when anything is wrong.
// SERVER-KIT-1: --kit-json also writes what lies beside a server kit that is copied by hand or built in: its version and signature.
// release-kit.ps1 makes a whole kit and calls this; publish-kit.mjs puts one in a local repo.
import { createHash } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { basename, dirname, isAbsolute, relative, resolve } from "node:path";
import { signBytes } from "../../templates/page-app/scripts/minisign.mjs";
import { openKey } from "./os-key.mjs";

const KEY = "linux-x86_64-server";
const fail = (m) => {
  console.error(`feed-entry: ${m}`);
  process.exit(1);
};
const [feedFile, bundle, keyFile, ...flags] = process.argv.slice(2);
const opt = { "--url": undefined, "--kit-json": undefined };
let wrong = flags.length % 2 === 1;
for (let i = 0; i + 1 < flags.length; i += 2) flags[i] in opt ? (opt[flags[i]] = flags[i + 1]) : (wrong = true);
const given = opt["--url"];
if (!feedFile || !bundle || !keyFile || wrong || (given !== undefined && !/^https:\/\/\S+$/.test(given))) fail("usage: feed-entry.mjs <latest.json> <bundle.tar.gz> <secret.key> [--url <https url>] [--kit-json <kit.json>]");
const version = /^bos-server-(\d+\.\d+\.\d+(?:-[A-Za-z0-9.]+)?)-linux-x86_64\.tar\.gz$/.exec(basename(bundle))?.[1];
if (!version) fail(`${basename(bundle)} is not named bos-server-<version>-linux-x86_64.tar.gz`);
const path = relative(dirname(resolve(feedFile)), resolve(bundle)).replaceAll("\\", "/");
if (!given && (isAbsolute(path) || path.startsWith("../"))) fail("the bundle must lie beside the feed or below it, or give its --url");
const feed = existsSync(feedFile) ? JSON.parse(readFileSync(feedFile, "utf8")) : { version, notes: "", platforms: {} };
if (feed.version !== version) fail(`the feed is for ${feed.version}, the bundle is ${version}`);
const bytes = readFileSync(bundle);
let key;
try {
  key = openKey(keyFile);
} catch (e) {
  fail(e.message);
}
const minisig = signBytes(key, bytes, basename(bundle));
feed.platforms[KEY] = { signature: Buffer.from(minisig).toString("base64"), url: given ?? path, sha256: createHash("sha256").update(bytes).digest("hex"), size: bytes.length };
if (opt["--kit-json"]) writeFileSync(opt["--kit-json"], `${JSON.stringify({ version, sigs: { signature: feed.platforms[KEY].signature } }, null, 2)}\n`);
writeFileSync(feedFile, `${JSON.stringify(feed, null, 2)}\n`);
console.log(`${feedFile}: ${KEY} ${version}`);
