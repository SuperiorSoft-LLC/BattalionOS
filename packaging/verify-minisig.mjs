#!/usr/bin/env node
// SPDX-License-Identifier: MPL-2.0
// BOS-PREINSTALL-1: check a bundled package's .minisig against the OS publisher key before it goes into a release, the way
// the OS (minisign-verify) will at first start: key id, the signature over the file (prehashed "ED": BLAKE2b-512, or "Ed"),
// and the global signature over signature + trusted comment.
//   node packaging/verify-minisig.mjs <file> <public key: the base64 line, a .pub text, or the base64 of a .pub (tauri.conf.json)>
// Exit 0 = verified, 1 = not.
import { createHash, createPublicKey, verify } from "node:crypto";
import { readFileSync } from "node:fs";

const SPKI_ED25519 = Buffer.from("302a300506032b6570032100", "hex");

export function keyLine(text) {
  let t = text.trim();
  const decoded = Buffer.from(t, "base64").toString("utf8");
  if (!t.includes("\n") && decoded.startsWith("untrusted comment")) t = decoded;
  return t.split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !l.startsWith("untrusted comment"))[0];
}

export function verifyMinisig(data, sigText, pubText) {
  const pub = Buffer.from(keyLine(pubText), "base64");
  if (pub.length !== 42 || pub.subarray(0, 2).toString() !== "Ed") throw new Error("not a minisign Ed25519 public key");
  const key = createPublicKey({ key: Buffer.concat([SPKI_ED25519, pub.subarray(10)]), format: "der", type: "spki" });
  const lines = sigText.split(/\r?\n/);
  const sig = Buffer.from(lines[1] ?? "", "base64");
  if (sig.length !== 74) throw new Error("not a minisign signature");
  const alg = sig.subarray(0, 2).toString();
  if (!sig.subarray(2, 10).equals(pub.subarray(2, 10))) throw new Error("signed with another key (key id differs)");
  const msg = alg === "ED" ? createHash("blake2b512").update(data).digest() : alg === "Ed" ? data : null;
  if (!msg) throw new Error(`unknown signature algorithm '${alg}'`);
  if (!verify(null, msg, key, sig.subarray(10))) throw new Error("the signature does not match the file");
  const trusted = (lines[2] ?? "").replace(/^trusted comment: /, "");
  if (!verify(null, Buffer.concat([sig.subarray(10), Buffer.from(trusted)]), key, Buffer.from(lines[3] ?? "", "base64"))) {
    throw new Error("the trusted comment's signature does not match");
  }
}

if (process.argv[1] && import.meta.url.endsWith(process.argv[1].replace(/\\/g, "/").split("/").pop())) {
  const [file, pub] = process.argv.slice(2);
  try {
    if (!file || !pub) throw new Error("usage: verify-minisig.mjs <file> <public key>");
    verifyMinisig(readFileSync(file), readFileSync(file + ".minisig", "utf8"), pub);
    console.log(`verified: ${file}`);
  } catch (e) {
    console.error(`verify-minisig: ${file}: ${e.message}`);
    process.exit(1);
  }
}
