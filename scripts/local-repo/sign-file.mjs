// SPDX-License-Identifier: MPL-2.0
// BOS-LOCALREPO-1: sign one file with a minisign secret key FILE without a password (the local test key that
// `bos-pack --new-key` writes). Writes <file>.minisig (prehashed `ED`, what the OS verifies). The key is read from the
// path given, never from the command line or the environment, and is never printed.
//   node scripts/local-repo/sign-file.mjs <file> <secret.key>
import { readFileSync, writeFileSync } from "node:fs";
import { basename } from "node:path";
import { parseSecretKey, signBytes } from "../../templates/page-app/scripts/minisign.mjs";

const [file, keyFile] = process.argv.slice(2);
if (!file || !keyFile) {
  console.error("usage: sign-file.mjs <file> <secret.key>");
  process.exit(64);
}
const key = parseSecretKey(readFileSync(keyFile, "utf8"), "");
writeFileSync(`${file}.minisig`, signBytes(key, readFileSync(file), basename(file)));
console.log(`signed ${basename(file)}`);
