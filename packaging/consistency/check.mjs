// SPDX-License-Identifier: MPL-2.0
// CONSIST-1 (owner 12-12: "It is time to test and maintain consistencies."): ONE check that desktop, browser and phone behave the same.
// The only allowed differences are listed, with a reason each, in allowed.json next to this file; anything else is a FAIL.
//
//   node packaging/consistency/check.mjs [--no-browser] [--no-desktop] [--no-phone | --phone] [--no-guards] [--no-windows]
//                                        [--desktop-exe <exe>] [--desktop-cdp <url>] [--apk <file>] [--out <dir>]
//
// Checks (each prints PASS/FAIL per platform, docs/consistency.md):
//   guards    the command-table guards (shell_table_guard, commands_frozen, handlers_guard, mobile_cfg_guard, test_home_guard)
//   windows   packaging/server/parity.spec.mjs per app: browser (BOS_URL) and desktop (CDP); the phone opens apps full screen
//   apps      the same app ids + versions on every platform, and the version the store (os_catalog) offers for each
//   shell     Start menu (exactly one Armory), Settings pages, notifications, lock: equal, or a listed allowed difference
//   phone     the APK installs, launches to the desktop, opens one app (screenshot); a crash is a FAIL
//
// Platforms:
//   browser  a running bos-server (default the devloop test server, http://127.0.0.1:8820, password file from devloop's state)
//   desktop  a running desktop build's webview over CDP (--desktop-cdp), or one this check starts (--desktop-exe) on a sandbox
//            BATTALION_HOME with the apps of $CONSIST_WIN_APPS installed through the Armory's own os_install_from_folder
//   phone    the emulator/phone adb sees (none attached = SKIP, or FAIL with --phone); the APK (--apk) must be built with
//            scripts/android-dev-build.sh --devtools (and ORG_GRADLE_PROJECT_bosDebuggable=true) so its WebView answers over adb
// Output: a table and <out>/reports/<timestamp>.json (out: $CONSIST_OUT, default <main checkout>/.qa-build/consist; the main checkout
// is the one git's common dir belongs to, so a worktree writes there too; $CONSIST_QA replaces <main checkout>/.qa-build).
// Exits 1 when any check FAILs. Never point it at a server or desktop someone uses: it opens and closes windows there.
import { spawn, spawnSync, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "..", "..");
const argv = process.argv.slice(2);
const flag = (f) => argv.includes(f);
const opt = (f, d) => { const i = argv.indexOf(f); return i >= 0 ? argv[i + 1] : d; };
const env = process.env;

