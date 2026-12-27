// SPDX-License-Identifier: MPL-2.0
// RUNNING-TRUTH-1: a window left open while the server restarted is opened again on the new run, which knows no window.
import { describe, expect, it } from "vitest";
import type { InstalledApp } from "../src/os";
import { openMains, reopenWindows, type ReopenDeps } from "../src/reopenWindows";
import { initial, reduce, type Model, type Win } from "../src/store";
import { createWebTransport, type SocketLike } from "../src/webTransport";

const app = (id: string, state = "running") => ({ id, name: id, version: "1.0.0", state }) as InstalledApp;
const main = (id: string, z: number, more: Partial<Win> = {}): Win => ({ wid: `w-${id}-7`, app: id, title: id, state: "normal", z, kind: "float", main: true, ...more });
const model = (...wins: Win[]): Model =>
  wins.reduce((m, w) => reduce(m, { type: "wins-loaded", id: w.app, wins: [w] }), reduce(reduce(initial, { type: "wm", on: true }), { type: "installed-loaded", apps: wins.map((w) => app(w.app)) }));

/** A server that knows the windows in `known`; what was asked of it, in order. */
function server(known: Record<string, Win[]>, states: Record<string, string> = {}) {
  const log: string[] = [];
  const pending = new Set<string>();
  const d: ReopenDeps = {
    pending,
    settled: (id) => void log.push(`read ${id}${pending.has(id) ? " while pending" : ""}`),
    winCall: async (id, cmd, args) => { if (cmd === "os_win_list") return known[id] ?? []; log.push(`${cmd} ${id} ${String(args.wid)}`); return null; },
    os: {
      shellWinMain: async (id) => { if (id === "gone") throw new Error("not installed"); log.push(`open ${id}`); const w = main(id, 0, { wid: `w-${id}-1` }); known[id] = [w]; return w; },
      listApps: async () => Object.entries(states).map(([id, s]) => app(id, s)),
      startApp: async (id) => void log.push(`start ${id}`),
    },
  };
  return { d, log };
}

describe("windows left open over a server restart", () => {
  it("opens them again bottom to top, keeps a minimized one minimized, and starts only an app that does not run", async () => {
    const m = model(main("top", 9), main("low", 1, { state: "minimized" }));
    expect(openMains(m).map((w) => w.app)).toEqual(["low", "top"]);
    const { d, log } = server({}, { low: "stopped", top: "starting" });
    await reopenWindows(m, d);
    expect(log).toEqual(["open low", "os_win_minimize low w-low-1", "start low", "read low", "open top", "read top"]);
    expect(d.pending.size).toBe(0);
  });

  it("does nothing when the server still knows the window (a network break)", async () => {
    const w = main("a", 1);
    const { d, log } = server({ a: [w] }, { a: "running" });
    await reopenWindows(model(w), d);
    expect(log).toEqual(["read a"]);
  });

  it("an app that cannot be opened any more is read as it is, and the others still open", async () => {
    const { d, log } = server({}, { b: "running" });
    await reopenWindows(model(main("gone", 1), main("b", 2)), d);
    expect(log).toEqual(["read gone", "open b", "read b"]);
  });

  it("the transport tells a reconnect, never the first connect", async () => {
    const socks: SocketLike[] = [];
    const t = createWebTransport({ url: () => "ws://x", retryMs: () => 0, socket: () => { const s = { send() {}, close() {}, onopen: null, onmessage: null, onclose: null, onerror: null } as SocketLike; socks.push(s); return s; } });
    let n = 0;
    t.onReconnect(() => void n++);
    t.listen("x", () => {});
    socks[0]!.onopen!();
    expect(n).toBe(0);
    socks[0]!.onclose!();
    await new Promise((r) => setTimeout(r, 5));
    socks[1]!.onopen!();
    expect(n).toBe(1);
  });

  it("calls made while the connection is down wait for the one reconnect, on one socket", async () => {
    const socks: SocketLike[] = [], timers: (() => void)[] = [], sent: string[] = [];
    const t = createWebTransport({ url: () => "ws://x", setTimer: (f) => void timers.push(f), socket: () => { const s = { send: (d: string) => void sent.push(d), close() {}, onopen: null, onmessage: null, onclose: null, onerror: null } as SocketLike; socks.push(s); return s; } });
    t.listen("x", () => {});
    socks[0]!.onopen!();
    socks[0]!.onclose!();
    void t.invoke("c");
    t.listen("y", () => {});
    expect(socks.length).toBe(1);
    timers.shift()!();
    await Promise.resolve();
    expect(socks.length).toBe(2);
    socks[1]!.onopen!();
    expect(sent.map((s) => (JSON.parse(s) as { cmd: string }).cmd)).toEqual(["c"]);
  });

  it("events of a restarted server, which counts from the start again, are heard", async () => {
    const socks: SocketLike[] = [];
    const t = createWebTransport({ url: () => "ws://x", retryMs: () => 0, socket: () => { const s = { send() {}, close() {}, onopen: null, onmessage: null, onclose: null, onerror: null } as SocketLike; socks.push(s); return s; } });
    const heard: unknown[] = [];
    t.listen("e", (p) => heard.push(p));
    const say = (i: number, seq: number, payload: string) => socks[i]!.onmessage!({ data: JSON.stringify({ event: "e", seq, payload }) });
    socks[0]!.onopen!();
    say(0, 40, "before");
    say(0, 40, "again");
    socks[0]!.onclose!();
    await new Promise((r) => setTimeout(r, 5));
    socks[1]!.onopen!();
    say(1, 1, "unlocked");
    say(1, 1, "again");
    say(1, 2, "next");
    expect(heard).toEqual(["before", "unlocked", "next"]);
    // The new run's first event can carry the very number heard last.
    socks[1]!.onclose!();
    await new Promise((r) => setTimeout(r, 5));
    socks[2]!.onopen!();
    say(2, 2, "same number");
    expect(heard.at(-1)).toBe("same number");
  });
});
