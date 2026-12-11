// SPDX-License-Identifier: MPL-2.0
// UNIFY-1: in a browser, a `windowed` app's window is a draggable float in the page, from the same window state and events as on
// the desktop: webOs sends the window manager's commands (os_shell_win_main, os_shell_win_bounds, os_shell_win, os_frame_win_*)
// to bos-server with the page's view, the `os://win` events the server pushes reach the shell, and the float layer draws the row.
import { describe, expect, it } from "vitest";
import { floatBox, floatsOf } from "../src/floats";
import { createWebOs, type InstalledApp } from "../src/os";
import { initial, reduce, type Win } from "../src/store";
import type { SocketLike, WebAuth } from "../src/webTransport";

class FakeSocket implements SocketLike {
  static all: FakeSocket[] = [];
  sent: { id: number; cmd: string; args: Record<string, unknown> }[] = [];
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
const loc = { protocol: "http:", host: "127.0.0.1:9", assign: () => {} };
const auth: WebAuth = { session: async () => ({ signedIn: true, login: false }), login: async () => ({ signedIn: true }), setup: async () => {}, logout: async () => {}, csrf: () => undefined };
const tick = () => new Promise((r) => setTimeout(r, 0));
const VIEW = { w: 1500, h: 840 };

function setup() {
  FakeSocket.all = [];
  const os = createWebOs({ location: loc, auth, socket: (u) => new FakeSocket(u), viewport: () => VIEW });
  return { os, s: () => FakeSocket.all[0]! };
}

describe("windowed apps as floats in a browser (UNIFY-1)", () => {
  it("the window manager's calls go to the server's shell table with the page's view", async () => {
    const { os, s } = setup();
    const main = os.shellWinMain!("files");
    const moved = os.shellWinBounds!("files", "w-files-1", { x: 40, y: 50, w: 700, h: 500 });
    const snap = os.shellWin!("files", "os_win_snap", { wid: "w-files-1", zone: "left" });
    const own = os.frameWin("files", "os_win_open", { key: "k", kind: "float" });
    await tick();
    s().open();
    await tick();
    expect(s().sent.map((f) => [f.cmd, f.args])).toEqual([
      ["os_shell_win_main", { id: "files", surface: VIEW }],
      ["os_shell_win_bounds", { id: "files", wid: "w-files-1", bounds: { x: 40, y: 50, w: 700, h: 500 }, surface: VIEW }],
      ["os_shell_win", { id: "files", cmd: "os_win_snap", args: { wid: "w-files-1", zone: "left" }, surface: VIEW }],
      ["os_frame_win_open", { id: "files", args: { key: "k", kind: "float" }, surface: VIEW }],
    ]);
    const row: Win = { wid: "w-files-1", app: "files", key: "bos:main", main: true, kind: "float", title: "Files", state: "normal", z: 1, bounds: { x: 40, y: 40, w: 900, h: 600 } } as Win;
    for (const [i, value] of [row, { state: "normal", bounds: row.bounds }, { state: { snap: "left" } }, { wid: "w-files-2" }].entries()) {
      s().push({ id: s().sent[i]!.id, ok: true, value });
    }
    expect(await main).toEqual(row);
    await Promise.all([moved, snap, own]);
    expect(os.shellWinPopOut, "a browser opens no OS window: no pop-out").toBeUndefined();
  });

  it("an os://win the server pushes reaches the shell, and the float layer draws the row in the page", async () => {
    const { os, s } = setup();
    const heard: unknown[] = [];
    const off = os.onWin((p) => heard.push(p));
    await tick();
    s().open();
    await tick();
    const payload = { bos: 1, event: "os_win", id: "files", wid: "w-files-1", change: "state", state: "normal", bounds: { x: 300, y: 200, w: 700, h: 500 } };
    s().push({ event: "os://win", seq: 7, payload });
    expect(heard).toEqual([payload]);
    off();
    // The row the server keeps (the same one the desktop keeps) is a float the page draws at its bounds, inside the view.
    const app = { id: "files", name: "Files", version: "1.0.0", state: "running" } as InstalledApp;
    let m = reduce(initial, { type: "installed-loaded", apps: [app] });
    const win: Win = { wid: "w-files-1", app: "files", title: "Files", state: "normal", z: 1, kind: "float", route: "/", bounds: payload.bounds } as Win;
    m = reduce(m, { type: "wins-loaded", id: "files", wins: [win] });
    expect(floatsOf(m).map((w) => w.wid)).toEqual(["w-files-1"]);
    expect(floatBox(floatsOf(m)[0]!, VIEW)).toEqual({ x: 300, y: 200, w: 700, h: 500 });
  });
});