// The QA folder (.qa-build) of the main checkout: builds, caches, the devloop state and the reports live there, outside git.
const MAIN = (() => { try { return path.dirname(path.resolve(repo, execFileSync("git", ["-C", repo, "rev-parse", "--git-common-dir"], { encoding: "utf8" }).trim())); } catch { return repo; } })();
const QA = env.CONSIST_QA ?? path.join(MAIN, ".qa-build");
const OUT = opt("--out", env.CONSIST_OUT ?? path.join(QA, "consist"));
if (/^[dD]:|^\/d\//.test(OUT)) throw new Error("refusing an output folder on the D: drive");
const STAMP = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
const RUN = path.join(OUT, "runs", STAMP);
mkdirSync(RUN, { recursive: true });
mkdirSync(path.join(OUT, "reports"), { recursive: true });

const BOS_URL = env.BOS_URL ?? "http://127.0.0.1:8820";
const PW_FILE = env.BOS_PASSWORD_FILE ?? path.join(QA, "devloop", "run", "owner-password");
const CARGO_TARGET = env.CARGO_TARGET_DIR ?? path.join(QA, "cargo-new");
const WIN_APPS = env.CONSIST_WIN_APPS ?? path.join(QA, "win-apps-cache");
const SDK = env.ANDROID_HOME ?? path.join(env.LOCALAPPDATA ?? "", "Android", "Sdk");
const ADB = path.join(SDK, "platform-tools", process.platform === "win32" ? "adb.exe" : "adb");
const PHONE_PKG = env.CONSIST_PHONE_PKG ?? "org.battalionos.os.dev";
const ALLOWED = JSON.parse(readFileSync(path.join(here, "allowed.json"), "utf8")).allowed;

const t0 = Date.now();
const rows = []; // {platform, check, status: PASS|FAIL|SKIP, detail, evidence}
const row = (platform, check, status, detail = "", evidence = "") => {
  rows.push({ platform, check, status, detail, evidence });
  console.log(`${status.padEnd(4)}  ${platform.padEnd(7)}  ${check}${detail ? `: ${detail}` : ""}${evidence ? `  [${evidence}]` : ""}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (m) => console.log(`..    ${m}`);

// ---------- calls into a platform ----------

/** Browser: sign in, then one shell call over /v1/ws (as devloop-call.mjs). */
async function webSession() {
  const password = readFileSync(PW_FILE, "utf8").split(/\r?\n/)[0];
  const r = await fetch(`${BOS_URL}/v1/login`, { method: "POST", headers: { "content-type": "application/json", origin: BOS_URL }, body: JSON.stringify({ user: env.BOS_USER ?? "owner", password }) });
  if (!r.ok) throw new Error(`sign-in answered ${r.status}`);
  const cookie = r.headers.getSetCookie().map((c) => c.split(";")[0]).join("; ");
  const ws = new WebSocket(`${BOS_URL.replace(/^http/, "ws")}/v1/ws`, { headers: { cookie, origin: BOS_URL } });
  await new Promise((ok, bad) => { ws.addEventListener("open", ok); ws.addEventListener("error", () => bad(new Error("socket refused"))); });
  let n = 0;
  const waiting = new Map();
  ws.addEventListener("message", (m) => { const msg = JSON.parse(String(m.data)); const w = waiting.get(msg.id); if (w) { waiting.delete(msg.id); msg.ok ? w.ok(msg.value) : w.bad(new Error(`${msg.code}: ${msg.error}`)); } });
  return {
    invoke: (cmd, args = {}) => new Promise((ok, bad) => { const id = `c${++n}`; waiting.set(id, { ok, bad }); ws.send(JSON.stringify({ id, cmd, args })); setTimeout(() => waiting.has(id) && (waiting.delete(id), bad(new Error(`${cmd}: no answer`))), 60000); }),
    close: () => ws.close(),
  };
}

/** A webview over CDP (desktop WebView2, Android WebView): evaluate in the shell page, screenshot it. */
async function cdpPage(httpBase) {
  const list = await (await fetch(`${httpBase}/json/list`)).json();
  const t = list.find((p) => p.type === "page" && !p.url.startsWith("devtools:") && !p.url.includes("bos-app=") && !/\/app\//.test(p.url)) ?? list.find((p) => p.type === "page");
  if (!t) throw new Error(`no page at ${httpBase}`);
  const ws = new WebSocket(t.webSocketDebuggerUrl);
  await new Promise((ok, bad) => { ws.addEventListener("open", ok); ws.addEventListener("error", () => bad(new Error("devtools socket refused"))); });
  let n = 0;
  const waiting = new Map();
  ws.addEventListener("message", (m) => { const msg = JSON.parse(String(m.data)); const w = waiting.get(msg.id); if (w) { waiting.delete(msg.id); msg.error ? w.bad(new Error(msg.error.message)) : w.ok(msg.result); } });
  const send = (method, params = {}) => new Promise((ok, bad) => { const id = ++n; waiting.set(id, { ok, bad }); ws.send(JSON.stringify({ id, method, params })); setTimeout(() => waiting.has(id) && (waiting.delete(id), bad(new Error(`${method}: no answer`))), 90000); });
  const evaluate = async (expression) => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description?.split("\n")[0] ?? r.exceptionDetails.text);
    return r.result.value;
  };
  return {
    url: t.url,
    evaluate,
    // Tauri rejects with a plain value (a string or {code, message}), not an Error: carry it back as one.
    invoke: async (cmd, args = {}) => {
      const r = await evaluate(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(args)}).then((v) => ({ v }), (e) => ({ e: typeof e === "string" ? e : (e && (e.message || JSON.stringify(e))) || String(e) }))`);
      if (r && "e" in r) throw new Error(`${cmd}: ${r.e}`);
      return r?.v;
    },
    shot: async (file) => { const r = await send("Page.captureScreenshot", { format: "png" }); writeFileSync(file, Buffer.from(r.data, "base64")); return file; },
    close: () => ws.close(),
  };
}

