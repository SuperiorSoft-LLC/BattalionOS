// SPDX-License-Identifier: MPL-2.0
// BOS-ARMORY-APP-1: the Armory as an app. Its page's os_armory_* calls reach the host's os_frame_armory for the frame's own app
// only (the host checks armory.manage); the Armory events reach only the frames of apps whose Armory call was answered; the
// names match the host's armory_calls.rs; on the desktop "Open Armory" means the app that holds armory.manage.
import rs from "../../../battalion-host/src/shell/armory_calls.rs?raw";
import { describe, expect, it } from "vitest";
import { answer, ARMORY_COMMANDS, ARMORY_HOLDERS, armoryEventsFor, type FrameBackend, type FrameEntry } from "../src/frames";
import { nativeBackend } from "../src/nativeWindow";
import { managerOf, armoryTarget, homeIcons, ARMORY_ICON, initial, reduce } from "../src/store";
import type { InstalledApp } from "../src/os";

const winA = { name: "armory" };
const winB = { name: "files" };
const frames: FrameEntry[] = [
  { id: "armory", origin: "http://127.0.0.1:5001", window: winA },
  { id: "files", origin: "http://127.0.0.1:5002", window: winB },
];
const msg = (cmd: string, args?: unknown, id = "r1") => ({ bos: 1, id, cmd, args });
const from = (source: unknown, origin: string, data: unknown) => ({ source, origin, data });

function backend(holders: string[]) {
  const calls: string[] = [];
  const no = async () => { throw new Error("unused"); };
  const be: FrameBackend = {
    appStatus: no, appHealth: no, badge: no, close: () => {}, minimize: () => {}, pickFolder: no, pickFile: no, openExternal: no, loginOpen: no, loginClose: no, notify: no, scanCode: no, win: no,
    // What the host does: refuse an app that does not hold armory.manage.
    armory: async (id, cmd, args) => {
      calls.push(`${id} ${cmd} ${JSON.stringify(args)}`);
      if (!holders.includes(id)) throw new Error(`app '${id}' may not make Armory calls: only an app with the 'armory.manage' permission, signed by BattalionOS itself, may [permission]`);
      return cmd === "os_armory_list" ? [{ id: "files" }] : null;
    },
  };
  return { be, calls };
}

describe("the Armory app's calls", () => {
  it("are the host's armory_calls.rs COMMANDS, name for name", () => {
    const host = [...rs.matchAll(/pub const [A-Z_]+: &str = "(os_armory_[a-z_]+)";/g)].map((m) => m[1]).sort();
    expect([...ARMORY_COMMANDS].sort()).toEqual(host);
  });
  it("go to os_frame_armory for the frame's own app, with the page's args", async () => {
    ARMORY_HOLDERS.clear();
    const { be, calls } = backend(["armory"]);
    const r = await answer(frames, from(winA, "http://127.0.0.1:5001", msg("os_armory_list")), be);
    expect(r?.message).toEqual({ bos: 1, id: "r1", ok: true, result: [{ id: "files" }] });
    const r2 = await answer(frames, from(winA, "http://127.0.0.1:5001", msg("os_armory_install", { app: "files", channel: "stable" }, "r2")), be);
    expect(r2?.message).toMatchObject({ ok: true });
    expect(calls).toEqual(["armory os_armory_list {}", 'armory os_armory_install {"app":"files","channel":"stable"}']);
    expect(ARMORY_HOLDERS.has("armory")).toBe(true);
  });
  it("of another app are refused by the host, and that app never hears the Armory events", async () => {
    ARMORY_HOLDERS.clear();
    const { be } = backend(["armory"]);
    const r = await answer(frames, from(winB, "http://127.0.0.1:5002", msg("os_armory_remove", { app: "armory" })), be);
    expect(r?.message).toMatchObject({ ok: false, error: expect.stringContaining("armory.manage") });
    expect(ARMORY_HOLDERS.has("files")).toBe(false);
    // A page naming another app as `id` is refused before the host is asked (the target is `app`).
    const r2 = await answer(frames, from(winA, "http://127.0.0.1:5001", msg("os_armory_list", { id: "files" })), be);
    expect(r2?.message).toMatchObject({ ok: false, error: expect.stringContaining("may not act on app 'files'") });
  });
  it("are not available where the device has no Armory backend (the phone keeps its panel)", async () => {
    const { be } = backend(["armory"]);
    delete be.armory;
    const r = await answer(frames, from(winA, "http://127.0.0.1:5001", msg("os_armory_catalog")), be);
    expect(r?.message).toMatchObject({ ok: false, error: expect.stringContaining("not available") });
  });
  it("of a popped-out Armory speak for that window's app", async () => {
    const seen: string[] = [];
    const be = nativeBackend({ app: "armory", wid: "w-armory-1" } as never, async () => null, { frameArmory: async (id: string, cmd: string) => (seen.push(`${id} ${cmd}`), null) } as never);
    await be.armory!("ignored", "os_armory_os_state", {});
    expect(seen).toEqual(["armory os_armory_os_state"]);
  });
});

