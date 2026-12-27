// SPDX-License-Identifier: MPL-2.0
// PAIR-NOW-1: a desktop of one version opens a paired server of another version, as a person does (Start > Computers). The owner's PC
// showed an empty desktop because only equal versions had been tried. What Windows does is done here too: the desktop's page has its
// own address (http://tauri.localhost, another site than the server), and EVERY frame in the window gets `__TAURI__`, which refuses
// each call of a frame ("not allowed by ACL").
//
//   NEAR_URL=http://127.0.0.1:18873 NEAR_DIST=<that version's crates/battalion-desktop/ui/dist> FAR_URL=http://127.0.0.1:18871 \
//   BOS_PASSWORD_FILE=<file> node packaging/server/pair-versions.spec.mjs [--expect desktop|update] [--shot <file.png>]
//
// NEAR_URL: a throwaway bos-server of the desktop's version (the core behind the page); FAR_URL: the server. Both with the owner's
// password in the file. NEAR_GUARD: the script that desktop version runs in every frame after Tauri's own
// (crates/battalion-desktop/src/frame_guard.js of its commit); leave it out for a version that has none (before PAIR-FIX-1). They are paired here, and unpaired at the end. --expect desktop (default): the far desktop is up and goes back.
// --expect update: the frame says to update this computer first. Run it both ways round: old desktop with new server, new with old.
// Needs `playwright` (as parity.spec.mjs). One PASS/FAIL line per check; exits 1 when one fails.
import { createRequire } from "node:module";
import { execSync } from "node:child_process";
import { existsSync, readFileSync, statSync } from "node:fs";
import http from "node:http";
import path from "node:path";

const require = createRequire(import.meta.url);
const loadPlaywright = () => {
  const g = execSync("npm root -g").toString().trim();
  for (const name of ["playwright", "playwright-core", path.join(g, "playwright"), path.join(g, "@playwright", "mcp", "node_modules", "playwright")]) {
    try {
      return require(name);
    } catch {
      /* next */
    }
  }
  throw new Error("playwright is not installed (npm i -g playwright, or set NODE_PATH)");
};
const need = (k) => process.env[k] ?? (() => { throw new Error(`set ${k}`); })();
const opt = (k, d) => { const i = process.argv.indexOf(k); return i > 0 ? process.argv[i + 1] : d; };
const [near, far, dist, expect, shot] = [need("NEAR_URL"), need("FAR_URL"), need("NEAR_DIST"), opt("--expect", "desktop"), opt("--shot", null)];
const password = readFileSync(need("BOS_PASSWORD_FILE"), "utf8").split(/\r?\n/)[0];
let failed = 0;
const check = (what, ok, saw = "") => { console.log(`${ok ? "PASS" : "FAIL"} ${what}${ok ? "" : `: ${saw}`}`); failed += ok ? 0 : 1; };

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".png": "image/png", ".svg": "image/svg+xml", ".woff2": "font/woff2" };
// A real listener on this machine: for a page answered by the test driver Chromium blocks frames to 127.0.0.1.
const pages = http.createServer((q, r) => {
  let f = path.join(dist, path.normalize(new URL(q.url, "http://x").pathname));
  if (!existsSync(f) || statSync(f).isDirectory()) f = path.join(dist, "index.html");
  r.writeHead(200, { "content-type": TYPES[path.extname(f)] ?? "application/octet-stream" });
  r.end(readFileSync(f));
});
await new Promise((ok) => pages.listen(0, "127.0.0.1", ok));
const browser = await loadPlaywright().chromium.launch({ headless: true, args: [`--host-resolver-rules=MAP tauri.localhost:80 127.0.0.1:${pages.address().port}`] });

const START = 'button:has-text("Start")';
/** A page signed in to `base`, for calls to that server. */
async function signedIn(base) {
  const p = await (await browser.newContext()).newPage();
  await p.goto(`${base}/`);
  await p.locator(`#login-user, ${START}`).first().waitFor({ timeout: 20000 });
  if (await p.locator("#login-user").count()) {
    await p.fill("#login-user", "owner");
    await p.fill("#login-password", password);
    await p.click("button[type=submit]");
  }
  await p.locator(START).first().waitFor({ timeout: 20000 });
  return p;
}
const call = (p, cmd, args = {}) => p.evaluate(([cmd, args]) => new Promise((ok) => {
  const w = new WebSocket(`${location.origin.replace("http", "ws")}/v1/ws`);
  w.onopen = () => w.send(JSON.stringify({ id: "x", cmd, args }));
  w.onerror = () => ok({ error: "no connection" });
  w.onmessage = (m) => { const v = JSON.parse(m.data); if (v.id === "x") { w.close(); ok(v.ok ? v.value : { error: v.error ?? "refused", code: v.code }); } };
}), [cmd, args]);
const must = (v, what) => { if (v?.error) throw new Error(`${what}: ${v.error}`); return v; };