// The shell probe: runs IN the shell page (same code on every platform). It reads the Start menu, the Settings pages and the
// tray, then closes what it opened. Plain DOM: the shell's own buttons, found by role and label.
const START_JS = "[...document.querySelectorAll('button[aria-haspopup=menu]')].find((b) => (b.textContent || '').trim() === 'Start')";
const PROBE = `(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const txt = (e) => (e.textContent || "").replace(/\\s+/g, " ").trim();
  const escape = () => document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  const startBtn = () => [...document.querySelectorAll('button[aria-haspopup=menu]')].find((b) => (b.textContent || '').trim() === 'Start');
  for (let i = 0; i < 60 && !startBtn(); i++) await sleep(500);
  const start = startBtn();
  if (!start) return { error: "no Start button" };
  const out = { layout: start.closest("[data-layout]")?.getAttribute("data-layout") ?? null };
  const menu = async () => { if (!document.querySelector('[role=menu][aria-label="Start"]')) { start.click(); await sleep(700); } return document.querySelector('[role=menu][aria-label="Start"]'); };
  const m = await menu();
  out.startMenu = m ? [...m.querySelectorAll('[role=menuitem]')].map(txt) : null;
  const settings = m && [...m.querySelectorAll('[role=menuitem]')].find((b) => txt(b) === "Settings");
  if (settings) {
    settings.click();
    for (let i = 0; i < 20 && !document.querySelector('[role=dialog] h3'); i++) await sleep(250);
    await sleep(800);
    const d = document.querySelector('[role=dialog]');
    out.settings = d ? [...d.querySelectorAll("h3")].map(txt) : null;
    escape(); await sleep(500);
  } else { out.settings = null; if (document.querySelector('[role=menu][aria-label="Start"]')) { start.click(); await sleep(300); } }
  const labels = [...document.querySelectorAll("button[aria-label], [role=button][aria-label]")].map((b) => b.getAttribute("aria-label"));
  // The tray's own markers: the OS notice tray (OsNoticeViews) and the keystore lock indicator (KeystoreSettings LockButton).
  out.notifications = !!document.querySelector("[data-os-notice-tray]") || labels.some((l) => /notification/i.test(l));
  out.lock = !!document.querySelector("[data-keystore-indicator]") || (out.startMenu ?? []).some((s) => /^lock/i.test(s));
  return out;
})()`;

// ---------- desktop ----------

async function desktopUp() {
  const given = opt("--desktop-cdp", env.BOS_CDP);
  if (given) return { cdp: given, stop: () => {} };
  const exe = opt("--desktop-exe", path.join(CARGO_TARGET, "debug", "battalion-desktop.exe"));
  if (!existsSync(exe)) throw new Error(`no desktop build at ${exe} (build it, or pass --desktop-cdp)`);
  // WINDOWS-CHECK-1: a home of its own per run. The OS remembers every window's size and state (state/windows), so one shared home
  // carried a leftover (an Armory saved maximized, a Blog as wide as the desk) into the next run, whose windows then opened with no
  // room to resize or drag: the edge-resize rows passed or failed by what the run before had left. A fresh home is the same start every time.
  const home = path.join(RUN, "desktop-home");
  mkdirSync(home, { recursive: true });
  // The store an installed desktop has: the installer lays packaging/first-run.json beside the executable and the OS seeds its
  // sources into os.json (main.rs); bos-server seeds the same plan (ARMORY-SRV-1). A dev build has no installer, so the check
  // seeds the sources the same way (only the sources: the plan's apps are a first-run choice, not platform behaviour).
  const osJson = path.join(home, "os.json");
  if (!existsSync(osJson)) {
    const plan = JSON.parse(readFileSync(path.join(repo, "packaging", "first-run.json"), "utf8"));
    writeFileSync(osJson, JSON.stringify({ armory: { sources: plan.sources } }, null, 2));
  }
  const port = 9300 + Math.floor(Math.random() * 300);
  const childEnv = Object.fromEntries(Object.entries(env).filter(([k]) => !/^(INFANTRY|AGENTHQ|BATTALION)_/.test(k)));
  childEnv.BATTALION_HOME = home; // SANDBOX-FILES-1: the Files root is then <home>/BattalionOS Files, never the owner's own
  childEnv.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = `--remote-debugging-port=${port}`;
  const p = spawn(exe, [], { env: childEnv, detached: true, stdio: "ignore" });
  p.unref();
  writeFileSync(path.join(RUN, "desktop.pid"), String(p.pid));
  const cdp = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 120; i++) { try { const l = await (await fetch(`${cdp}/json/list`)).json(); if (l.some((x) => x.type === "page")) break; } catch { /* starting */ } await sleep(500); }
  log(`desktop pid ${p.pid}, home ${home}, CDP ${cdp}`);
  return { cdp, home, pid: p.pid, stop: () => { try { process.kill(p.pid); } catch { /* gone */ } } };
}

