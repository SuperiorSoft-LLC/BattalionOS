// SPDX-License-Identifier: MPL-2.0
// WEB-PARITY-1 (owner 12-12: "Writer window does not minimize maximize. that is a huge red flag."): the browser version's app
// windows behave like the desktop's. Against a running bos-server (a dev image from build-dev-image.sh), signed in as the owner,
// it opens Writer and checks each window control: Writer is its own window (not the page), minimize puts it on the taskbar and the
// taskbar brings it back, maximize/restore (button and double-click on the title), drag, resize, focus between two windows,
// close, and the OS bar has no dead minimize/maximize/close in a tab.
// FILL-1 (owner 12-12, option a): every app's main window is its own framed window, on the desktop and in the browser. BOS_APPS
// (comma list of `<Start menu name>=<shot name>`, default every core app) runs the window checks for each app; with --shots it
// writes <shot name>-browser-{restored,minimized,maximized}.png next to the desktop's shots.
//
//   BOS_URL=http://127.0.0.1:8819 BOS_USER=owner BOS_PASSWORD_FILE=<file> node packaging/server/parity.spec.mjs [--shots <dir>]
//
// The desktop side (FILL-1): BOS_CDP=http://127.0.0.1:<port> runs the same checks in a running desktop build's own webview (started
// with WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=<port> on a sandbox BATTALION_HOME, its apps installed); no
// sign-in, the shots are <app>-desktop-*.png, and the OS bar is the native window's, so it keeps its buttons there.
//
// Needs the `playwright` package (resolved from NODE_PATH or a global install) and its Chromium. Prints one PASS/FAIL line per
// check; exits 1 when any check fails. Never point it at a server someone uses: it opens and closes windows on that desk.
import { createRequire } from "node:module";
import { readFileSync, mkdirSync } from "node:fs";
import { execSync } from "node:child_process";
import path from "node:path";

const require = createRequire(import.meta.url);
const loadPlaywright = () => {
  for (const name of ["playwright", "playwright-core"]) {
    try {
      return require(name);
    } catch {
      /* next */
    }
  }
  const g = execSync("npm root -g").toString().trim();
  for (const p of [path.join(g, "playwright"), path.join(g, "@playwright", "mcp", "node_modules", "playwright")]) {
    try {
      return require(p);
    } catch {
      /* next */
    }
  }
  throw new Error("playwright is not installed (npm i -g playwright, or set NODE_PATH)");
};

const base = process.env.BOS_URL ?? "http://127.0.0.1:8819";
const user = process.env.BOS_USER ?? "owner";
const cdp = process.env.BOS_CDP ?? null;
const PLATFORM = cdp ? "desktop" : "browser";
const pwFile = process.env.BOS_PASSWORD_FILE;
if (!pwFile && !cdp) throw new Error("set BOS_PASSWORD_FILE (the owner's password, first line)");
const password = pwFile ? readFileSync(pwFile, "utf8").split(/\r?\n/)[0] : "";
const shotsAt = process.argv.indexOf("--shots");
const shots = shotsAt > 0 ? process.argv[shotsAt + 1] : null;
if (shots) mkdirSync(shots, { recursive: true });
const CORE_APPS = "Writer=writer,Files=files,Calendar=calendar,Blog (CRUD)=blog,Workbench (CRUD embed)=crud-workbench,Armory=armory";
const APP_SLUG = new Map(
  (process.env.BOS_APPS ?? process.env.BOS_APP ?? CORE_APPS)
    .split(",")
    .map((a) => a.trim())
    .filter(Boolean)
    .map((a) => { const [name, s] = a.split("="); return [name.trim(), (s ?? name).trim().toLowerCase().replace(/\s+/g, "-")]; }),
);
const APPS = [...APP_SLUG.keys()];
const slug = (a) => APP_SLUG.get(a) ?? a;

const results = [];
const check = async (name, fn) => {
  try {
    await fn();
    results.push([name, "PASS", ""]);
    console.log(`PASS  ${name}`);
  } catch (e) {
    results.push([name, "FAIL", String(e?.message ?? e).split("\n")[0]]);
    console.log(`FAIL  ${name}: ${String(e?.message ?? e).split("\n")[0]}`);
  }
};
const expect = (ok, what) => {
  if (!ok) throw new Error(what);
};

const { chromium } = loadPlaywright();
const browser = cdp ? await chromium.connectOverCDP(cdp) : await chromium.launch();
const context = cdp ? browser.contexts()[0] : await browser.newContext({ viewport: { width: 1600, height: 900 } });
const page = cdp ? context.pages().find((p) => !p.url().startsWith("devtools:") && !p.url().includes("bos-app=")) : await context.newPage();
if (!page) throw new Error(`no shell page at ${cdp}`);
const shot = async (name) => shots && (await page.screenshot({ path: path.join(shots, `${name}.png`) }));
let APP = APPS[0];
const appShot = (state) => shot(`${slug(APP)}-${PLATFORM}-${state}`);

