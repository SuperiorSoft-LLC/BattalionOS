// SPDX-License-Identifier: MPL-2.0
// SERVER-KIT-1 (kit-site-proof.sh): "Set up for sites" with the sheet's own code (ui/src/sitesSetup.ts, bundled), and its checklist after.
//   node kit-sites-setup.mjs <the bundle> <desktop url> <its password file> <pairing id> <name> <url> [half]
// half (SETUP-GAP-1): breaks off right after the permission, as a lost link does. Run again without it: goes on from there.
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const [bundle, base, pw, id, name, url, half] = process.argv.slice(2);
const { allowSites, inspect, ready, setUpSites, unfinished } = await import(bundle);
const cli = fileURLToPath(new URL("./devloop-call.mjs", import.meta.url));
const call = async (id, step, fields) => {
  let out;
  try {
    out = execFileSync(process.execPath, [cli, base, pw, "os_peer_setup", JSON.stringify({ ...fields, id, step })], { encoding: "utf8" });
  } catch (e) {
    throw new Error(String(e.stdout || e.message).trim());
  }
  return JSON.parse(out);
};
const before = await inspect(call, id, name, url);
if (half) {
  await call(id, "grant", { capability: "services", write: true });
  console.log(`broken off after the permission; unfinished: ${await unfinished(call, id)}`);
  process.exit(0);
}
console.log(`unfinished before: ${await unfinished(call, id)}`);
const r = await setUpSites(call, id, name, url, before.check);
if (r.ask) await allowSites(call, id, r.state.check.publicUrl || url, r.state.check.publicAddresses);
const { items } = await inspect(call, id, name, url);
for (const i of items) console.log(`  [${i.state}] ${i.text}`);
console.log(`ready: ${ready(items)}; unfinished: ${await unfinished(call, id)}`);