/** Install every cached Windows app package the desktop does not have yet, through os_install_from_folder (as devloop does; the
 *  desktop takes the package's own path, so nothing is copied). */
async function desktopApps(page, home) {
  if (!home || !existsSync(WIN_APPS)) return;
  const have = new Set(((await page.invoke("os_list_apps")) ?? []).map((a) => a.id));
  for (const id of readdirSync(WIN_APPS)) {
    if (have.has(id) || !statSync(path.join(WIN_APPS, id)).isDirectory()) continue;
    const pkg = readdirSync(path.join(WIN_APPS, id)).find((f) => f.endsWith(".bosapp"));
    if (!pkg) continue;
    const file = path.join(WIN_APPS, id, pkg);
    const install = (more = {}) => page.invoke("os_install_from_folder", { path: file, file: true, ...more }).catch((e) => ({ error: e.message }));
    // Each confirm the Armory's own sheet would show is answered yes once, as that sheet does (Armory.tsx): this check's own
    // sandbox, the packages are the cached dev builds.
    let r = await install(); const more = {};
    for (let i = 0; i < 3 && r?.confirm; i++) {
      if (r.confirm === "unsigned") more.allowUnsigned = true;
      else if (r.confirm === "differentSource") more.accept = { id: r.id, source: r.source, fingerprint: r.fingerprint, powers: r.powers ?? [] };
      else more.replaceCatalog = true;
      log(`desktop install ${pkg}: confirmed "${r.confirm}"`);
      r = await install(more);
    }
    log(`desktop install ${pkg}: ${r?.ok ? "ok" : JSON.stringify(r).slice(0, 200)}`);
  }
}

// ---------- phone ----------

const adb = (...a) => execFileSync(ADB, a, { encoding: "utf8", timeout: 120000, stdio: ["ignore", "pipe", "pipe"] }).trim();
async function phoneUp(apk) {
  if (!existsSync(ADB)) throw new Error(`no adb at ${ADB}`);
  const dev = adb("devices").split(/\r?\n/).slice(1).find((l) => /\tdevice$/.test(l));
  if (!dev) throw Object.assign(new Error("no emulator or phone (adb devices is empty): start the Medium_Phone AVD"), { noDevice: true });
  const serial = dev.split("\t")[0];
  const logcat = path.join(RUN, "phone-logcat.txt");
  if (apk) { log(`phone install ${path.basename(apk)}`); adb("-s", serial, "install", "-r", apk); }
  adb("-s", serial, "logcat", "-c");
  adb("-s", serial, "shell", "am", "force-stop", PHONE_PKG);
  adb("-s", serial, "shell", "monkey", "-p", PHONE_PKG, "-c", "android.intent.category.LAUNCHER", "1");
  let pid = "";
  for (let i = 0; i < 40 && !pid; i++) { await sleep(500); pid = spawnSync(ADB, ["-s", serial, "shell", "pidof", PHONE_PKG], { encoding: "utf8" }).stdout.trim(); }
  const crashed = () => {
    const l = spawnSync(ADB, ["-s", serial, "logcat", "-d", "-b", "crash,main"], { encoding: "utf8", maxBuffer: 64 << 20 }).stdout;
    writeFileSync(logcat, l);
    return /FATAL EXCEPTION|Fatal signal|ANR in org\.battalionos/.test(l) && l.includes(PHONE_PKG);
  };
  const shot = (name) => { const f = path.join(RUN, `phone-${name}.png`); writeFileSync(f, execFileSync(ADB, ["-s", serial, "exec-out", "screencap", "-p"], { maxBuffer: 64 << 20 })); return f; };
  // The WebView's devtools socket, webview_devtools_remote_<pid> (an APK built with --devtools only). Forwarded by name and
  // retried until it answers: newer Android hides /proc/net/unix from adb's shell, so the socket cannot be listed.
  let cdp = null;
  if (pid) {
    const port = 9600 + Math.floor(Math.random() * 300);
    adb("-s", serial, "forward", `tcp:${port}`, `localabstract:webview_devtools_remote_${pid}`);
    for (let i = 0; i < 60 && !cdp; i++) {
      try { const l = await (await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(2000) })).json(); if (l.some((x) => x.type === "page")) cdp = `http://127.0.0.1:${port}`; } catch { /* not up yet */ }
      if (!cdp) await sleep(500);
    }
  }
  return { serial, pid, cdp, crashed, shot, logcat };
}

