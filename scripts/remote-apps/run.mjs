// SPDX-License-Identifier: MPL-2.0
// REMOTE-APPS-1: open one installed app the ways a person does, in a real (headless) browser, and say what works. Two bos-server
// copies on throwaway homes, paired: the far one dials the near one, so its desktop opens through the link.
//
//   node scripts/remote-apps/run.mjs --server <bos-server> --web <ui dist> --app <package folder> --playwright <playwright-core folder>
//        [--ways own,server,link] [--own <page_server example>] [--probe <file.mjs>] [--keep]
//
// The package folder is an app as installed (app.json, its files, its library). Without --probe the app is the ordinary one
// (fixtures/ordinary-app) and its own list of results is printed. A probe is `export default async ({ app, frame, page, way }) => ({name: result})`.
import { spawn, spawnSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const opt = (n, d) => (process.argv.includes(`--${n}`) ? process.argv[process.argv.indexOf(`--${n}`) + 1] : d);
const { chromium } = createRequire(import.meta.url)(resolve(opt("playwright", "playwright-core")));
const app = resolve(opt("app"));
const id = JSON.parse(readFileSync(join(app, "app.json"), "utf8")).id;
const version = JSON.parse(readFileSync(join(app, "app.json"), "utf8")).version;
const ways = opt("ways", "server,link").split(",");
const probe = opt("probe") ? (await import(pathToFileURL(resolve(opt("probe"))))).default : null;
const root = mkdtempSync(join(tmpdir(), "bos-remote-apps-"));
const children = [];
const wait = (ms) => new Promise((ok) => setTimeout(ok, ms));
const until = async (what, f, ms = 60000) => {
  for (const end = Date.now() + ms; Date.now() < end; await wait(100)) {
    const v = await Promise.resolve().then(f).catch(() => null);
    if (v) return v;
  }
  throw new Error(`timed out: ${what}`);
};

/** Nothing of this computer's own: no OS or Infantry setting, and every per-person folder inside the throwaway one. */
function env(dir) {
  const e = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(BATTALION|BOS|INFANTRY|AGENTHQ|CLAUDE|ANTHROPIC)_?/i.test(k)));
  for (const v of ["USERPROFILE", "HOME", "LOCALAPPDATA", "APPDATA"]) mkdirSync((e[v] = join(dir, "person", v)), { recursive: true });
  if (opt("path")) e.PATH = e.Path = `${resolve(opt("path"))};${process.env.PATH}`;
  return e;
}

async function start(name) {
  const dir = join(root, name);
  const home = join(dir, "os");
  mkdirSync(join(home, "state"), { recursive: true });
  mkdirSync(join(dir, "files"), { recursive: true });
  writeFileSync(join(home, "os.json"), JSON.stringify({ fs: { root: join(dir, "files") }, armory: { sources: [] }, telemetry: { enabled: false }, peers: { reconnectMinMs: 50, reconnectMaxMs: 500 } }));
  if (name !== "near") {
    cpSync(app, join(home, "apps", id, version), { recursive: true });
    writeFileSync(join(home, "apps", id, "current.json"), JSON.stringify({ version, previous: null, state: "stopped", publicKey: "", owner: null }));
  }
  const p = spawn(resolve(opt("server")), ["--home", home, "--listen", "127.0.0.1:0", "--web-root", resolve(opt("web"))], { env: env(dir), stdio: ["ignore", "ignore", "pipe"] });
  children.push(p);
  let err = "";
  p.stderr.on("data", (b) => (err += b));
  const url = await until(`${name} starts: ${err}`, () => /serving (http:\S+)/.exec(err)?.[1]);
  const call = async (cmd, args = {}) => {
    const r = await (await fetch(`${url}/v1/call`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ cmd, args }) })).json();
    if (!r.ok) throw new Error(`${name} ${cmd}: ${JSON.stringify(r)}`);
    return r.value;
  };
  return { name, home, url: url.replace("127.0.0.1", "localhost"), call, pid: p.pid };
}

/** The desktop in `shell` is drawn and hears its events. */
async function settled(shell) {
  await until("the desktop is up", () => shell.evaluate(() => document.readyState === "complete" && location.search === "" && document.body.innerText.length > 0));
  await wait(1500);
}

/** Open the app in the desktop shown in `shell` (a page or a frame), as a click on its icon does, and give back its frame. */
async function openApp(page, shell) {
  await shell.evaluate(async (id) => {
    const s = (await (await fetch("/v1/session")).json()).value ?? {};
    const r = await (await fetch("/v1/call", { method: "POST", headers: { "content-type": "application/json", "x-bos-csrf": s.csrf ?? "" }, body: JSON.stringify({ cmd: "os_open_app_window", args: { id } }) })).json();
    if (!r.ok) throw new Error(JSON.stringify(r));
  }, id);
  const el = await shell.waitForSelector(`iframe[data-app="${id}"]`, { timeout: 30000, state: "attached" });
  return until("the app's frame", () => el.contentFrame());
}

const find = (dir, name) => readdirSync(dir, { recursive: true, withFileTypes: true }).filter((e) => e.isFile() && e.name === name).map((e) => join(e.parentPath, e.name));