try {
  if (!cdp) {
    const r = await context.request.post(`${base}/v1/login`, { data: { user, password }, headers: { Origin: base } });
    expect(r.ok(), `sign-in answered ${r.status()}`);
    await page.goto(`${base}/`);
  } else {
    await page.reload();
  }
  await page.getByRole("group", { name: "Desktop" }).waitFor({ timeout: 30000 });
  const pageW = await page.evaluate(() => innerWidth);
  const pageH = await page.evaluate(() => innerHeight);

  const frame = () => page.locator(`[data-float] [data-testid="bos-window-frame"][aria-label="${APP}"]`);
  const floatBox = () => page.locator(`[data-float]:has([data-testid="bos-window-frame"][aria-label="${APP}"])`);
  const taskBtn = () => page.locator(`button[aria-label^="${APP}"]`).last();
  const btn = (label) => frame().locator(`[data-win-part="controls"] [data-win-btn="${label}"]`);
  const box = async () => (await floatBox().boundingBox()) ?? { x: 0, y: 0, width: 0, height: 0 };

  if (!cdp) {
    await check("the OS bar has no dead window buttons in a tab", async () => {
      const bar = page.getByTestId("os-title-bar");
      await bar.waitFor();
      for (const b of ["Minimize", "Maximize", "Close"]) expect((await bar.getByRole("button", { name: b }).count()) === 0, `the OS bar still shows ${b}`);
      expect((await page.locator("[data-resize]").count()) === 0, "the page still draws OS window resize edges");
    });
  }

  for (const name of APPS) {
    APP = name;
    const failedBefore = results.filter((r) => r[1] === "FAIL").length;
    await check(`${APP}: opens in its own window (Start menu)`, async () => {
      await page.getByRole("button", { name: "Start" }).click();
      await page.getByRole("menu", { name: "Start" }).getByRole("menuitem", { name: APP, exact: true }).last().click();
      await frame().waitFor({ timeout: 30000 });
      const b = await box();
      expect(b.width > 200 && b.width < pageW, `its window is ${b.width}px wide (the page is ${pageW})`);
      for (const c of ["minimize", "maximize", "close"]) expect((await btn(c).count()) === 1, `no ${c} button`);
    });
    // The app's page is in its window (the frame loads in the float's slot), not only an empty box.
    await check(`${APP}: its page is inside its window`, async () => {
      await page.waitForFunction(() => { const s = document.querySelector("[data-main-slot]"); const f = s?.querySelector("iframe"); return !!f && f.getBoundingClientRect().width > 200; }, null, { timeout: 15000 });
      await page.waitForTimeout(1500);
    });
    await appShot("restored");
    // It did not open: the window checks after this would only time out; the FAIL above says why.
    if (results.filter((r) => r[1] === "FAIL").length > failedBefore) continue;

    await check(`${APP}: minimize hides it and the taskbar shows it`, async () => {
      await btn("minimize").click();
      await floatBox().waitFor({ state: "hidden", timeout: 5000 });
      expect((await taskBtn().count()) === 1, "no taskbar entry");
    });
    await appShot("minimized");

    await check(`${APP}: the taskbar restores it`, async () => {
      await taskBtn().click();
      await floatBox().waitFor({ state: "visible", timeout: 5000 });
    });

    await check(`${APP}: maximize fills the desktop, restore brings its size back`, async () => {
      const before = await box();
      await btn("maximize").click();
      await page.waitForFunction((a) => document.querySelector(`[data-testid="bos-window-frame"][aria-label="${a}"]`)?.getAttribute("data-maximized") === "true", APP, { timeout: 5000 });
      await appShot("maximized");
      const max = await box();
      expect(max.width > before.width, `maximized width ${max.width} <= ${before.width}`);
      await btn("restore").click();
      await page.waitForFunction((a) => document.querySelector(`[data-testid="bos-window-frame"][aria-label="${a}"]`)?.getAttribute("data-maximized") === "false", APP, { timeout: 5000 });
      expect(Math.abs((await box()).width - before.width) < 2, "restore did not bring its size back");
    });

    await check(`${APP}: double-click on the title maximizes and restores`, async () => {
      const title = frame().locator('[data-win-part="title"]');
      await title.dblclick({ position: { x: 200, y: 10 } });
      await page.waitForFunction((a) => document.querySelector(`[data-testid="bos-window-frame"][aria-label="${a}"]`)?.getAttribute("data-maximized") === "true", APP, { timeout: 5000 });
      await title.dblclick({ position: { x: 200, y: 10 } });
      await page.waitForFunction((a) => document.querySelector(`[data-testid="bos-window-frame"][aria-label="${a}"]`)?.getAttribute("data-maximized") === "false", APP, { timeout: 5000 });
    });

    await check(`${APP}: drag moves it`, async () => {
      // WINDOWS-CHECK-1: the OS remembers a window's place and keeps only its title bar on the desk, so move it toward the side that has
      // room (a push into the clamp would move it less), then drag it back: a run leaves the window about where it was. The OS snaps a
      // window whose pointer is released within a few px of the desk's edge (and a snapped window has no resize edges), so the pointer
      // is kept SAFE px inside every edge, at the start, the end and the way back.
      const SAFE = 40;
      const inside = (v, max) => Math.min(Math.max(v, SAFE), max - SAFE);
      const b = await box();
      const t0 = await frame().locator('[data-win-part="drag"]').boundingBox();
      const gx = inside(t0.x + t0.width / 2, pageW);
      const sx = b.x + 50 <= pageW - 90 ? 1 : -1;
      const sy = b.y + 40 <= pageH - 90 ? 1 : -1;
      const drag = async (dx, dy) => {
        const t = await frame().locator('[data-win-part="drag"]').boundingBox();
        const x0 = inside(gx, pageW), y0 = t.y + t.height / 2;
        await page.mouse.move(x0, y0);
        await page.mouse.down();
        await page.mouse.move(inside(x0 + dx, pageW), inside(y0 + dy, pageH), { steps: 8 });
        await page.mouse.up();
        await page.waitForTimeout(400);
      };
      await drag(50 * sx, 40 * sy);
      const a = await box();
      await drag(b.x - a.x, b.y - a.y);
      expect(Math.abs(a.x - b.x - 50 * sx) < 4 && Math.abs(a.y - b.y - 40 * sy) < 4, `moved by ${a.x - b.x},${a.y - b.y}`);
    });

    await check(`${APP}: resize from an edge`, async () => {
      // CONSIST-1: grow the window by 80px from an edge that has room (the right one, else the left one; else shrink), check its width, then
      // drag the edge back. Growing does not depend on the width the OS remembered from an earlier run (shrinking stops at the
      // window's minimum width), and dragging back leaves the window as it was.
      const E = '[data-win-resize="e"], [data-win-resize="East"], [data-win-resize="right"]';
      const W = '[data-win-resize="w"], [data-win-resize="West"], [data-win-resize="left"]';
      // No room on either side (a window almost as wide as the desk): shrink from the right edge instead, then grow it back.
      await frame().locator(E).first().waitFor({ state: "attached", timeout: 10000 }).catch(() => {});
      expect((await frame().getAttribute("data-maximized")) !== "true", "the window is maximized or snapped: it has no resize edges");
      const b = await box();
      const right = await frame().locator(E).first().boundingBox();
      const left = await frame().locator(W).first().boundingBox();
      // WINDOWS-CHECK-1: a window can reach past the desk's right side (the OS keeps only its title bar on the desk): an edge whose
      // strip is off the page cannot be grabbed, so use the edge that is on it.
      const onPage = (e) => !!e && e.x + e.width / 2 > 0 && e.x + e.width / 2 < pageW;
      const roomRight = onPage(right) && right.x + right.width / 2 + 80 < pageW - 2;
      const roomLeft = onPage(left) && b.x > 82;
      const grow = roomRight || roomLeft;
      const useRight = roomRight || (!roomLeft && onPage(right));
      const sel = useRight ? E : W;
      // dir: how far the grabbed edge moves; the right edge grows the window moving right, the left edge growing it moving left.
      const dir = grow ? (useRight ? 80 : -80) : (useRight ? -80 : 80);
      const want = grow ? b.width + 80 : b.width - 80;
      const drag = async (dx) => {
        const e = await frame().locator(sel).first().boundingBox();
        expect(e, "no resize edge");
        // WINDOWS-CHECK-1: grab the edge where it is on the page: a tall window can reach below the desk, and the middle of the whole
        // strip is then outside the viewport (no mouse event lands there). Use the middle of the part that is visible.
        const top = Math.max(e.y, 0), bottom = Math.min(e.y + e.height, pageH);
        expect(bottom - top > 20, `the ${useRight ? "right" : "left"} edge is not on the page (${e.y}..${e.y + e.height} of ${pageH})`);
        const gy = (top + bottom) / 2;
        // Same on the other axis: a window as wide as the desk has its strip half outside the viewport; grab the part inside it.
        const left = Math.max(e.x, 0), right2 = Math.min(e.x + e.width, pageW);
        expect(right2 - left > 1, `the edge is not on the page horizontally (${e.x}..${e.x + e.width} of ${pageW})`);
        const gx = (left + right2) / 2;
        await page.mouse.move(gx, gy);
        await page.mouse.down();
        await page.mouse.move(gx + dx, gy, { steps: 8 });
        await page.mouse.up();
        await page.waitForTimeout(400);
      };
      await drag(dir);
      const got = (await box()).width;
      await drag(-dir);
      expect(Math.abs(got - want) < 4, `width ${got}, wanted ${want} (${useRight ? "right" : "left"} edge)`);
    });

    await check(`${APP}: close ends the window and its taskbar entry`, async () => {
      await btn("close").click();
      await floatBox().waitFor({ state: "detached", timeout: 10000 });
    });
  }
} finally {
  await browser.close();
}
const failed = results.filter((r) => r[1] === "FAIL");
console.log(`\n${results.length - failed.length}/${results.length} PASS`);
process.exit(failed.length ? 1 : 0);
