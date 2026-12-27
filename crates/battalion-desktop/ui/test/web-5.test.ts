// SPDX-License-Identifier: MPL-2.0
// WEB-5: an app's page in a browser. The same bridge as the desktop (frames.ts `answer`) relays a frame's call to webOs with the
// FRAME's app id (never the message's), over the socket to bos-server; a sandbox page (origin "null") is answered by its window,
// and posted to with "*"; a browser host offers no pop-out and no native window manager.
import { describe, expect, it } from "vitest";
import { answer, postTarget, type FrameBackend, type FrameEntry } from "../src/frames";
import { createWebOs, hostOs, type Os } from "../src/os";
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
const auth: WebAuth = { session: async () => ({ signedIn: true, login: true }), login: async () => ({ signedIn: true }), setup: async () => {}, logout: async () => {}, csrf: () => undefined };
const tick = () => new Promise((r) => setTimeout(r, 0));

/** The store half of the shell's frame backend (AppFrames builds the same: `store: os.frameStore`), on `os`. */
const backendOn = (os: Os): FrameBackend => {
  const no = () => Promise.reject(new Error("not in this test"));
  return {
    appStatus: no, appHealth: no, badge: no, close: () => {}, minimize: () => {}, pickFolder: no, pickFile: no, openExternal: no, loginOpen: no, loginClose: no, notify: no, scanCode: no, win: no,
    store: os.frameStore ? (id, cmd, args) => os.frameStore!(id, cmd, args) : undefined,
  };
};

function setup() {
  FakeSocket.all = [];
  const os = createWebOs({ location: loc, auth, socket: (u) => new FakeSocket(u) });
  const s = () => FakeSocket.all[0]!;
  return { os, s };
}

describe("an app's page in a browser", () => {
  it("a frame's store call is relayed to bos-server as os_frame_store with the frame's app id", async () => {
    const { os, s } = setup();
    const win = {};
    const frames: FrameEntry[] = [{ id: "battalion-calendar", origin: "http://battalion-calendar--sam.localhost:9", window: win }];
    const r = answer(frames, { source: win, origin: "http://battalion-calendar--sam.localhost:9", data: { bos: 1, id: "q1", cmd: "os_store_get", args: { key: "events" } } }, backendOn(os));
    await tick();
    s().open();
    await tick();
    expect(s().sent[0]).toMatchObject({ cmd: "os_frame_store", args: { id: "battalion-calendar", cmd: "os_store_get", args: { key: "events" } } });
    s().push({ id: s().sent[0]!.id, ok: true, value: { value: "dentist" } });
    expect(await r).toEqual({ to: win, origin: "http://battalion-calendar--sam.localhost:9", message: { bos: 1, id: "q1", ok: true, result: { value: "dentist" } } });
  });

  it("a server refusal reaches the page as the call's error", async () => {
    const { os, s } = setup();
    const win = {};
    const frames: FrameEntry[] = [{ id: "cal", origin: "http://cal--sam.localhost:9", window: win }];
    const r = answer(frames, { source: win, origin: "http://cal--sam.localhost:9", data: { bos: 1, id: "q2", cmd: "os_store_set", args: { key: "k", value: 1 } } }, backendOn(os));
    await tick();
    s().open();
    await tick();
    s().push({ id: s().sent[0]!.id, ok: false, code: "denied", error: "the session is locked" });
    expect((await r)?.message).toMatchObject({ ok: false, error: "the session is locked" });
  });

  it("a page may not name another app, a window the shell did not make gets nothing, and the origin must be the frame's", async () => {
    const { os, s } = setup();
    const win = {};
    const frames: FrameEntry[] = [{ id: "cal", origin: "http://cal--sam.localhost:9", window: win }];
    const other = await answer(frames, { source: win, origin: "http://cal--sam.localhost:9", data: { bos: 1, id: "q3", cmd: "os_store_get", args: { id: "notes", key: "k" } } }, backendOn(os));
    expect(other?.message).toMatchObject({ ok: false, error: "app 'cal' may not act on app 'notes'" });
    expect(await answer(frames, { source: {}, origin: "http://cal--sam.localhost:9", data: { bos: 1, id: "q4", cmd: "os_store_get" } }, backendOn(os))).toBeNull();
    // Another person's origin for the same app (`cal--bob`) is not this frame's.
    expect(await answer(frames, { source: win, origin: "http://cal--bob.localhost:9", data: { bos: 1, id: "q5", cmd: "os_store_get" } }, backendOn(os))).toBeNull();
    await tick();
    expect(FakeSocket.all.flatMap((x) => x.sent)).toEqual([]);
    void s;
  });

  it("a sandbox page (an opaque origin) is answered by its window and posted to with '*'", async () => {
    const { os, s } = setup();
    const win = {};
    const frames: FrameEntry[] = [{ id: "cal", origin: "null", window: win }];
    const r = answer(frames, { source: win, origin: "null", data: { bos: 1, id: "q6", cmd: "os_store_list" } }, backendOn(os));
    await tick();
    s().open();
    await tick();
    expect(s().sent[0]).toMatchObject({ cmd: "os_frame_store", args: { id: "cal", cmd: "os_store_list" } });
    s().push({ id: s().sent[0]!.id, ok: true, value: [] });
    const reply = await r;
    expect(reply?.to).toBe(win);
    expect(postTarget(reply!.origin)).toBe("*");
    // A frame with a real origin is posted to at that origin only.
    expect(postTarget("http://cal--sam.localhost:9")).toBe("http://cal--sam.localhost:9");
    // A null-origin message from a window that is not the frame gets nothing.
    expect(await answer(frames, { source: {}, origin: "null", data: { bos: 1, id: "q7", cmd: "os_store_list" } }, backendOn(os))).toBeNull();
  });

  // UNIFY-1 changed WEB-5's follow-up: the window manager is the server's too (in-page floats); only pop-out stays desktop-only.
  it("a browser host has the window manager but no pop-out; the desktop keeps both", () => {
    const { os } = setup();
    expect(os.shellWinPopOut).toBeUndefined();
    expect([os.shellWinMain, os.shellWin, os.shellWinBounds].every((f) => typeof f === "function")).toBe(true);
    expect(typeof os.appPage).toBe("function");
    expect([hostOs.shellWinPopOut, hostOs.shellWinMain, hostOs.shellWin, hostOs.shellWinBounds].every((f) => typeof f === "function")).toBe(true);
  });
});
