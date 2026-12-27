// SPDX-License-Identifier: MPL-2.0
// APPS-COME-BACK-1 (Infantry ticket 81a414c8): the real Infantry AI daemon as an app of a windowless test OS
// (`bos-fixture-os boot`, the same start calls as the desktop), in a temp home, on one port. A fake `codex` agent has a turn that
// never ends. After an app update, an OS update, a killed OS and an ended Windows session the daemon must answer /health again
// within the limit with nobody opening it, and the cut turn must be continued. After Exit it must stay off.
//
//   node scripts/apps-come-back-e2e.mjs --os <bos-fixture-os.exe> --dll <infantry_distribution.dll> [--port 8813] [--limit-s 60]
//
// Ends only the processes it started (by its own child handles). Opens no window.
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";

const opt = (n, d) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : d; };
const PORT = Number(opt("port", "8813")), LIMIT = Number(opt("limit-s", "60")) * 1000;
const OS = opt("os"), DLL = opt("dll");
if (!OS || !DLL) { console.error("--os and --dll are needed"); process.exit(2); }
if ([8787, 8788, 8797, 8798, 18990].includes(PORT)) { console.error(`port ${PORT} is the owner's`); process.exit(2); }

const root = fs.mkdtempSync(path.join(os.tmpdir(), "bos-back-e2e-"));
const dir = (...p) => { const d = path.join(root, ...p); fs.mkdirSync(d, { recursive: true }); return d; };
const home = dir("home"), user = dir("user"), bin = dir("bin"), log = path.join(root, "codex.log");
const ID = "infantry-test", state = dir("home", "data", ID);
fs.writeFileSync(path.join(state, "launch.json"), JSON.stringify({ host: "127.0.0.1", port: PORT }));
// The fake agent: names its thread, notes the turn, ends a "hello" turn and works for ever on every other one. `--first-turn`
// skips the hello, so the very first turn of the conversation is the one that is cut.
const HELLO = !process.argv.includes("--first-turn");
fs.writeFileSync(path.join(bin, "codex.cmd"), `@"${process.execPath}" "%~dp0codex.mjs" %*\r\n`);
fs.writeFileSync(path.join(bin, "codex.mjs"), `import fs from "node:fs";
const a = process.argv.slice(2);
if (a[0] !== "exec") process.exit(0);
let p = ""; for await (const c of process.stdin) p += c;
const say = (o) => console.log(JSON.stringify(o));
say({ type: "thread.started", thread_id: "thread-e2e" });
say({ type: "turn.started" });
fs.appendFileSync(${JSON.stringify(log)}, JSON.stringify({ resume: a[1] === "resume" ? a[2] : null, prompt: p }) + "\\n");
if (p.trim().endsWith("hello")) say({ type: "turn.completed" });
else setInterval(() => {}, 1000);
`);
const pkg = (v) => {
  const d = dir(`pkg-${v}`);
  fs.mkdirSync(path.join(d, "lib"), { recursive: true });
  fs.copyFileSync(DLL, path.join(d, "lib", "infantry_distribution.dll"));
  fs.writeFileSync(path.join(d, "app.json"), JSON.stringify({
    manifest: 1, id: ID, name: "Infantry test", version: v, contract: { min: 1, max: 1 },
    process: { "windows-x86_64": { library: "lib/infantry_distribution.dll", args: [], env: {}, envScrub: ["INFANTRY_", "AGENTHQ_"], readyTimeoutMs: 60000, stopTimeoutMs: 15000 } },
    state: { schema: 1 }, permissions: ["process.spawn"],
  }));
  return d;
};

const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(INFANTRY|AGENTHQ|BATTALION|BOS|CLAUDE|CODEX|OPENAI|ANTHROPIC)/i.test(k) && !/^path$/i.test(k)));
Object.assign(env, { PATH: [bin, path.dirname(process.execPath), "C:\\Windows\\System32", "C:\\Windows"].join(";"), HOME: user, USERPROFILE: user, LOCALAPPDATA: dir("user", "local"), APPDATA: dir("user", "roaming"), CODEX_HOME: dir("user", ".codex"), CLAUDE_CONFIG_DIR: dir("user", ".claude"), OPENAI_API_KEY: "fake-for-test", BATTALION_HOME: home });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const health = async () => { try { return (await fetch(`http://127.0.0.1:${PORT}/health`, { signal: AbortSignal.timeout(1500) })).ok; } catch { return false; } };
const until = async (what, f, ms) => { const t = Date.now(); for (;;) { if (await f()) return Date.now() - t; if (Date.now() - t > ms) throw new Error(`timed out: ${what}`); await sleep(150); } };
const turns = () => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n").filter(Boolean).map((l) => JSON.parse(l)) : []);

