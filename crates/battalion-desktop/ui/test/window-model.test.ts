// SPDX-License-Identifier: MPL-2.0
// WINDOW-MODEL-1 (owner 11-29): one window model. An app's main window is a row of the WM like any float or native window: the
// views follow it, every window kind has a taskbar entry, minimize/restore go through the WM for main windows and floats alike,
// fill and windowed main windows draw from the same record, and the chrome shows only the controls the window asks for.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { WindowFrame } from "../kit/blocks/window-frame";
import { FloatWindows } from "../src/FloatWindows";
import type { InstalledApp, Os } from "../src/os";
import { barItems, initial, mainOf, reduce, type Model, type Win } from "../src/store";
import { barClick } from "../src/Taskbar";

const app = (id: string, state = "running"): InstalledApp => ({ id, name: id, version: "1.0.0", state }) as InstalledApp;
const OFF = { minimize: false, maximize: false, close: false, popOut: false };
const ON = { minimize: true, maximize: true, close: true, popOut: true };
const main = (id: string, more: Partial<Win> = {}): Win => ({ wid: `w-${id}-1`, app: id, key: "bos:main", title: id, state: "normal", z: 1, kind: "fill", main: true, chrome: OFF, route: "/ui/index.html", bounds: { x: 40, y: 40, w: 480, h: 360 }, ...more });
const child = (id: string, n: number, more: Partial<Win> = {}): Win => ({ wid: `w-${id}-${n}`, app: id, key: `k${n}`, title: `${id} ${n}`, state: "normal", z: n, kind: "float", chrome: ON, route: "/x", bounds: { x: 300, y: 100, w: 400, h: 300 }, ...more });

/** A desktop model (the WM is the source) with `apps` installed and these windows. */
const desk = (apps: InstalledApp[], wins: Record<string, Win[]>): Model => {
  let m = reduce(reduce(initial, { type: "wm", on: true }), { type: "installed-loaded", apps });
  for (const [id, ws] of Object.entries(wins)) m = reduce(m, { type: "wins-loaded", id, wins: ws });
  return m;
};

describe("the main window is a window (WINDOW-MODEL-1)", () => {
  it("views and the active view follow the WM's main windows", () => {
    let m = desk([app("a"), app("b")], { a: [main("a")] });
    expect([m.views, m.active]).toEqual([["a"], "a"]);
    // A second fill app on top is the active one; minimizing it shows the one below (as a window system does).
    m = reduce(m, { type: "wins-loaded", id: "b", wins: [main("b", { z: 5 })] });
    expect([m.views, m.active]).toEqual([["a", "b"], "b"]);
    m = reduce(m, { type: "wins-loaded", id: "b", wins: [main("b", { z: 5, state: "minimized" })] });
    expect([m.views, m.active]).toEqual([["a", "b"], "a"]);
    // Closing a main window closes its view.
    m = reduce(m, { type: "win-closed", id: "a", wid: "w-a-1" });
    expect([m.views, m.active]).toEqual([["b"], null]);
  });

  it("a windowed main window is a view but never the fill area's active one; a native main window is no view", () => {
    const m = desk([app("files")], { files: [main("files", { kind: "float", chrome: ON })] });
    expect([m.views, m.active, mainOf(m, "files")?.kind]).toEqual([["files"], null, "float"]);
    const n = desk([app("x")], { x: [main("x", { kind: "native" })] });
    expect(n.views).toEqual([]);
  });

  it("a phone keeps its slot views (no window manager there)", () => {
    let m = reduce(initial, { type: "installed-loaded", apps: [app("a")] });
    m = reduce(m, { type: "view-open", id: "a" });
    m = reduce(m, { type: "wins-loaded", id: "a", wins: [] });
    expect([m.views, m.active]).toEqual([["a"], "a"]);
  });
});

