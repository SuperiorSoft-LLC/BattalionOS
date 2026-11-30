// SPDX-License-Identifier: MPL-2.0
// MIN-FLOAT-1 (owner 11-28): a minimized float is gone from the desktop and is its own taskbar entry, marked minimized; a click on the
// entry restores it on top (focus) without touching its app's view; minimizing or restoring the app keeps a minimized float hidden;
// and the shell's minimized follows the WM's window list.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { FloatWindows } from "../src/FloatWindows";
import type { InstalledApp, Os } from "../src/os";
import { barItems, initial, reduce, type Model, type Win } from "../src/store";
import { barClick, Taskbar } from "../src/Taskbar";

const app = (id: string): InstalledApp => ({ id, name: id, version: "1.0.0", state: "running" }) as InstalledApp;
const float = (wid: string, more: Partial<Win> = {}): Win => ({ wid, app: "a", title: `Chat ${wid}`, state: "normal", z: 1, kind: "float", route: "/?popout=s1", bounds: { x: 420, y: 120, w: 420, h: 320 }, ...more });
const inline = (wid: string, more: Partial<Win> = {}): Win => ({ wid, app: "a", title: `Inline ${wid}`, state: "normal", z: 0, kind: "inline", ...more });
const model = (wins: Win[], open = true): Model => {
  let m = reduce(initial, { type: "installed-loaded", apps: [app("a")] });
  if (open) m = reduce(m, { type: "view-open", id: "a" });
  return reduce(m, { type: "wins-loaded", id: "a", wins });
};
const bar = (m: Model) => renderToStaticMarkup(createElement(Taskbar, { items: barItems(m), installedIds: ["a"], label: (id: string) => id, icon: () => null, onOpen: () => {}, onTask: () => {}, onArmory: () => {}, onExit: () => {}, start: false, onStart: () => {} }));
const layer = (m: Model) => renderToStaticMarkup(createElement(FloatWindows, { m, os: { onWin: () => () => {}, appPage: () => new Promise(() => {}) } as unknown as Os, changed: () => {} }));

describe("minimize a float (MIN-FLOAT-1)", () => {
  it("a float has its own taskbar entry, never folded into its app's button", () => {
    const items = barItems(model([inline("w-a-1"), float("w-a-2")]));
    expect(items.map((t) => [t.key, t.float ?? false])).toEqual([["a", false], ["a/w-a-2", true]]);
    expect(items[0]!.windows.map((w) => w.wid)).toEqual(["w-a-1"]);
  });

  it("minimized: not drawn on the desktop layer, and the taskbar entry says minimized", () => {
    const m = model([float("w-a-2", { state: "minimized" })]);
    const h = layer(m);
    expect(h).toMatch(/data-float="w-a-2"[^>]*class="[^"]*\bhidden\b/);
    const t = bar(m);
    expect(t).toContain('aria-label="Chat w-a-2 (minimized)"');
    expect(t).toContain('data-minimized="true"');
    expect(barItems(m).find((x) => x.float)!.active).toBe(false);
  });

  it("a click on a minimized float's entry restores it on top (focus) and leaves the app's view alone", () => {
    const entry = barItems(model([float("w-a-2", { state: "minimized" })])).find((t) => t.float)!;
    expect(barClick(entry)).toEqual({ task: false, win: { wid: "w-a-2", op: "focus" } });
  });

  it("a click on the entry of the float on top minimizes it; on one under another float it raises it", () => {
    const items = barItems(model([float("w-a-2", { z: 1 }), float("w-a-3", { z: 2 })]));
    const [under, top] = items.filter((t) => t.float);
    expect(barClick(top!)).toEqual({ task: false, win: { wid: "w-a-3", op: "minimize" } });
    expect(barClick(under!)).toEqual({ task: false, win: { wid: "w-a-2", op: "focus" } });
  });

  it("minimizing or restoring the app (its button, its view) keeps a minimized float hidden", () => {
    const wins = [float("w-a-2", { state: "minimized" })];
    for (const m of [model(wins, true), model(wins, false), reduce(model(wins, true), { type: "view-minimize", id: "a" })]) {
      const appButton = barItems(m).find((t) => t.key === "a")!;
      expect(barClick(appButton)).toEqual({ task: true, win: null });
      expect(layer(m)).toMatch(/data-float="w-a-2"[^>]*class="[^"]*\bhidden\b/);
    }
  });

  it("the shell's minimized is the WM's: a restored list draws the float and the entry is no longer minimized", () => {
    let m = model([float("w-a-2", { state: "minimized" })]);
    m = reduce(m, { type: "wins-loaded", id: "a", wins: [float("w-a-2", { state: "normal", z: 3 })] });
    expect(layer(m)).not.toMatch(/data-float="w-a-2"[^>]*class="[^"]*\bhidden\b/);
    const entry = barItems(m).find((t) => t.float)!;
    expect([entry.windows[0]!.minimized, entry.active]).toEqual([false, true]);
  });
});