let cur = null;
async function boot() {
  const p = spawn(OS, ["boot", home], { env, cwd: root, windowsHide: true, stdio: ["pipe", "pipe", fs.openSync(path.join(root, "os.err"), "a")] });
  const lines = [], wait = [];
  readline.createInterface({ input: p.stdout }).on("line", (l) => (wait.length ? wait.shift()(l) : lines.push(l)));
  const next = () => (lines.length ? Promise.resolve(lines.shift()) : new Promise((r) => wait.push(r)));
  const gone = new Promise((r) => p.on("exit", (c) => { for (const w of wait.splice(0)) w(`the test OS ended (${c}); see ${path.join(root, "os.err")}`); r(c); }));
  cur = { p, next, gone, ask: async (c) => { p.stdin.write(c + "\n"); const l = await next(); if (!l.startsWith("OK")) throw new Error(`${c}: ${l}`); return l.slice(3); } };
  return cur;
}
async function ready(o) { for (;;) { const l = await o.next(); if (l.startsWith("READY")) return; throw new Error(l); } }

let bad = 0;
const check = (ok, text) => { console.log(`${ok ? "PASS" : "FAIL"} ${text}`); if (!ok) bad++; };
/** `act` ends and restarts something; then: health within the limit, and the cut turn continued on its own conversation. */
async function scenario(name, act) {
  const before = turns().length, began = Date.now();
  try {
    await act();
    await until("health", health, LIMIT);
    const ms = Date.now() - began;
    check(true, `${name}: the daemon answers /health ${(ms / 1000).toFixed(1)} s after the restart began, nobody opened it`);
    await until("the cut turn continued", () => turns().length > before, LIMIT);
    const t = turns().at(-1);
    check(t.resume === "thread-e2e" && /[Cc]ontinue where you left off/.test(t.prompt), `${name}: the busy session resumed (resume=${t.resume}, "${t.prompt.trim().slice(-60)}")`);
  } catch (e) { check(false, `${name}: ${e.message}`); }
  await sleep(1500); // the resumed turn is saved as busy
}

try {
  if (await health()) throw new Error(`something already answers on ${PORT}`);
  let o = await boot();
  await ready(o);
  await o.ask(`install ${pkg("1.0.1")}`);
  await o.ask(`start ${ID}`);
  await until("first health", health, LIMIT);
  const ws = new WebSocket(`ws://127.0.0.1:${PORT}/ws`);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = () => j(new Error("ws")); });
  const sid = new Promise((r) => { ws.onmessage = (m) => { const e = JSON.parse(m.data); if (e.type === "session" && e.sessionId) r(e.sessionId); }; });
  ws.send(JSON.stringify({ type: "new", data: JSON.stringify({ provider: "codex", cwd: dir("work"), prompt: HELLO ? "hello" : "long work" }) }));
  if (HELLO) {
    await until("the hello turn", () => turns().length === 1, 30000);
    await sleep(2500);
    ws.send(JSON.stringify({ type: "prompt", data: "long work", sessionId: await sid }));
  }
  await until("the fake agent is busy", () => turns().length === (HELLO ? 2 : 1), 30000);
  await sleep(1500);
  ws.close();

  await scenario("Infantry app update", async () => { await o.ask(`install ${pkg("1.0.2")}`); const s = await o.ask(`status ${ID}`); check(s.startsWith("running"), `Infantry app update: installed, state ${s}`); });
  const restart = (how) => async () => { if (how === "kill") o.p.kill(); else await o.ask(how); await o.gone; await until("the old daemon is gone", async () => !(await health()), 20000); o = await boot(); await ready(o); };
  await scenario("BattalionOS update", restart("update"));
  await scenario("BattalionOS killed", restart("kill"));
  await scenario("Windows session ended", restart("session-end"));
  await restart("exit")();
  await sleep(3000);
  check(!(await health()), "Exit chosen by the person: the daemon stays off");
} catch (e) { check(false, e.stack); } finally {
  if (cur && cur.p.exitCode === null) { cur.p.stdin.write("exit\n"); await Promise.race([cur.gone, sleep(25000)]); cur.p.kill(); }
  console.log(bad ? `${bad} check(s) failed; kept ${root}` : "all checks passed");
  if (!bad) fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
process.exit(bad ? 1 : 0);
