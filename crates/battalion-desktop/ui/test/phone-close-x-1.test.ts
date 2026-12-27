// SPDX-License-Identifier: MPL-2.0
// PHONE-CLOSE-X-1: the phone shell's own X is Exit, like swipe-close and the desktop's Exit: the view closes (its slot ends), the
// app is stopped (os_stop_app) and it leaves the taskbar. Before, a `!phone` guard skipped the stop, so the worker kept running.
import { describe, expect, it, vi } from "vitest";
import { exitApp, type ExitDeps } from "../src/exit";
import type { InstalledApp } from "../src/os";
import { barItems, initial, reduce, type Model } from "../src/store";
import src from "../src/App.tsx?raw";

const app = (id: string, state = "running"): InstalledApp => ({ id, name: id, version: "1.0.0", state }) as unknown as InstalledApp;
const withApp = (): Model => reduce(reduce(initial, { type: "installed-loaded", apps: [app("a")] }), { type: "view-open", id: "a" });

/** The shell's Exit against a model, with a host whose `os_stop_app` leaves the app stopped. */
function shell(hasMain: boolean) {
  let m = withApp();
  const stop = vi.fn(async (_id: string) => ({ id: "a", state: "stopped" }));
  const failed = vi.fn();
  const d: ExitDeps = {
    closeMain: () => hasMain,
    closeView: (id) => { m = reduce(m, { type: "view-close", id }); },
    stop,
    stopped: () => { m = reduce(m, { type: "installed-loaded", apps: [app("a", "stopped")] }); },
    failed,
  };
  return { d, stop, failed, model: () => m };
}
const settle = () => new Promise((r) => setTimeout(r, 0));

describe("X on the phone (no main window) is Exit", () => {
  it("closes the view, stops the app's worker and drops it from the taskbar", async () => {
    const s = shell(false);
    exitApp("a", s.d);
    expect(s.model().views).toEqual([]);
    expect(s.stop).toHaveBeenCalledWith("a");
    await settle();
    expect(s.failed).not.toHaveBeenCalled();
    expect(barItems(s.model()).some((t) => t.id === "a")).toBe(false);
  });

  it("a failed stop is told, and the view is closed regardless", async () => {
    const s = shell(false);
    s.d.stop = vi.fn(async () => { throw new Error("no"); });
    exitApp("a", s.d);
    await settle();
    expect(s.model().views).toEqual([]);
    expect(s.failed).toHaveBeenCalledWith("a", expect.any(Error));
  });
});

describe("X with a main window (the desktop's window manager)", () => {
  it("closes the main window and leaves the stop to the host (no second os_stop_app)", () => {
    const s = shell(true);
    exitApp("a", s.d);
    expect(s.model().views).toEqual([]);
    expect(s.stop).not.toHaveBeenCalled();
  });
});

describe("the shell wires its X, End and swipe-close to the one Exit", () => {
  it("has no phone exception in front of the stop", () => {
    expect(src).not.toMatch(/!phone\)\s*void os\.stopApp/);
    expect(src).toContain('from "./exit"');
  });
});
