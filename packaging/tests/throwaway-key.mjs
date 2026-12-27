// SPDX-License-Identifier: MPL-2.0
// A throwaway minisign key WITH a password, as the OS key has one, for tests and rehearsals. Never for anything that is published.
//   BATTALION_UPDATER_KEY_PASSWORD=<any> node packaging/tests/throwaway-key.mjs <new key file> [tauri.conf.json of a scratch copy]
// With a tauri.conf.json its trusted key is replaced by this one, so a scratch copy of BattalionOS trusts what it signs.
import { randomBytes, scryptSync } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { publicKeyLine, throwawayKey } from "../../templates/page-app/scripts/minisign.mjs";

/** The text of the key file, and the public key as tauri.conf.json holds it. The scrypt limits are small, so a test is quick. */
export function make(password) {
  const k = throwawayKey();
  const body = Buffer.concat([k.keyId, k.seed, k.publicKey, Buffer.alloc(32)]);
  const [salt, ops, mem] = [randomBytes(32), 32768n, 16777216n];
  // What minisign derives from these limits: N = 2^10, r = 8, p = 1.
  const stream = scryptSync(password, salt, 104, { N: 1024, r: 8, p: 1 });
  const head = Buffer.alloc(54);
  head.write("EdScB2", 0);
  salt.copy(head, 6);
  head.writeBigUInt64LE(ops, 38);
  head.writeBigUInt64LE(mem, 46);
  const text = `untrusted comment: THROWAWAY key, never publish with it\n${Buffer.concat([head, Buffer.from(body.map((x, i) => x ^ stream[i]))]).toString("base64")}\n`;
  return { text, pubkey: Buffer.from(`untrusted comment: THROWAWAY minisign public key\n${publicKeyLine(k)}\n`).toString("base64") };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [file, conf] = process.argv.slice(2);
  const password = process.env.BATTALION_UPDATER_KEY_PASSWORD;
  if (!file || !password) {
    console.error("usage: BATTALION_UPDATER_KEY_PASSWORD=<any> node throwaway-key.mjs <new key file> [tauri.conf.json]");
    process.exit(2);
  }
  const k = make(password);
  writeFileSync(file, k.text, { flag: "wx", mode: 0o600 });
  if (conf) {
    const c = JSON.parse(readFileSync(conf, "utf8"));
    c.plugins.updater.pubkey = k.pubkey;
    writeFileSync(conf, `${JSON.stringify(c, null, 2)}\n`);
  }
  console.log(`throwaway key written${conf ? ", and trusted by that tauri.conf.json" : ""}`);
}