// ---------- the checks ----------

function guards() {
  const sets = [["battalion-desktop", ["shell_table_guard", "commands_frozen", "handlers_guard"]], ["battalion-host", ["mobile_cfg_guard", "test_home_guard"]]];
  for (const [crate, tests] of sets) {
    for (const t of tests) {
      const logf = path.join(RUN, `guard-${t}.log`);
      const r = spawnSync("cargo", ["test", "-p", crate, "--test", t, "--quiet"], { cwd: repo, encoding: "utf8", env: { ...env, CARGO_TARGET_DIR: CARGO_TARGET }, timeout: 1800000, maxBuffer: 64 << 20 });
      writeFileSync(logf, `${r.stdout ?? ""}\n${r.stderr ?? ""}`);
      const res = ((r.stdout ?? "").match(/test result: .*/g) ?? []).pop() ?? (r.error ? String(r.error.message) : "no result line");
      row("all", `guard ${t}`, r.status === 0 ? "PASS" : "FAIL", res, r.status === 0 ? "" : logf);
    }
  }
}

function windows(platform, envExtra) {
  const logf = path.join(RUN, `windows-${platform}.log`);
  const shots = path.join(RUN, "shots");
  const r = spawnSync(process.execPath, [path.join(repo, "packaging", "server", "parity.spec.mjs"), "--shots", shots], { encoding: "utf8", env: { ...env, ...envExtra }, timeout: 900000, maxBuffer: 64 << 20 });
  writeFileSync(logf, `${r.stdout ?? ""}\n${r.stderr ?? ""}`);
  const lines = (r.stdout ?? "").split(/\r?\n/).filter((l) => /^(PASS|FAIL)  /.test(l));
  const fails = lines.filter((l) => l.startsWith("FAIL"));
  const sum = ((r.stdout ?? "").match(/\d+\/\d+ PASS/) ?? [r.error?.message ?? (r.stderr ?? "").split("\n").find(Boolean) ?? "no result"])[0];
  row(platform, "windows (every app: own window, min/max/restore/close, taskbar)", lines.length && !fails.length && r.status === 0 ? "PASS" : "FAIL", fails.length ? `${sum}; ${fails.slice(0, 3).map((l) => l.slice(6)).join(" | ")}${fails.length > 3 ? ` (+${fails.length - 3})` : ""}` : sum, lines.length && !fails.length ? shots : logf);
}

/** An allowed difference for `check`/`item` present on exactly `have` of `platforms`? */
function allowed(check, item, have, platforms) {
  const lacking = platforms.filter((p) => !have.includes(p));
  return ALLOWED.find((a) => a.check === check && (a.item === item || a.item === "*") && (
    (a.only && have.every((p) => a.only.includes(p))) || (a.missing && lacking.every((p) => a.missing.includes(p)))));
}

/** Compare one list across platforms; FAIL rows name what differs and where. */
function compareLists(check, byPlatform, evidence) {
  const platforms = Object.keys(byPlatform).filter((p) => Array.isArray(byPlatform[p]));
  for (const p of Object.keys(byPlatform)) if (!Array.isArray(byPlatform[p])) row(p, check, "FAIL", "could not read it", evidence[p] ?? "");
  if (platforms.length < 2) { for (const p of platforms) row(p, check, "SKIP", "only one platform read"); return; }
  const items = [...new Set(platforms.flatMap((p) => byPlatform[p]))];
  const bad = {}; const ok = {};
  for (const item of items) {
    const have = platforms.filter((p) => byPlatform[p].includes(item));
    if (have.length === platforms.length) continue;
    const a = allowed(check, item, have, platforms);
    for (const p of platforms) {
      const d = `${have.includes(p) ? "+" : "-"}${item}`;
      ((a ? ok : bad)[p] ??= []).push(d);
    }
  }
  for (const p of platforms) row(p, check, bad[p]?.length ? "FAIL" : "PASS", bad[p]?.length ? `differs: ${bad[p].join(", ")}` : ok[p]?.length ? `allowed: ${ok[p].join(", ")}` : `${byPlatform[p].length} equal`, bad[p]?.length ? evidence[p] ?? "" : "");
}

