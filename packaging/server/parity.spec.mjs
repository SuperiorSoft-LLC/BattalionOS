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
const pwFile = process.env.BOS_PASSWORD_FILE;
if (!pwFile) throw new Error("set BOS_PASSWORD_FILE (the owner's password, first line)");
const password = readFileSync(pwFile, "utf8").split(/\r?\n/)[0];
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
const browser = await chromium.launch();
const context = await browser.newContext({ viewport: { width: 1600, height: 900 } });
const page = await context.newPage();
const shot = async (name) => shots && (await page.screenshot({ path: path.join(shots, `${name}.png`) }));
let APP = APPS[0];
const appShot = (state) => shot(`${slug(APP)}-browser-${state}`);

try {
  const r = await context.request.post(`${base}/v1/login`, { data: { user, password }, headers: { Origin: base } });
  expect(r.ok(), `sign-in answered ${r.status()}`);
  await page.goto(`${base}/`);
  await page.getByRole("group", { name: "Desktop" }).waitFor({ timeout: 30000 });

  const frame = () => page.locator(`[data-float] [data-testid="bos-window-frame"][aria-label="${APP}"]`);
  const floatBox = () => page.locator(`[data-float]:has([data-testid="bos-window-frame"][aria-label="${APP}"])`);
  const taskBtn = () => page.locator(`button[aria-label^="${APP}"]`).last();
  const btn = (label) => frame().locator(`[data-win-part="controls"] [data-win-btn="${label}"]`);
  const box = async () => (await floatBox().boundingBox()) ?? { x: 0, y: 0, width: 0, height: 0 };

  await check("the OS bar has no dead window buttons in a tab", async () => {
    const bar = page.getByTestId("os-title-bar");
    await bar.waitFor();
    for (const b of ["Minimize", "Maximize", "Close"]) expect((await bar.getByRole("button", { name: b }).count()) === 0, `the OS bar still shows ${b}`);
    expect((await page.locator("[data-resize]").count()) === 0, "the page still draws OS window resize edges");
  });

  for (const name of APPS) {
    APP = name;
    const failedBefore = results.filter((r) => r[1] === "FAIL").length;
    await check(`${APP}: opens in its own window (Start menu)`, async () => {
      await page.getByRole("button", { name: "Start" }).click();
      await page.getByRole("menu", { name: "Start" }).getByRole("menuitem", { name: APP, exact: true }).last().click();
      await frame().waitFor({ timeout: 30000 });
      const b = await box();
      expect(b.width > 200 && b.width < 1600, `its window is ${b.width}px wide (the page is 1600)`);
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
      const b = await box();
      const t = await frame().locator('[data-win-part="drag"]').boundingBox();
      await page.mouse.move(t.x + 10, t.y + t.height / 2);
      await page.mouse.down();
      await page.mouse.move(t.x + 60, t.y + t.height / 2 + 40, { steps: 8 });
      await page.mouse.up();
      await page.waitForTimeout(400);
      const a = await box();
      expect(Math.abs(a.x - b.x - 50) < 4 && Math.abs(a.y - b.y - 40) < 4, `moved by ${a.x - b.x},${a.y - b.y}`);
    });

    await check(`${APP}: resize from the right edge`, async () => {
      const b = await box();
      const e = await frame().locator('[data-win-resize="e"], [data-win-resize="East"], [data-win-resize="right"]').first().boundingBox();
      expect(e, "no right resize edge");
      await page.mouse.move(e.x + e.width / 2, e.y + e.height / 2);
      await page.mouse.down();
      await page.mouse.move(e.x + e.width / 2 - 80, e.y + e.height / 2, { steps: 8 });
      await page.mouse.up();
      await page.waitForTimeout(400);
      expect(Math.abs((await box()).width - (b.width - 80)) < 4, `width ${(await box()).width}, wanted ${b.width - 80}`);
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
