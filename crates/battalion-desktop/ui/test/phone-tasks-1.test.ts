// SPDX-License-Identifier: MPL-2.0
// PHONE-TASKS-1: an app swiped away in Android's Recents is closed (it leaves the taskbar and is stopped); a plain switch keeps it.
import { describe, expect, it } from "vitest";
import { barItems, initial, reduce, type Model } from "../src/store";
import type { InstalledApp } from "../src/os";
import { parseSlotEvent, slotEndIsExit } from "../src/slots";

const app = (id: string, state = "running"): InstalledApp => ({ id, name: id, version: "1.0.0", state }) as unknown as InstalledApp;
const withApp = (): Model => reduce(reduce(initial, { type: "installed-loaded", apps: [app("a")] }), { type: "view-open", id: "a" });

describe("the host's slot end reasons", () => {
  it("reads a swipe-away (removed) end", () => {
    const ev = parseSlotEvent(JSON.stringify({ ev: "ended", id: "a", reason: "removed", text: "a was closed." }));
    expect(ev).toMatchObject({ ev: "ended", id: "a", reason: "removed" });
    expect(slotEndIsExit(ev!)).toBe(true);
  });
  it("an end by Android or a reuse is not a close", () => {
    expect(slotEndIsExit({ reason: "ended" })).toBe(false);
    expect(slotEndIsExit({ reason: "reused" })).toBe(false);
    expect(slotEndIsExit({})).toBe(false);
  });
});

describe("swipe-close on the phone (the shell's handling of each end)", () => {
  // What AppFrames + App do with an ended slot: exit (close + stop) for a swipe-away, view-ended otherwise.
  const onEnded = (m: Model, reason: string): Model => {
    if (!slotEndIsExit({ reason })) return reduce(m, { type: "view-ended", id: "a" });
    const closed = reduce(m, { type: "view-close", id: "a" });
    // The app is stopped (os_stop_app), so the host's list says stopped.
    return reduce(closed, { type: "installed-loaded", apps: [app("a", "stopped")] });
  };

  it("a swiped-away app leaves the taskbar and has no view", () => {
    const m = onEnded(withApp(), "removed");
    expect(m.views).toEqual([]);
    expect(m.active).toBeNull();
    expect(m.ended).toEqual([]);
    expect(barItems(m).some((t) => t.id === "a")).toBe(false);
  });
  it("an app Android ended stays on the taskbar as ended (AND-6 unchanged)", () => {
    const m = onEnded(withApp(), "ended");
    expect(barItems(m).find((t) => t.id === "a")).toMatchObject({ ended: true, running: false });
  });
  it("a plain switch away (back to Start / the desktop) keeps the app on the taskbar, running", () => {
    const m = reduce(withApp(), { type: "view-minimize", id: "a" });
    expect(m.views).toEqual(["a"]);
    expect(barItems(m).find((t) => t.id === "a")).toMatchObject({ running: true, ended: false, active: false });
  });
});
