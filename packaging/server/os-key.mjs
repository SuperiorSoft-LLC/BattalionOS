// SPDX-License-Identifier: MPL-2.0
// SERVER-KIT-2: the OS signing key, opened to sign a server kit and the apps inside it.
//
//   node packaging/server/os-key.mjs <secret key file> <tauri.conf.json> [file ...]
//
// Opens the key and refuses it unless it is the one the BattalionOS of that tauri.conf.json trusts (so a wrong key or password stops a
// release before its long build). Then signs each file beside it (<file>.minisig) and checks what it wrote.
// The key's password comes from the ENVIRONMENT only (BATTALION_UPDATER_KEY_PASSWORD, as for release-os.ps1). Neither is ever printed.
import { readFileSync, writeFileSync } from "node:fs";
import { basename } from "node:path";
import { pathToFileURL } from "node:url";
import { parseSecretKey, publicKeyLine, signBytes } from "../../templates/page-app/scripts/minisign.mjs";
import { keyLine, verifyMinisig } from "../verify-minisig.mjs";

export const PASSWORD = "BATTALION_UPDATER_KEY_PASSWORD";

export function openKey(file, env = process.env) {
  try {
    return parseSecretKey(readFileSync(file, "utf8"), env[PASSWORD] ?? "");
  } catch (e) {
    throw new Error(e.message.replaceAll("BOS_APP_SIGNING_KEY_PASSWORD", PASSWORD));
  }
}

/** The public key the BattalionOS of this tauri.conf.json trusts. */
export const trustedKey = (conf) => JSON.parse(readFileSync(conf, "utf8")).plugins.updater.pubkey;

export function signFiles(key, pubkey, files) {
  if (publicKeyLine(key) !== keyLine(pubkey)) throw new Error("this is not the key this BattalionOS trusts (plugins.updater.pubkey in tauri.conf.json)");
  for (const f of files) {
    const data = readFileSync(f);
    const sig = signBytes(key, data, basename(f));
    verifyMinisig(data, sig, pubkey);
    writeFileSync(`${f}.minisig`, sig);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [keyFile, conf, ...files] = process.argv.slice(2);
  try {
    if (!keyFile || !conf) throw new Error("usage: os-key.mjs <secret key file> <tauri.conf.json> [file ...]");
    signFiles(openKey(keyFile), trustedKey(conf), files);
    console.log(files.length ? `signed: ${files.map((f) => basename(f)).join(", ")}` : "the key opens and is the one this BattalionOS trusts");
  } catch (e) {
    console.error(`os-key: ${e.message}`);
    process.exit(1);
  }
}