const WAYS = {
  /** On its own computer: the desktop's page server (its window needs a screen; this is the same server), framed by another site's page
   *  that answers the two calls an app makes first. */
  async own(page, { far }) {
    const { url } = JSON.parse(readFileSync(find(far.home, opt("ready", "ready.json")).find((f) => f.includes(id)), "utf8"));
    const port = (await far.call("os_app_status", { id })) && find(far.home, id).filter((f) => f.includes("ui-ports")).map((f) => readFileSync(f, "utf8").trim())[0];
    const entry = JSON.parse(readFileSync(join(app, "app.json"), "utf8")).ui.entry;
    const p = spawn(resolve(opt("own")), [app, entry, port ?? "0", url], { stdio: ["ignore", "pipe", "inherit"] });
    children.push(p);
    let out = "";
    p.stdout.on("data", (b) => (out += b));
    const src = `${(await until("the page server", () => /(http:\S+)/.exec(out)?.[1]))}?bos-app=${id}`;
    await page.goto(`${far.url}/v1/health`);
    await page.evaluate(({ src, id, url }) => {
      addEventListener("message", (e) => {
        if (e.data?.bos !== 1) return;
        const result = { os_app_status: { id, state: "running", url }, os_window_info: { label: `app-${id}`, app: id } }[e.data.cmd];
        e.source.postMessage(result ? { bos: 1, id: e.data.id, ok: true, result } : { bos: 1, id: e.data.id, ok: false, error: "not here [not_available]" }, "*");
      });
      const f = document.createElement("iframe");
      Object.assign(f, { src, width: 1300, height: 800 });
      f.dataset.app = id;
      document.body.replaceChildren(f);
    }, { src, id, url });
    const el = await page.waitForSelector("iframe[data-app]");
    return until("the app's frame", async () => ((await el.contentFrame())?.url().startsWith("http://127") ? el.contentFrame() : null));
  },
  async server(page, { far }) {
    await page.goto(far.url);
    await settled(page.mainFrame());
    return openApp(page, page.mainFrame());
  },
  async link(page, { near, far }) {
    await page.goto(near.url);
    await page.getByRole("button", { name: /start/i }).first().click();
    await page.getByText("Opens through the link").first().click();
    const el = await page.waitForSelector("iframe[data-remote-frame]", { timeout: 30000 });
    const shell = await until("the far desktop", () => el.contentFrame());
    await settled(shell);
    return openApp(page, shell);
  },
};

const table = {};
let failed = false;
try {
  const far = await start("far");
  const near = ways.includes("link") ? await start("near") : null;
  if (near) {
    await far.call("os_keystore_create", { passphrase: "correct horse battery" });
    let last;
    const { link } = await near.call("os_peer_pair_start", { url: near.url.replace("localhost", "127.0.0.1") });
    await far.call("os_peer_add", { link });
    await until("the link", async () => /online/i.test(JSON.stringify(last = (await near.call("os_peer_list")).peers[0])) && !/offline/i.test(JSON.stringify(last))).catch((e) => Promise.reject(new Error(`${e.message} ${JSON.stringify(last)}`)));
  }
  await far.call("os_start_app", { id });
  await until("the app runs", async () => (await far.call("os_app_status", { id })).state === "running");
  const browser = await chromium.launch({ headless: true, executablePath: opt("chrome") });
  for (const way of ways) {
    const context = await browser.newContext({ viewport: { width: 1400, height: 900 }, acceptDownloads: true });
    const page = await context.newPage();
    const log = [];
    page.on("console", (m) => ["error", "warning"].includes(m.type()) && log.push(m.text().slice(0, 300)));
    page.on("pageerror", (e) => log.push(String(e).slice(0, 300)));
    try {
      const frame = await WAYS[way](page, { near, far });
      const read = probe ?? (async () => {
        await until("the page's list", () => frame.evaluate(() => window.done === true), 120000);
        return frame.evaluate(() => window.results);
      });
      table[way] = { address: frame.url().replace(/[A-Za-z0-9_-]{24,}/g, "<token>"), ...(await read({ app: id, frame, page, way, far, near, context })) };
      // Opened again later: new sign-ins on both computers, the old cookies and the app's service worker (it keeps the page) still there.
      if (!probe && way !== "own") {
        const again = await WAYS[way](page, { near, far });
        await until("the page's list, opened again", () => again.evaluate(() => window.done === true), 120000);
        const bad = Object.entries(await again.evaluate(() => window.results)).filter(([, v]) => v !== "ok");
        table[way]["opened again"] = bad.length ? `failed: ${JSON.stringify(bad)}` : "ok";
      }
    } catch (e) {
      table[way] = { opened: `failed: ${String(e).split("\n")[0]}`, url: page.frames().map((f) => f.url().replace(/[A-Za-z0-9_-]{24,}/g, "<token>")).join(" | ") };
    }
    table[way].console = [...new Set(log)];
    if (opt("shot")) await page.screenshot({ path: `${opt("shot")}-${way}.png` });
    await context.close();
  }
  await browser.close();
} catch (e) {
  failed = true;
  console.error(String(e.stack ?? e));
} finally {
  // Only the processes started here, with what they started.
  for (const p of children) process.platform === "win32" ? spawnSync("taskkill", ["/PID", String(p.pid), "/T", "/F"], { stdio: "ignore" }) : p.kill();
  await wait(500);
  if (process.argv.includes("--keep")) console.error(`kept: ${root}`);
  else rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
const { console: _, ...first } = Object.assign({}, ...Object.values(table));
for (const name of Object.keys(first)) console.log([name.padEnd(34), ...ways.map((w) => `${w}: ${table[w][name] ?? "-"}`)].join(" | "));
for (const w of ways) console.log(`console ${w}: ${JSON.stringify(table[w]?.console ?? [], null, 1)}`);
process.exitCode = failed || Object.values(table).some((t) => Object.entries(t).some(([k, v]) => k !== "console" && /^(failed|wrong)/.test(String(v)))) ? 1 : 0;