async function main() {
  const want = { browser: !flag("--no-browser"), desktop: !flag("--no-desktop"), phone: !flag("--no-phone") };
  const data = {}; // platform -> {apps, catalog, shell}
  const evidence = {};
  const cleanup = [];

  if (!flag("--no-guards")) guards();

  // Browser
  if (want.browser) {
    try {
      const s = await webSession();
      const apps = await s.invoke("os_list_apps");
      const cat = await s.invoke("os_catalog");
      s.close();
      // The shell probe in a real page (Playwright, signed in).
      const shell = await browserProbe();
      data.browser = { apps, catalog: cat, shell };
      evidence.browser = shell.shot;
      writeFileSync(path.join(RUN, "browser.json"), JSON.stringify(slim(data.browser), null, 2));
    } catch (e) { row("browser", "reach the platform", "FAIL", e.message); }
  } else row("browser", "platform", "SKIP", "--no-browser");

  // Desktop
  if (want.desktop) {
    try {
      const d = await desktopUp();
      cleanup.push(d.stop);
      // The shell may reload once while it starts (first run): reconnect until the desktop shows a Start button.
      let page;
      for (let i = 0; ; i++) {
        try { page = await cdpPage(d.cdp); if (await page.evaluate(`!!(${START_JS})`)) break; } catch (e) { if (i > 40) throw e; }
        page?.close(); await sleep(1500);
        if (i > 40) throw new Error("the desktop showed no Start button in 60s");
      }
      await desktopApps(page, d.home);
      // The OS update notice ("BattalionOS <v> is ready", Update/Later) covers the top of the desk, under which windows open; the
      // window checks would click into it. It is answered "Later", as a person would, and the run log says so.
      const later = await page.evaluate(`(async () => { for (let i = 0; i < 6; i++) { const b = [...document.querySelectorAll("button")].find((x) => (x.textContent || "").trim() === "Later" && /is ready/.test(x.parentElement?.parentElement?.textContent || "")); if (b) { const t = (b.parentElement?.parentElement?.textContent || "").replace(/(Update|Later)/g, "").trim(); b.click(); return t; } await new Promise((r) => setTimeout(r, 500)); } return null; })()`);
      if (later) log(`desktop: answered "Later" to the OS notice: ${later}`);
      const apps = await page.invoke("os_list_apps");
      const cat = await page.invoke("os_catalog").catch((e) => ({ error: e.message }));
      const shell = await page.evaluate(PROBE);
      shell.shot = await page.shot(path.join(RUN, "desktop-shell.png"));
      page.close();
      data.desktop = { apps, catalog: cat, shell };
      evidence.desktop = shell.shot;
      writeFileSync(path.join(RUN, "desktop.json"), JSON.stringify(slim(data.desktop), null, 2));
      if (!flag("--no-windows")) windows("desktop", { BOS_CDP: d.cdp, BOS_URL: "" });
    } catch (e) { row("desktop", "reach the platform", "FAIL", e.message); }
  } else row("desktop", "platform", "SKIP", "--no-desktop");
  if (want.browser && !flag("--no-windows")) windows("browser", { BOS_URL, BOS_PASSWORD_FILE: PW_FILE, BOS_CDP: "" });

  // Phone
  if (want.phone) {
    let ph;
    try {
      ph = await phoneUp(opt("--apk", env.CONSIST_APK));
      row("phone", "smoke: launches", ph.pid && !ph.crashed() ? "PASS" : "FAIL", ph.pid ? `pid ${ph.pid}` : "no process after launch", ph.logcat);
      if (!ph.cdp) throw new Error("no WebView devtools socket: build the APK with scripts/android-dev-build.sh --devtools (and ORG_GRADLE_PROJECT_bosDebuggable=true)");
      const page = await cdpPage(ph.cdp);
      const reached = await page.evaluate(`new Promise((r) => { let n = 0; const t = () => [...document.querySelectorAll('button[aria-haspopup=menu]')].find((b) => (b.textContent || '').trim() === 'Start') ? r(true) : ++n > 120 ? r(false) : setTimeout(t, 500); t(); })`);
      const desk = ph.shot("desktop");
      row("phone", "smoke: reaches the desktop", reached && !ph.crashed() ? "PASS" : "FAIL", reached ? "Start button shown" : "no Start button in 60s", desk);
      // The phone gets its apps the way a person's phone does: from the store. Every app the other platforms have that the
      // phone's store offers and the phone lacks is installed with os_install_app (its TRUST-1 confirm answered yes, as the
      // Armory's sheet does). An app the store does not offer stays missing, and the apps check names it.
      const ref = (data.browser ?? data.desktop)?.apps ?? [];
      const offered = new Set(((await page.invoke("os_catalog").catch(() => null))?.apps ?? []).map((a) => a.id));
      const onPhone = new Set(((await page.invoke("os_list_apps")) ?? []).map((a) => a.id));
      for (const a of ref) {
        if (onPhone.has(a.id) || !offered.has(a.id)) continue;
        let r = await page.invoke("os_install_app", { id: a.id }).catch((e) => ({ error: e.message }));
        if (r?.confirm === "differentSource") r = await page.invoke("os_install_app", { id: a.id, accept: { source: r.source, fingerprint: r.fingerprint, powers: r.powers ?? [] } }).catch((e) => ({ error: e.message }));
        log(`phone install ${a.id} from the store: ${r?.ok ? "ok" : JSON.stringify(r).slice(0, 200)}`);
      }
      const apps = await page.invoke("os_list_apps");
      const cat = await page.invoke("os_catalog").catch((e) => ({ error: e.message }));
      const shell = await page.evaluate(PROBE);
      shell.shot = desk;
      // Open one app from the Start menu: the first installed app that is not the Armory.
      const targetApp = (apps ?? []).find((a) => a.id !== "armory" && !a.toolOnly && !a.manager);
      const target = targetApp?.name;
      if (target) {
        const opened = await page.evaluate(`(async () => {
          const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
          const start = [...document.querySelectorAll('button[aria-haspopup=menu]')].find((b) => (b.textContent || '').trim() === 'Start'); start.click(); await sleep(700);
          const item = [...document.querySelectorAll('[role=menu][aria-label="Start"] [role=menuitem]')].find((b) => (b.textContent || "").trim() === ${JSON.stringify(target)});
          if (!item) return "not in the Start menu";
          item.click();
          // The phone shows the app in its own WebView over the shell; the shell marks it with data-view="<id>".
          for (let i = 0; i < 60; i++) { if (document.querySelector('[data-view=${JSON.stringify(targetApp?.id ?? "")}]')) return "ok"; await sleep(500); }
          return "no app page after 30s";
        })()`);
        await sleep(2500);
        const appShot = ph.shot(`app-${target.replace(/\W+/g, "-").toLowerCase()}`);
        row("phone", `smoke: opens ${target}`, opened === "ok" && !ph.crashed() ? "PASS" : "FAIL", opened === "ok" ? "app page shown" : opened, appShot);
      } else row("phone", "smoke: opens an app", "FAIL", "no app installed to open");
      page.close();
      data.phone = { apps, catalog: cat, shell };
      evidence.phone = desk;
      writeFileSync(path.join(RUN, "phone.json"), JSON.stringify(slim(data.phone), null, 2));
    } catch (e) {
      // No emulator: a SKIP, unless --phone asked for the phone (then its absence is a FAIL).
      if (e.noDevice && !flag("--phone")) row("phone", "platform", "SKIP", e.message);
      else row("phone", "reach the platform", "FAIL", e.message, ph?.logcat ?? "");
    }
    if (data.phone) row("phone", "windows", "SKIP", "allowed: apps open full screen on the phone (allowed.json)");
  } else row("phone", "platform", "SKIP", "--no-phone");

  for (const f of cleanup) f();

  // App parity: ids + versions across platforms, then each platform against the store.
  const ver = (p) => (Array.isArray(data[p]?.apps) ? data[p].apps.map((a) => `${a.id}@${a.version}`) : undefined);
  const plats = Object.keys(data);
  compareLists("apps", Object.fromEntries(plats.map((p) => [p, ver(p)])), Object.fromEntries(plats.map((p) => [p, path.join(RUN, `${p}.json`)])));
  for (const p of plats) {
    const store = Object.fromEntries((data[p].catalog?.apps ?? []).map((a) => [a.id, a.version]));
    if (!data[p].catalog?.apps) { row(p, "apps = store versions", "FAIL", `os_catalog: ${data[p].catalog?.error ?? "no apps"}`); continue; }
    // An app the store does not list (a local or bundled build) has no store version to match; it is named, not failed.
    const diff = []; const local = [];
    for (const a of data[p].apps ?? []) {
      if (!(a.id in store)) { local.push(a.id); continue; }
      if (store[a.id] !== a.version) diff.push(`${a.id} ${a.version} (store ${store[a.id]})`);
    }
    const note = local.length ? `; not in the store: ${local.join(", ")}` : "";
    row(p, "apps = store versions", diff.length ? "FAIL" : "PASS", (diff.length ? diff.join(", ") : `${(data[p].apps ?? []).length - local.length} store apps match`) + note, diff.length ? path.join(RUN, `${p}.json`) : "");
  }

  // Shell parity.
  for (const p of plats) {
    const armories = (data[p].shell?.startMenu ?? []).filter((s) => /armory/i.test(s) && !/repair/i.test(s)).length;
    row(p, "shell: exactly one Armory in Start", armories === 1 ? "PASS" : "FAIL", `${armories} Armory entries`, armories === 1 ? "" : evidence[p]);
  }
  compareLists("shell.startMenu", Object.fromEntries(plats.map((p) => [p, data[p].shell?.startMenu ?? undefined])), evidence);
  compareLists("shell.settings", Object.fromEntries(plats.map((p) => [p, data[p].shell?.settings ?? undefined])), evidence);
  compareLists("shell.tray", Object.fromEntries(plats.map((p) => [p, data[p].shell ? [...(data[p].shell.notifications ? ["notifications"] : []), ...(data[p].shell.lock ? ["lock"] : [])] : undefined])), evidence);

  // Report.
  const secs = Math.round((Date.now() - t0) / 1000);
  const fails = rows.filter((r) => r.status === "FAIL");
  const report = { stamp: STAMP, commit: git("rev-parse", "--short", "HEAD"), seconds: secs, browser: BOS_URL, pass: rows.filter((r) => r.status === "PASS").length, fail: fails.length, rows, platforms: Object.fromEntries(plats.map((p) => [p, slim(data[p])])) };
  const file = path.join(OUT, "reports", `${STAMP}.json`);
  writeFileSync(file, JSON.stringify(report, null, 2));
  console.log(`\n| platform | check | result | detail |\n|---|---|---|---|`);
  for (const r of rows) console.log(`| ${r.platform} | ${r.check} | ${r.status} | ${(r.detail + (r.status === "FAIL" && r.evidence ? ` (${r.evidence})` : "")).replace(/\|/g, "/")} |`);
  console.log(`\n${report.pass} PASS, ${report.fail} FAIL in ${secs}s. Report: ${file}`);
  process.exit(fails.length ? 1 : 0);
}

