// SPDX-License-Identifier: MPL-2.0
// WEB-4B: one shared spec, run against hostOs (a mocked Tauri invoke/listen) and webOs (a mocked /v1/ws socket). Both answer from
// the same fixtures; results, refusals (code + message) and event payloads must be identical.
import { afterEach, describe, expect, it } from "vitest";
import { createWebOs, hostOs, type Os } from "../src/os";
import type { SocketLike, WebAuth } from "../src/webTransport";

type Frame = { cmd: string; args: Record<string, unknown> };
const FIXTURES: Record<string, unknown> = {
  os_list_apps: [{ id: "calendar", name: "Calendar" }],
  os_catalog: { apps: [{ id: "notes" }], rejected: [], fromCache: ["main"] },
  os_frame_fs: { entries: [{ name: "a.txt", dir: false }] },
  os_users_list: [{ id: "me", name: "Me", role: "owner" }],
  os_login_status: { enabled: true, user: "me" },
  os_fs_info: { root: "/bos" },
};
const REFUSAL = { code: "denied", message: "not allowed here" };
const EVENT = { event: "os://app-updated", payload: { id: "calendar" } };

/** A backend answers a command from the fixtures, or refuses it; an event is pushed through `emit`. */
interface Backend { os: Os; calls: Frame[]; emit(name: string, payload: unknown): void; teardown(): void }

function answer(f: Frame): { ok: true; value: unknown } | { ok: false; code: string; error: string } {
  if (f.cmd === "os_update_state") return { ok: false, ...{ code: REFUSAL.code, error: REFUSAL.message } };
  return { ok: true, value: FIXTURES[f.cmd] ?? null };
}

function hostBackend(): Backend {
  const calls: Frame[] = [];
  const subs = new Map<string, ((e: { payload: unknown }) => void)[]>();
  (globalThis as { __TAURI__?: unknown }).__TAURI__ = {
    core: {
      invoke: async (cmd: string, args: Record<string, unknown> = {}) => {
        calls.push({ cmd, args });
        const r = answer({ cmd, args });
        if (r.ok) return r.value;
        // Tauri rejects with the host's error value; the shell reads it as { code, message }.
        throw Object.assign(new Error(r.error), { code: r.code });
      },
    },
    event: { listen: async (n: string, cb: (e: { payload: unknown }) => void) => (subs.set(n, [...(subs.get(n) ?? []), cb]), () => {}) },
    window: { getCurrentWindow: () => ({}) },
  };
  return { os: hostOs, calls, emit: (n, p) => subs.get(n)?.forEach((cb) => cb({ payload: p })), teardown: () => void delete (globalThis as { __TAURI__?: unknown }).__TAURI__ };
}

class Sock implements SocketLike {
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(readonly calls: Frame[]) { queueMicrotask(() => this.onopen?.()); }
  send(d: string) {
    const m = JSON.parse(d) as { id: number; cmd: string; args: Record<string, unknown> };
    this.calls.push({ cmd: m.cmd, args: m.args });
    const r = answer(m);
    queueMicrotask(() => this.onmessage?.({ data: JSON.stringify({ id: m.id, ...r }) }));
  }
  close() {}
  push(m: unknown) { this.onmessage?.({ data: JSON.stringify(m) }); }
}

function webBackend(): Backend {
  const calls: Frame[] = [];
  let sock: Sock | null = null;
  const auth: WebAuth = { session: async () => ({ signedIn: true, login: false }), login: async () => ({ signedIn: true }), setup: async () => {}, logout: async () => {}, csrf: () => undefined };
  const os = createWebOs({ location: { protocol: "http:", host: "h", assign: () => {} }, auth, socket: () => (sock = new Sock(calls)) });
  let seq = 0;
  // createWebOs installed webHost; hostOs is used by it, so no __TAURI__ may exist.
  return { os, calls, emit: (n, p) => sock!.push({ event: n, seq: ++seq, payload: p }), teardown: () => {} };
}

afterEach(() => void delete (globalThis as { __TAURI__?: unknown }).__TAURI__);

/** The shared table: each case runs on an Os and answers a plain value. */
const CASES: { name: string; run(os: Os): Promise<unknown>; cmd: string }[] = [
  { name: "listApps", cmd: "os_list_apps", run: (os) => os.listApps() },
  { name: "catalog (fromCache flag normalised)", cmd: "os_catalog", run: (os) => os.catalog() },
  { name: "fs list", cmd: "os_frame_fs", run: (os) => os.frameFs("calendar", "list", { path: "/" }) },
  { name: "fs read", cmd: "os_frame_fs", run: (os) => os.frameFs("calendar", "read", { path: "/a.txt" }) },
  { name: "fs write", cmd: "os_frame_fs", run: (os) => os.frameFs("calendar", "write", { path: "/a.txt", data: "x" }) },
  { name: "fsInfo", cmd: "os_fs_info", run: (os) => os.fsInfo() },
  { name: "users list", cmd: "os_users_list", run: (os) => os.users!.list() },
  { name: "login status", cmd: "os_login_status", run: (os) => os.users!.loginStatus() },
];

async function outcome(p: Promise<unknown>): Promise<{ ok: true; value: unknown } | { ok: false; code: unknown; message: string }> {
  try { return { ok: true, value: await p }; } catch (e) {
    const x = e as { code?: unknown; message?: string };
    return { ok: false, code: x.code, message: x.message ?? String(e) };
  }
}

const run = async (make: () => Backend, f: (b: Backend) => Promise<unknown>) => {
  const b = make();
  try { return await outcome(f(b)); } finally { b.teardown(); }
};

describe("hostOs and webOs agree", () => {
  for (const c of CASES) {
    it(`${c.name}: same result, same command and arguments`, async () => {
      let hostCalls: Frame[] = [], webCalls: Frame[] = [];
      const h = await run(hostBackend, async (b) => { hostCalls = b.calls; return c.run(b.os); });
      const w = await run(webBackend, async (b) => { webCalls = b.calls; return c.run(b.os); });
      expect(h.ok).toBe(true);
      expect(w).toEqual(h);
      expect(webCalls).toEqual(hostCalls);
      expect(hostCalls[0]!.cmd).toBe(c.cmd);
    });
  }

  it("a refusal carries the same code and message", async () => {
    const h = await run(hostBackend, (b) => b.os.osUpdateState());
    const w = await run(webBackend, (b) => b.os.osUpdateState());
    expect(h).toEqual({ ok: false, ...REFUSAL });
    expect(w).toEqual(h);
  });

  it("an event subscription hears the same payload", async () => {
    const heard = async (make: () => Backend) => {
      const b = make();
      try {
        const got: unknown[] = [];
        const off = b.os.onAppUpdated!((id) => got.push(id));
        await new Promise((r) => setTimeout(r, 0));
        b.emit(EVENT.event, EVENT.payload);
        off();
        return got;
      } finally { b.teardown(); }
    };
    const h = await heard(hostBackend);
    const w = await heard(webBackend);
    expect(h).toEqual(["calendar"]);
    expect(w).toEqual(h);
  });
});