describe("the Armory events", () => {
  it("reach only the frames of the apps whose Armory call was answered", () => {
    const out = armoryEventsFor(frames, new Set(["armory"]), "os_armory_progress", { id: "files", op: "install", stage: "download", percent: 40 });
    expect(out).toEqual([{ to: winA, origin: "http://127.0.0.1:5001", message: { id: "files", op: "install", stage: "download", percent: 40, bos: 1, event: "os_armory_progress" } }]);
    expect(armoryEventsFor(frames, new Set(), "os_armory_changed", { id: "files", state: "running" })).toEqual([]);
    // A payload cannot overwrite the event's name or the bos mark.
    const [e] = armoryEventsFor(frames, new Set(["armory"]), "os_armory_os_update", { bos: 7, event: "spoof", current: "0.8.18" });
    expect(e!.message).toMatchObject({ bos: 1, event: "os_armory_os_update", current: "0.8.18" });
    expect(armoryEventsFor(frames, new Set(["armory"]), "os_armory_changed", "x")[0]!.message).toMatchObject({ value: "x" });
  });
});

describe("Open Armory on the desktop", () => {
  const app = (id: string, manager?: boolean): InstalledApp => ({ id, version: "1.0.0", state: "installed", channel: "stable", ...(manager ? { manager } : {}) });
  it("is the installed app that holds armory.manage, whatever its id", () => {
    expect(managerOf(initial)).toBeNull();
    expect(managerOf(reduce(initial, { type: "installed-loaded", apps: [app("files"), app("my-store", true)] }))).toBe("my-store");
    expect(managerOf(reduce(initial, { type: "installed-loaded", apps: [app("files"), app("armory")] }))).toBeNull();
  });
  it("closes the Armory's window when it removes itself (no empty frame left on the desktop)", () => {
    let m = reduce(initial, { type: "installed-loaded", apps: [app("armory", true), app("files")] });
    const win = { wid: "w-armory-1", app: "armory", title: "Armory", state: "normal", z: 1, kind: "float", main: true } as never;
    m = reduce(m, { type: "wins-loaded", id: "armory", wins: [win] });
    m = reduce(m, { type: "wins-loaded", id: "files", wins: [{ ...(win as object), wid: "w-files-1", app: "files" } as never] });
    m = reduce(m, { type: "installed-loaded", apps: [app("files")] });
    expect(Object.keys(m.wins ?? {})).toEqual(["files"]);
    expect(managerOf(m)).toBeNull();
  });
});

describe("Open Armory on the phone (PHONE-ARMORY-1)", () => {
  const app = (id: string, manager?: boolean): InstalledApp => ({ id, version: "1.0.0", state: "installed", channel: "stable", ...(manager ? { manager } : {}) });
  it("opens the Armory app once the OS has installed its carried copy, the built-in panel only without it", () => {
    expect(armoryTarget(true, "armory")).toBe("app");
    expect(armoryTarget(true, null)).toBe("panel");
    expect(armoryTarget(false, "armory")).toBe("app");
    expect(armoryTarget(false, null)).toBe("missing");
  });
  it("shows one Armory icon on the home screen: the app's when installed, else the built-in one", () => {
    const without = reduce(initial, { type: "installed-loaded", apps: [app("files")] });
    expect(homeIcons(without, true)).toEqual([ARMORY_ICON, "files"]);
    const withApp = reduce(initial, { type: "installed-loaded", apps: [app("armory", true), app("files")] });
    expect(homeIcons(withApp, true)).not.toContain(ARMORY_ICON);
    expect(homeIcons(withApp, true)).toContain("armory");
    expect(homeIcons(withApp, false)).toEqual(homeIcons(withApp, true));
    expect(homeIcons(without, false)).not.toContain(ARMORY_ICON);
  });
});