const [n, f] = [await signedIn(near), await signedIn(far)];
const ks = await call(n, "os_keystore_status");
if (!ks.unlocked) must(await call(n, ks.exists ? "os_keystore_unlock" : "os_keystore_create", { passphrase: password }), "keystore");
const invite = must(await call(f, "os_peer_pair_start", { url: far }), "pair start");
const { id } = must(await call(n, "os_peer_add", { link: invite.link, code: invite.code, url: far }), "pair");
try {
  const c = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  await c.exposeBinding("nearCall", (src, cmd, args) => (src.frame === src.page.mainFrame() ? call(n, cmd, args ?? {}) : { error: "not the window's own page" }));
  await c.addInitScript(() => {
    const own = window === window.top;
    const quiet = new Proxy({}, { get: (_, k) => (k === "then" ? undefined : async () => (k === "isMaximized" ? false : () => {})) });
    window.__TAURI__ = {
      core: { invoke: async (cmd, args) => {
        if (!own) throw `Command ${cmd} not allowed by ACL`;
        const r = await window.nearCall(cmd, args);
        if (r?.error) throw Object.assign(new Error(r.error), { code: r.code });
        return r;
      } },
      event: { listen: async () => { if (!own) throw "Command plugin:event|listen not allowed by ACL"; return () => {}; } },
      window: { getCurrentWindow: () => quiet },
    };
  });
  if (process.env.NEAR_GUARD) await c.addInitScript({ path: process.env.NEAR_GUARD });
  const p = await c.newPage();
  const log = [];
  p.on("console", (m) => m.type() === "error" && log.push(m.text().replace(/ticket=\w+/g, "ticket=...").slice(0, 200)));
  await p.goto("http://tauri.localhost/");
  await p.locator(START).first().click({ timeout: 20000 });
  await p.locator(`[data-computer="${id}"][data-computer-open]`).click({ timeout: 20000 });
  await p.locator("[data-remote-frame]").waitFor({ timeout: 20000 });
  const there = p.frameLocator("[data-remote-frame]");
  const says = async () => `the frame shows "${(await there.locator("body").innerText({ timeout: 1000 }).catch(() => "nothing")).replace(/\s+/g, " ").slice(0, 160)}" ${log.join(" | ")}`;
  if (expect === "update") {
    const line = there.getByText(/^Update BattalionOS on .+ first, then open this again\.$/);
    check("the window says what to do", await line.waitFor({ timeout: 10000 }).then(() => true, () => false), await says());
    if (shot) await p.screenshot({ path: shot });
    await there.getByRole("button", { name: "Back" }).click({ timeout: 5000 }).catch(() => {});
  } else {
    // An icon on the far desktop: "Start" alone is there too when the page loaded nothing.
    check("the far desktop is up", await there.locator("button[data-app]").first().waitFor({ timeout: 10000 }).then(() => true, () => false), await says());
    check("no refused call is shown", !/not allowed by ACL/.test(await says()), await says());
    if (shot) await p.screenshot({ path: shot });
    await there.getByRole("button", { name: "Start", exact: true }).click({ timeout: 5000 }).catch(() => {});
    check("its Start menu opens", await there.getByRole("menuitem").first().waitFor({ timeout: 5000 }).then(() => true, () => false), await says());
    await p.locator("[data-remote-back]").click();
  }
  check("Back ends on this computer's own desktop", await p.locator("[data-remote-desktop]").waitFor({ state: "detached", timeout: 10000 }).then(() => p.locator(START).first().waitFor({ timeout: 10000 })).then(() => true, () => false), p.url());
} finally {
  await call(n, "os_peer_remove", { id }).catch(() => {});
  for (const x of (await call(f, "os_peer_list").catch(() => ({}))).peers ?? []) if (x.id === id) await call(f, "os_peer_remove", { id }).catch(() => {});
  await browser.close();
  pages.closeAllConnections();
  pages.close();
}
process.exit(failed ? 1 : 0);
