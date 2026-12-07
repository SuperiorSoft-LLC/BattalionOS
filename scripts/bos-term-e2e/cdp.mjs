// SPDX-License-Identifier: MPL-2.0
// BOS-TERM-2: a small WebView2 remote-debugging (CDP) client for the sandboxed dev BattalionOS of scripts/bos-term-e2e.ps1.
// It drives the OS's OWN windows through their pages only: no desktop input, no other browser. Loopback only.
//
//   node cdp.mjs <port> targets                              every page: "title | url"
//   node cdp.mjs <port> eval  <match> <js>                    run js (awaited) in the first page whose "title url" matches; JSON out
//   node cdp.mjs <port> wait  <match> <js> [timeoutMs]        run js until it is truthy (a page that matches may appear late); JSON out
//   node cdp.mjs <port> shot  <match> <file.png>              a screenshot of that page
//   node cdp.mjs <port> type  <match> <text>                  text typed into the page's focused element (as a person types it)
//   node cdp.mjs <port> key   <match> <key> [count]           a key press (Down, Up, Left, Right, Enter, Escape, Tab, q, ...) to the
//                                                             page's focused element, as a person's key (xterm turns it into bytes)
// FRAME=<regex> in the environment: eval and wait run inside that frame of the page.
// Exit 0 done, 1 failed (the reason on stderr).
import { writeFileSync } from "node:fs";

const [port, cmd, match, ...rest] = process.argv.slice(2);
if (!port || !cmd) {
  console.error("usage: node cdp.mjs <port> targets|eval|wait|shot|type|key ...");
  process.exit(1);
}
const base = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function pages() {
  const r = await fetch(`${base}/json`);
  return (await r.json()).filter((t) => t.type === "page");
}

async function find(m, timeoutMs = 0) {
  const re = new RegExp(m, "i");
  const end = Date.now() + timeoutMs;
  for (;;) {
    const t = (await pages()).find((p) => re.test(`${p.title} ${p.url}`));
    if (t) return t;
    if (Date.now() >= end) throw new Error(`no page matches /${m}/`);
    await sleep(250);
  }
}

function connect(t) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(t.webSocketDebuggerUrl);
    let id = 0;
    const waiting = new Map();
    const contexts = [];
    ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.method === "Runtime.executionContextCreated") contexts.push(msg.params.context);
      if (msg.id && waiting.has(msg.id)) {
        const { ok, fail } = waiting.get(msg.id);
        waiting.delete(msg.id);
        msg.error ? fail(new Error(msg.error.message)) : ok(msg.result);
      }
    };
    ws.onerror = () => reject(new Error(`cannot connect to ${t.webSocketDebuggerUrl}`));
    ws.onopen = () =>
      resolve({
        send: (method, params = {}) =>
          new Promise((ok, fail) => {
            const n = ++id;
            waiting.set(n, { ok, fail });
            ws.send(JSON.stringify({ id: n, method, params }));
          }),
        contexts,
        close: () => ws.close(),
      });
  });
}

// FRAME=<regex>: the default script context of the first frame of the page whose url matches (an app's page is a cross-origin
// iframe of the desktop page, not a target of its own).
async function frameContext(c, re) {
  const tree = await c.send("Page.getFrameTree");
  const all = [];
  const walk = (n) => {
    all.push(n.frame);
    (n.childFrames ?? []).forEach(walk);
  };
  walk(tree.frameTree);
  const f = all.find((x) => new RegExp(re, "i").test(x.url));
  if (!f) throw new Error(`no frame matches /${re}/`);
  await c.send("Runtime.enable");
  await sleep(200);
  const ctx = c.contexts.find((x) => x.auxData?.frameId === f.id && x.auxData?.isDefault);
  if (!ctx) throw new Error(`no script context for frame ${f.url}`);
  return ctx.id;
}

// js is an expression, or a function body (it has a `return`); either may use await.
async function evaluate(c, js) {
  const body = /\breturn\b/.test(js) ? js : `return (${js});`;
  const contextId = process.env.FRAME ? await frameContext(c, process.env.FRAME) : undefined;
  const r = await c.send("Runtime.evaluate", { expression: `(async () => { ${body} })()`, awaitPromise: true, returnByValue: true, contextId });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
  return r.result.value;
}

const KEYS = {
  Down: ["ArrowDown", 40],
  Up: ["ArrowUp", 38],
  Left: ["ArrowLeft", 37],
  Right: ["ArrowRight", 39],
  Enter: ["Enter", 13, "\r"],
  Escape: ["Escape", 27],
  Tab: ["Tab", 9, "\t"],
};

async function main() {
  if (cmd === "targets") {
    for (const p of await pages()) console.log(`${p.title} | ${p.url}`);
    return;
  }
  if (cmd === "eval" || cmd === "wait") {
    const [js, timeout] = rest;
    const limit = cmd === "wait" ? Number(timeout ?? 30000) : 0;
    const end = Date.now() + limit;
    for (;;) {
      let v = null;
      try {
        const c = await connect(await find(match, cmd === "wait" ? Math.max(0, end - Date.now()) : 0));
        try {
          v = await evaluate(c, js);
        } finally {
          c.close();
        }
      } catch (e) {
        if (cmd === "eval" || Date.now() >= end) throw e;
      }
      if (cmd === "eval" || v) {
        console.log(JSON.stringify(v));
        return;
      }
      if (Date.now() >= end) throw new Error(`timed out after ${limit} ms: ${js}`);
      await sleep(300);
    }
  }
  const c = await connect(await find(match, 5000));
  try {
    if (cmd === "shot") {
      const r = await c.send("Page.captureScreenshot", { format: "png" });
      writeFileSync(rest[0], Buffer.from(r.data, "base64"));
      console.log(rest[0]);
    } else if (cmd === "type") {
      await c.send("Input.insertText", { text: rest[0] });
      console.log(`typed ${rest[0].length} chars`);
    } else if (cmd === "key") {
      const [name, count] = rest;
      const [key, code, text] = KEYS[name] ?? [name, name.toUpperCase().charCodeAt(0), name];
      for (let i = 0; i < Number(count ?? 1); i++) {
        await c.send("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", key, code: key, windowsVirtualKeyCode: code, text });
        await c.send("Input.dispatchKeyEvent", { type: "keyUp", key, code: key, windowsVirtualKeyCode: code });
        await sleep(120);
      }
      console.log(`${name} x${count ?? 1}`);
    } else throw new Error(`unknown command ${cmd}`);
  } finally {
    c.close();
  }
}

// BOS-TERM-3: no process.exit() right after the socket closes: Node 24 on Windows then aborts on a libuv assertion
// (!(handle->flags & UV_HANDLE_CLOSING), src/win/async.c) with a non-zero code after the answer was printed. Set the code and let
// the loop drain; a socket that keeps it alive is cut after 2 s.
const done = (code) => {
  process.exitCode = code;
  setTimeout(() => process.exit(code), 2000).unref();
};
main().then(
  () => done(0),
  (e) => {
    console.error(String(e?.message ?? e));
    done(1);
  },
);