async function browserProbe() {
  const { createRequire } = await import("node:module");
  const require = createRequire(import.meta.url);
  let pw;
  for (const n of ["playwright", "playwright-core"]) { try { pw = require(n); break; } catch { /* next */ } }
  if (!pw) { const g = execFileSync(process.platform === "win32" ? "npm.cmd" : "npm", ["root", "-g"], { encoding: "utf8", shell: true }).trim(); for (const p of [path.join(g, "playwright"), path.join(g, "@playwright", "mcp", "node_modules", "playwright")]) { try { pw = require(p); break; } catch { /* next */ } } }
  if (!pw) throw new Error("playwright is not installed");
  const browser = await pw.chromium.launch();
  try {
    const ctx = await browser.newContext({ viewport: { width: 1600, height: 900 } });
    const password = readFileSync(PW_FILE, "utf8").split(/\r?\n/)[0];
    const r = await ctx.request.post(`${BOS_URL}/v1/login`, { data: { user: env.BOS_USER ?? "owner", password }, headers: { Origin: BOS_URL } });
    if (!r.ok()) throw new Error(`sign-in answered ${r.status()}`);
    const page = await ctx.newPage();
    await page.goto(`${BOS_URL}/`);
    await page.getByRole("group", { name: "Desktop" }).waitFor({ timeout: 30000 });
    const shell = await page.evaluate(PROBE);
    shell.shot = path.join(RUN, "browser-shell.png");
    await page.screenshot({ path: shell.shot });
    return shell;
  } finally { await browser.close(); }
}

const slim = (d) => d && { apps: Array.isArray(d.apps) ? d.apps.map((a) => ({ id: a.id, version: a.version, name: a.name })) : d.apps, store: d.catalog?.apps ? d.catalog.apps.map((a) => ({ id: a.id, version: a.version })) : d.catalog, storeErrors: d.catalog?.sourceErrors ?? null, shell: d.shell };
const git = (...a) => { try { return execFileSync("git", ["-C", repo, ...a], { encoding: "utf8" }).trim(); } catch { return null; } };

main().catch((e) => { console.error(e); process.exit(2); });
