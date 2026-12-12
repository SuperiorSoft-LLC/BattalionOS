// SPDX-License-Identifier: MPL-2.0
// OS-GAP-NET-1: a page's OS capabilities (keystore.*, net.*, schedule.*) through the frame bridge, the events a page hears
// (os_schedule to its own app only, os_network and os_keystore to every app), and the words and rules of the origin prompt.
import { describe, expect, it } from "vitest";
import { answer, FRAME_COMMANDS, keystoreEvents, networkEvents, wakeEventsFor, type FrameBackend, type FrameEntry } from "../src/frames";
import { NATIVE_FRAME_CALLS, nativeBackend } from "../src/nativeWindow";
import nativeJson from "../../capabilities/native.json?raw";
import { addRequest, allowReady, dropRequest, grantLabel, originTitle, originWarnings } from "../src/netOrigin";

const winA = { name: "a" };
const winB = { name: "b" };
const frames: FrameEntry[] = [
  { id: "blog", origin: "http://127.0.0.1:1", window: winA },
  { id: "notes", origin: "http://127.0.0.1:2", window: winB },
  { id: "gone", origin: "http://127.0.0.1:3", window: null },
];
const stub = (extra: Partial<FrameBackend> = {}): FrameBackend => ({
  appStatus: async () => null,
  appHealth: async () => null,
  badge: async () => {},
  close: () => {},
  minimize: () => {},
  pickFolder: async () => null,
  pickFile: async () => null,
  openExternal: async () => {},
  loginOpen: async () => {},
  loginClose: async () => {},
  notify: async () => {},
  scanCode: async () => null,
  win: async () => null,
  ...extra,
});
const ev = (source: unknown, origin: string, data: unknown) => ({ source, origin, data });

describe("os_cap_call", () => {
  it("is a page command and reaches the host for the frame's own app", async () => {
    expect(FRAME_COMMANDS).toContain("os_cap_call");
    const seen: unknown[] = [];
    const be = stub({ cap: async (id, cmd, args) => (seen.push([id, cmd, args]), { value: 1 }) });
    const r = await answer(frames, ev(winA, "http://127.0.0.1:1", { bos: 1, id: "q1", cmd: "os_cap_call", args: { cmd: "keystore.value_get", args: { name: "server/token" } } }), be);
    expect(r?.message).toEqual({ bos: 1, id: "q1", ok: true, result: { value: 1 } });
    expect(seen).toEqual([["blog", "keystore.value_get", { name: "server/token" }]]);
  });
  it("never acts for another app, and needs a cmd", async () => {
    const be = stub({ cap: async () => "x" });
    const r = await answer(frames, ev(winA, "http://127.0.0.1:1", { bos: 1, id: "q2", cmd: "os_cap_call", args: { id: "notes", cmd: "net.origins" } }), be);
    expect(r?.message).toMatchObject({ ok: false });
    const r2 = await answer(frames, ev(winA, "http://127.0.0.1:1", { bos: 1, id: "q3", cmd: "os_cap_call", args: {} }), be);
    expect(r2?.message).toMatchObject({ ok: false, error: "os_cap_call needs a cmd [bad-args]" });
  });
  it("says so where the device has no OS capabilities", async () => {
    const r = await answer(frames, ev(winA, "http://127.0.0.1:1", { bos: 1, id: "q4", cmd: "os_cap_call", args: { cmd: "keystore.status" } }), stub());
    expect(r?.message).toMatchObject({ ok: false, error: expect.stringContaining("[unavailable]") });
  });
  it("is served in a native window for that window's app, and native.json grants its host command", async () => {
    expect(NATIVE_FRAME_CALLS).toContain("os_frame_cap");
    expect(nativeJson).toContain('"allow-os-frame-cap"');
    const seen: unknown[] = [];
    const be = nativeBackend({ app: "blog", wid: "w-blog-1", title: "", origin: "o", src: "o/x" }, async () => null, { frameCap: async (id: string, cmd: string) => (seen.push([id, cmd]), null) } as never);
    await be.cap!("notes", "net.origins", {});
    expect(seen).toEqual([["blog", "net.origins"]]);
  });
});

describe("page events", () => {
  it("os_schedule goes to the woken app's frames only", () => {
    const out = wakeEventsFor(frames, { id: "blog", name: "sync" });
    expect(out.map((r) => r.to)).toEqual([winA]);
    expect(out[0]!.message).toEqual({ bos: 1, event: "os_schedule", name: "sync" });
    expect(wakeEventsFor(frames, { id: "blog" })).toEqual([]);
    expect(wakeEventsFor(frames, { id: "gone", name: "x" })).toEqual([]);
  });
  it("os_network and os_keystore go to every frame with a window, public state only", () => {
    expect(networkEvents(frames).map((r) => [r.to, r.message])).toEqual([[winA, { bos: 1, event: "os_network", changed: true }], [winB, { bos: 1, event: "os_network", changed: true }]]);
    const ks = keystoreEvents(frames, { exists: true, unlocked: true, lockAfterMs: 5 });
    expect(ks.length).toBe(2);
    expect(ks[0]!.message).toEqual({ bos: 1, event: "os_keystore", exists: true, unlocked: true });
  });
});

describe("the origin prompt", () => {
  const req = { rid: "net-1", id: "blog", name: "Blog", origin: "https://cms.example", localNet: false, insecure: false };
  it("allows a public https origin at once and asks the person to accept a local or plain-http one", () => {
    expect(originTitle(req)).toBe("Blog wants to connect to a server");
    expect(originWarnings(req)).toEqual([]);
    expect(allowReady(req, false)).toBe(true);
    const local = { ...req, origin: "http://127.0.0.1:3000", localNet: true, insecure: true };
    expect(originWarnings(local)).toHaveLength(2);
    expect(allowReady(local, false)).toBe(false);
    expect(allowReady(local, true)).toBe(true);
    expect(grantLabel({ localNet: true, insecure: true })).toBe("local network, not encrypted");
    expect(grantLabel({ localNet: false, insecure: false })).toBe("encrypted");
  });
  it("queues each request once and drops it on its answer or timeout", () => {
    const q = addRequest(addRequest([], req), req);
    expect(q).toHaveLength(1);
    expect(dropRequest(addRequest(q, { ...req, rid: "net-2" }), "net-1").map((r) => r.rid)).toEqual(["net-2"]);
  });
});
