// SPDX-License-Identifier: MPL-2.0
// PHONE-ARMORY-2: on the phone the Armory app's page runs in a slot. Its os_armory_* calls must reach the host's os_frame_armory
// (the phone's host serves it since PHONE-ARMORY-1), and the Armory events must reach its slot. Before this, the phone's frame
// backend had no Armory calls: os_armory_catalog answered "the Armory calls are not available on this device yet" and the app
// showed "Offline".
import appFrames from "../src/AppFrames.tsx?raw";
import { describe, expect, it } from "vitest";
import { answer, armoryBackend, armoryEventsFor, slotReplies, type FrameBackend, type FrameEntry } from "../src/frames";
import { SlotWindows } from "../src/slots";

const slots = new SlotWindows();
const frames: FrameEntry[] = [
  { id: "armory", origin: "https://armory.bos.localhost", window: slots.token("armory") },
  { id: "files", origin: "https://files.bos.localhost", window: slots.token("files") },
];
const no = async () => {
  throw new Error("unused");
};
const base: FrameBackend = { appStatus: no, appHealth: no, badge: no, close: () => {}, minimize: () => {}, pickFolder: no, pickFile: no, openExternal: no, loginOpen: no, loginClose: no, notify: no, scanCode: no, win: no };
const request = (cmd: string, args: unknown = {}) => ({ source: slots.token("armory"), origin: "https://armory.bos.localhost", data: { bos: 1, id: "r1", cmd, args } });

describe("the Armory app on the phone", () => {
  it("its catalog call reaches the host's os_frame_armory from its slot", async () => {
    const calls: string[] = [];
    const os = { frameArmory: async (id: string, cmd: string) => (calls.push(`${id} ${cmd}`), { apps: [], fromCache: [], sourceErrors: [] }) };
    const r = await answer(frames, request("os_armory_catalog"), { ...base, armory: armoryBackend(os) });
    expect(r?.message).toEqual({ bos: 1, id: "r1", ok: true, result: { apps: [], fromCache: [], sourceErrors: [] } });
    expect(calls).toEqual(["armory os_armory_catalog"]);
    expect(slots.idOf(r!.to)).toBe("armory");
  });

  it("every Armory call it makes (list, install, update, trust, OS row) goes to the host", async () => {
    const calls: string[] = [];
    const be = { ...base, armory: armoryBackend({ frameArmory: async (id, cmd, args) => (calls.push(`${id} ${cmd} ${JSON.stringify(args)}`), null) }) };
    for (const [cmd, args] of [["os_armory_list", {}], ["os_armory_install", { app: "files" }], ["os_armory_update", { app: "files", now: false }], ["os_armory_update_local", { app: "files", source: "local:dev", fingerprint: "ab" }], ["os_armory_local_repos", {}], ["os_armory_os_state", {}], ["os_armory_os_check", {}]] as const) {
      const r = await answer(frames, request(cmd, args), be);
      expect(r?.message.ok, cmd).toBe(true);
    }
    expect(calls).toHaveLength(7);
    expect(calls.every((c) => c.startsWith("armory "))).toBe(true);
  });

  it("the shell gives the phone's frames the Armory calls (no phone-only refusal)", () => {
    expect(appFrames).toContain("armory: armoryBackend(os)");
    expect(appFrames).not.toMatch(/armory:\s*phone\s*\|\|/);
  });

  it("a host without os_frame_armory still says so plainly", async () => {
    const r = await answer(frames, request("os_armory_catalog"), { ...base, armory: armoryBackend({}) });
    expect(r?.message).toMatchObject({ ok: false, error: "the Armory calls are not available on this device yet" });
  });

  it("the Armory events reach the slot of an app whose Armory call was answered, and no other", () => {
    const rs = armoryEventsFor(frames, new Set(["armory"]), "os_armory_changed", { id: "files" });
    expect(slotReplies(frames, rs)).toEqual([{ id: "armory", message: { id: "files", bos: 1, event: "os_armory_changed" } }]);
    expect(slotReplies(frames, [{ to: { slot: "gone" }, message: {} }])).toEqual([]);
  });
});