describe("a taskbar entry for every window kind", () => {
  it("fill main, windowed main, a float and a native window each have an entry", () => {
    const m = desk([app("a"), app("files"), app("n", "stopped")], {
      a: [main("a"), child("a", 2)],
      files: [main("files", { kind: "float", chrome: ON, z: 3 })],
      // The owner's report: a popped-out window of an app whose process is stopped had no entry at all.
      n: [child("n", 4, { kind: "native" })],
    });
    const keys = barItems(m).map((t) => t.key);
    expect(keys).toEqual(["a", "a/w-a-2", "files", "n"]);
    const items = barItems(m);
    expect(items.find((t) => t.key === "a")!.main).toEqual({ wid: "w-a-1", minimized: false, kind: "fill" });
    expect(items.find((t) => t.key === "files")!.main?.kind).toBe("float");
    expect(items.find((t) => t.key === "n")!.windows.map((w) => w.wid)).toEqual(["w-n-4"]);
  });

  it("the app's button is its main window: active while it shows, not while minimized", () => {
    const up = desk([app("a")], { a: [main("a")] });
    expect(barItems(up)[0]!.active).toBe(true);
    const down = desk([app("a")], { a: [main("a", { state: "minimized" })] });
    expect([barItems(down)[0]!.active, barItems(down)[0]!.main?.minimized]).toEqual([false, true]);
    // The windowed main window on top of the window layer is the active one.
    const w = desk([app("files")], { files: [main("files", { kind: "float", chrome: ON })] });
    expect(barItems(w)[0]!.active).toBe(true);
  });

  it("a window that asks for no taskbar entry gets none", () => {
    const m = desk([app("a", "stopped")], { a: [main("a", { taskbar: false }), child("a", 2, { taskbar: false })] });
    expect(barItems(m)).toEqual([]);
  });

  it("minimize and restore of a float go through the WM from its own entry (MIN-FLOAT-1 kept)", () => {
    const shown = desk([app("a")], { a: [main("a"), child("a", 2, { z: 9 })] });
    const f = barItems(shown).find((t) => t.float)!;
    expect(barClick(f)).toEqual({ task: false, win: { wid: "w-a-2", op: "minimize" } });
    const hidden = desk([app("a")], { a: [main("a"), child("a", 2, { z: 9, state: "minimized" })] });
    expect(barClick(barItems(hidden).find((t) => t.float)!)).toEqual({ task: false, win: { wid: "w-a-2", op: "focus" } });
  });
});

describe("fill vs windowed drawing and the chrome", () => {
  const os = { onWin: () => () => {}, appPage: () => new Promise(() => {}) } as unknown as Os;
  const layer = (m: Model) => renderToStaticMarkup(createElement(FloatWindows, { m, os, changed: () => {} }));

  it("a windowed main window is drawn by the float layer with a slot for its app's frame; a fill one is not", () => {
    const w = layer(desk([app("files")], { files: [main("files", { kind: "float", chrome: { ...ON, maximize: false } })] }));
    expect(w).toContain('data-float="w-files-1"');
    expect(w).toContain('data-main-slot="w-files-1"');
    expect(w).toContain('data-win-btn="minimize"');
    expect(w).not.toContain('data-win-btn="maximize"');
    const f = layer(desk([app("a")], { a: [main("a")] }));
    expect(f).not.toContain("data-float=");
  });

  it("the chrome hides the controls a window turns off, and a window that does not resize has no resize strips", () => {
    const none = renderToStaticMarkup(createElement(WindowFrame, { title: "T", controls: { minimize: false, maximize: false, close: false }, resizable: false }));
    expect(none).not.toContain("data-win-btn=");
    expect(none).not.toContain("data-win-resize=");
    const all = renderToStaticMarkup(createElement(WindowFrame, { title: "T" }));
    for (const b of ["minimize", "maximize", "close"]) expect(all).toContain(`data-win-btn="${b}"`);
    expect(all).toContain("data-win-resize=");
  });
});
