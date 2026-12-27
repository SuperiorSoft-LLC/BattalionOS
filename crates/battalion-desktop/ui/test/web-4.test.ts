// SPDX-License-Identifier: MPL-2.0
// WEB-4: webOs over a mocked socket (call, error code, event, reconnect with resume), and the one-file rule for `__TAURI__`.
import { describe, expect, it } from "vitest";
import { createWebOs, pickOs } from "../src/os";
import { CallError, createWebTransport, type SocketLike, type WebAuth } from "../src/webTransport";

class FakeSocket implements SocketLike {
  static all: FakeSocket[] = [];
  sent: { id: number; cmd: string; args: unknown }[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(readonly url: string) { FakeSocket.all.push(this); }
  send(d: string) { this.sent.push(JSON.parse(d)); }
  close() { this.onclose?.(); }
  open() { this.onopen?.(); }
  push(m: unknown) { this.onmessage?.({ data: JSON.stringify(m) }); }
}
const loc = (assigned: string[] = []) => ({ protocol: "http:", host: "127.0.0.1:9", assign: (u: string) => void assigned.push(u) });
const auth = (login = false, signedIn = true): WebAuth => ({ session: async () => ({ signedIn, login }), login: async () => ({ signedIn: true }), setup: async () => {}, logout: async () => {}, csrf: () => undefined });
const tick = () => new Promise((r) => setTimeout(r, 0));
const fresh = () => { FakeSocket.all = []; };

describe("webOs over a socket", () => {
  it("a call is a frame; the answer resolves it", async () => {
    fresh();
    const os = createWebOs({ location: loc(), auth: auth(), socket: (u) => new FakeSocket(u) });
    const p = os.listApps();
    const s = FakeSocket.all[0]!;
    expect(s.url).toBe("ws://127.0.0.1:9/v1/ws");
    s.open();
    await tick();
    expect(s.sent[0]).toMatchObject({ cmd: "os_list_apps" });
    s.push({ id: s.sent[0]!.id, ok: true, value: [{ id: "calendar" }] });
    expect(await p).toEqual([{ id: "calendar" }]);
  });

  it("a refusal rejects with its code and message", async () => {
    fresh();
    const os = createWebOs({ location: loc(), auth: auth(), socket: (u) => new FakeSocket(u) });
    const p = os.invoke("os_update_state");
    const s = FakeSocket.all[0]!;
    s.open();
    await tick();
    s.push({ id: s.sent[0]!.id, ok: false, code: "denied", error: "not on a server" });
    await expect(p).rejects.toMatchObject({ code: "denied", message: "not on a server" });
    await expect(p).rejects.toBeInstanceOf(CallError);
  });

  it("an event reaches its listener; a repeated seq is heard once", async () => {
    fresh();
    const os = createWebOs({ location: loc(), auth: auth(), socket: (u) => new FakeSocket(u) });
    const got: unknown[] = [];
    await os.listen("os://app-state", (p) => got.push(p));
    const s = FakeSocket.all[0]!;
    s.open();
    s.push({ event: "os://app-state", seq: 4, payload: { id: "a" } });
    s.push({ event: "os://app-state", seq: 4, payload: { id: "a" } });
    s.push({ event: "os://other", seq: 5, payload: 1 });
    expect(got).toEqual([{ id: "a" }]);
  });

  it("a lost socket fails the call in flight, reconnects and resumes after the last seq", async () => {
    fresh();
    const timers: (() => void)[] = [];
    const t = createWebTransport({
      url: (since) => `ws://x/v1/ws${since === null ? "" : `?since=${since}`}`,
      socket: (u) => new FakeSocket(u),
      setTimer: (fn) => void timers.push(fn),
    });
    const heard: unknown[] = [];
    t.listen("e", (p) => heard.push(p));
    const flight = t.invoke("c");
    const a = FakeSocket.all[0]!;
    a.open();
    await tick();
    a.push({ event: "e", seq: 7, payload: "one" });
    a.close();
    await expect(flight).rejects.toMatchObject({ code: "disconnected" });
    timers.shift()!();
    await tick();
    const b = FakeSocket.all[1]!;
    expect(b.url).toBe("ws://x/v1/ws?since=7");
    b.open();
    b.push({ event: "e", seq: 8, payload: "two" }); // the server sends only what came after `since`
    b.push({ event: "e", seq: 8, payload: "two" }); // a repeat is ignored
    expect(heard).toEqual(["one", "two"]);
    const next = t.invoke("c2");
    await tick();
    b.push({ id: b.sent[0]!.id, ok: true, value: 1 });
    expect(await next).toBe(1);
  });

  it("a session that ended stops the reconnect and sends the page to sign-in", async () => {
    fresh();
    const assigned: string[] = [];
    const timers: (() => void)[] = [];
    const os = createWebOs({ location: loc(assigned), auth: auth(true, false), socket: (u) => new FakeSocket(u), setTimer: (fn) => void timers.push(fn) });
    void os.listApps().catch(() => {});
    FakeSocket.all[0]!.open();
    FakeSocket.all[0]!.close();
    timers.shift()!();
    await tick();
    await tick();
    expect(assigned).toEqual(["login.html"]);
    expect(FakeSocket.all).toHaveLength(1);
  });

  it("asks the server for its platform (UNIFY-2: os_platform, no list in the client), and has no native window", async () => {
    fresh();
    const os = createWebOs({ location: loc(), auth: auth(), socket: (u) => new FakeSocket(u) });
    const p = os.platform();
    const s = FakeSocket.all[0]!;
    s.open();
    await tick();
    expect(s.sent[0]).toMatchObject({ cmd: "os_platform" });
    s.push({ id: s.sent[0]!.id, ok: true, value: { platform: "server", features: [], dev: false, groupWindows: true } });
    expect(await p).toEqual({ platform: "server", features: [] });
    expect(await os.currentWindow().isMaximized()).toBe(false);
  });

  it("pickOs sends a signed-out browser to login.html and draws nothing", async () => {
    const assigned: string[] = [];
    expect(await pickOs({ location: loc(assigned), auth: auth(true, false) })).toBeNull();
    expect(assigned).toEqual(["login.html"]);
    expect(await pickOs({ location: loc(), auth: auth(true, true), socket: (u) => new FakeSocket(u) })).not.toBeNull();
  });
});

describe("the transport is os.ts's alone", () => {
  it("no other source file names __TAURI__", () => {
    const files = import.meta.glob("../src/**/*.{ts,tsx}", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
    const bad = Object.entries(files).filter(([f, text]) => !f.endsWith("/os.ts") && text.includes("__TAURI__")).map(([f]) => f);
    expect(bad).toEqual([]);
  });
});
