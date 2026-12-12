// SPDX-License-Identifier: MPL-2.0
// DEV-LOOP-1: one shell call against the devloop test server, as the owner: sign in (POST /v1/login), then the call over /v1/ws
// (`{id, cmd, args}` -> `{id, ok, value | code, error}`, docs in crates/battalion-server/src/ws.rs). Prints the answer as JSON;
// exits 1 when the call fails.
//
//   node packaging/server/devloop-call.mjs <url> <password file> <cmd> [<args json>]
//
// The password is read from the file (first line), never from the command line, and never printed.
import { readFileSync } from "node:fs";

const [base, pwFile, cmd, argsText] = process.argv.slice(2);
if (!base || !pwFile || !cmd) {
  console.error("usage: devloop-call.mjs <url> <password file> <cmd> [<args json>]");
  process.exit(64);
}
const password = readFileSync(pwFile, "utf8").split(/\r?\n/)[0];
const args = argsText ? JSON.parse(argsText) : {};

const login = await fetch(`${base}/v1/login`, {
  method: "POST",
  headers: { "content-type": "application/json", origin: base },
  body: JSON.stringify({ user: process.env.DEVLOOP_USER ?? "owner", password }),
});
if (!login.ok) {
  console.error(`sign-in answered ${login.status}`);
  process.exit(1);
}
const cookie = login.headers.getSetCookie().map((c) => c.split(";")[0]).join("; ");

const ws = new WebSocket(`${base.replace(/^http/, "ws")}/v1/ws`, { headers: { cookie, origin: base } });
const timer = setTimeout(() => {
  console.error(`${cmd}: no answer in 120s`);
  process.exit(1);
}, 120000);
ws.addEventListener("open", () => ws.send(JSON.stringify({ id: "devloop-1", cmd, args })));
ws.addEventListener("error", (e) => {
  console.error(`socket: ${e.message ?? e.type}`);
  process.exit(1);
});
ws.addEventListener("message", (m) => {
  const msg = JSON.parse(String(m.data));
  if (msg.id !== "devloop-1") return; // an event
  clearTimeout(timer);
  console.log(JSON.stringify(msg.ok ? msg.value : { error: msg.error, code: msg.code }));
  ws.close();
  process.exit(msg.ok ? 0 : 1);
});
