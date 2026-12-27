// SPDX-License-Identifier: MPL-2.0
// TASKBAR-RELOAD-1: a browser reloads an iframe whose node moves in the page, so a half-filled form is lost. Whatever changes a float's
// place in the z-order (a taskbar click, Start on an open app, restore, snap), its node stays where it is; only its z-index changes.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { FloatWindows } from "../src/FloatWindows";
import type { InstalledApp, Os } from "../src/os";
import { initial, reduce, type Model, type Win } from "../src/store";

const win = (id: string, z: number, more: Partial<Win> = {}): Win => ({ wid: `w-${id}-1`, app: id, key: "bos:main", title: id, state: "normal", z, kind: "float", main: true, route: "/", bounds: { x: 40, y: 40, w: 480, h: 360 }, ...more }) as Win;
const load = (m: Model, w: Win): Model => reduce(m, { type: "wins-loaded", id: w.app, wins: [w] });
const apps = ["a", "b", "c"].map((id) => ({ id, name: id, version: "1.0.0", state: "running" }) as InstalledApp);
const os = { onWin: () => () => {}, appPage: () => new Promise(() => {}) } as unknown as Os;
/** The floats in the order of their nodes, each with its z-index. */
const nodes = (m: Model) =>
  [...renderToStaticMarkup(createElement(FloatWindows, { m, os, changed: () => {} })).matchAll(/<div[^>]*data-float="([^"]+)"[^>]*z-index:(\d+)/g)].map((x) => [x[1], Number(x[2])]);

describe("a window that comes to the front keeps its node (TASKBAR-RELOAD-1)", () => {
  const start = [win("b", 1), win("a", 2), win("c", 3)].reduce(load, reduce(reduce(initial, { type: "wm", on: true }), { type: "installed-loaded", apps }));
  const before = nodes(start);
  const order = before.map(([wid]) => wid);

  it.each([
    ["raised from the taskbar or Start", [win("b", 4)]],
    ["minimized, then brought back", [win("b", 1, { state: "minimized" }), win("b", 4)]],
    ["snapped", [win("b", 4, { state: { snap: "left" } })]],
    ["maximized", [win("b", 4, { state: "maximized" })]],
  ])("%s", (_what, steps) => {
    let m = start;
    for (const w of steps) {
      m = load(m, w);
      expect(nodes(m).map(([wid]) => wid)).toEqual(order);
    }
    expect(new Map(nodes(m) as [string, number][]).get("w-b-1")).toBe(4);
  });
});
