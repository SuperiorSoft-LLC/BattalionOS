// SPDX-License-Identifier: MPL-2.0
// WINDOW-FITS-1 (ticket ba1bfa5d): a float larger than the desk opens whole inside it, its bar in reach; the same when the desk
// shrinks, a banner takes height, or the place was saved on a bigger screen. The Rust twin of fitBox is geometry.rs fit_box.
import { describe, expect, it } from "vitest";
import { GRAB_PX, dragBox, fitBox, type Box } from "../kit/lib/geometry";
import { contentMin, floatBox, placedBounds } from "../src/floats";
import { LocalWindowManager } from "../kit/lib/windows/local-backend";
import type { Win } from "../src/store";

const win = (bounds: Box, more: Partial<Win> = {}): Win => ({ wid: "w-a-1", app: "a", title: "A", state: "normal", z: 1, kind: "float", bounds, ...more }) as Win;
const CALENDAR = win({ x: 40, y: 40, w: 1180, h: 820 }, { minSize: { w: 600, h: 400 } });
const WRITER = win({ x: 40, y: 40, w: 1100, h: 760 }, { minSize: { w: 600, h: 400 } });
const inside = (b: Box, s: { w: number; h: number }) => b.x >= 0 && b.y >= 0 && b.x + b.w <= s.w && b.y + b.h <= s.h;

describe("a window larger than the desk (WINDOW-FITS-1)", () => {
  it("opens whole inside the desk, on each screen", () => {
    for (const s of [{ w: 1200, h: 716 }, { w: 1024, h: 616 }, { w: 1920, h: 996 }]) {
      for (const w of [CALENDAR, WRITER]) expect(inside(floatBox(w, s), s), `${w.bounds!.w} on ${s.w}x${s.h}`).toBe(true);
    }
    expect(floatBox(CALENDAR, { w: 1200, h: 716 })).toEqual({ x: 20, y: 0, w: 1180, h: 716 });
    expect(floatBox(CALENDAR, { w: 1920, h: 996 }), "one that fits keeps its place and size").toEqual(CALENDAR.bounds);
  });

  it("fits again when the desk shrinks or a banner takes height, and gets its size back after", () => {
    expect(floatBox(WRITER, { w: 1200, h: 840 })).toEqual(WRITER.bounds);
    expect(floatBox(WRITER, { w: 1200, h: 632 })).toEqual({ x: 40, y: 0, w: 1100, h: 632 });
    expect(floatBox(WRITER, { w: 1200, h: 840 })).toEqual(WRITER.bounds);
  });

  it("a place saved on a bigger screen or a second monitor comes back whole", () => {
    const s = { w: 1200, h: 716 };
    expect(floatBox(win({ x: 3000, y: 1500, w: 700, h: 500 }), s)).toEqual({ x: 500, y: 216, w: 700, h: 500 });
    expect(fitBox({ x: 100, y: 900, w: 400, h: 300 }, { x: 1920, y: 0, w: 1280, h: 720 })).toEqual({ x: 1920, y: 420, w: 400, h: 300 }); // the nearest edge: only a box an app asks for docks right
  });

  it("restore after maximize or a snap fits", () => {
    const s = { w: 1024, h: 616 };
    expect(floatBox({ ...CALENDAR, state: "maximized" }, s)).toEqual({ x: 0, y: 0, ...s });
    expect(floatBox({ ...CALENDAR, state: "normal" }, s)).toEqual({ x: 0, y: 0, ...s });
  });

  it("is never under its minimum while the desk has the room", () => {
    expect(floatBox(win({ x: 0, y: 0, w: 330, h: 250 }, { minSize: { w: 600, h: 400 } }), { w: 1200, h: 716 })).toMatchObject({ w: 600, h: 400 });
    expect(contentMin(CALENDAR, { w: 1024, h: 616 })).toEqual({});
  });

  it("where the minimum does not fit, the window is the desk's size and its content keeps the minimum (it scrolls)", () => {
    const s = { w: 500, h: 300 }; // a paired computer's desktop in a small window
    expect(floatBox(CALENDAR, s)).toEqual({ x: 0, y: 0, ...s });
    expect(contentMin(CALENDAR, s)).toEqual({ minWidth: 600, minHeight: 364 });
    expect(contentMin(CALENDAR, { w: 500, h: 700 })).toEqual({ minWidth: 600 });
  });

  it("a window that cannot be resized scrolls too, and moving it keeps its size for the WM", () => {
    const fixed = win({ x: 40, y: 40, w: 900, h: 700 }, { resizable: false });
    const s = { w: 800, h: 600 };
    expect(contentMin(fixed, s)).toEqual({ minWidth: 900, minHeight: 664 });
    expect(placedBounds(fixed, { x: 5, y: 6, w: 800, h: 600 }, "")).toEqual({ x: 5, y: 6, w: 900, h: 700 });
    expect(placedBounds(WRITER, { x: 5, y: 6, w: 800, h: 600 }, "nw")).toEqual({ x: 5, y: 6, w: 800, h: 600 });
  });

  it("a window the person parked past the edge stays there until the desk gets smaller on that side", () => {
    const work = { w: 1200, h: 716 }, box = { x: 900, y: 100, w: 600, h: 400 };
    const w = win(box);
    expect(floatBox(w, work, { box, told: box, work })).toEqual(box);
    expect(floatBox(w, { w: 1200, h: 450 }, { box, told: box, work }), "a banner: the height only").toEqual({ x: 900, y: 50, w: 600, h: 400 });
    expect(floatBox(w, { w: 1000, h: 716 }, { box, told: box, work })).toEqual({ x: 400, y: 100, w: 600, h: 400 });
    expect(floatBox(win({ ...box, x: 950 }), work, { box, told: box, work }), "moved by another screen since").toEqual({ x: 600, y: 100, w: 600, h: 400 });
    expect(floatBox(w, work), "opened again").toEqual({ x: 600, y: 100, w: 600, h: 400 });
  });
});

describe("only what the person chose is saved (WINDOW-FITS-2)", () => {
  const small = { w: 1024, h: 616 }, big = { w: 1920, h: 996 };
  it("a move on a small desk saves the place and the window's own size, a resize only the sides it pulled", () => {
    const shown = floatBox(WRITER, small);
    expect(shown).toEqual({ x: 0, y: 0, ...small });
    expect(placedBounds(WRITER, { ...shown, x: 60, y: 50 }, "")).toEqual({ x: 60, y: 50, w: 1100, h: 760 });
    expect(placedBounds(WRITER, { ...shown, w: 800 }, "e")).toEqual({ x: 40, y: 40, w: 800, h: 760 });
    expect(placedBounds(WRITER, { x: 200, y: 100, w: 824, h: 516 }, "nw")).toEqual({ x: 200, y: 100, w: 824, h: 516 });
  });

  it("a window moved on a small desk has its size back, at that place, when the desk grows", () => {
    const box = { x: 60, y: 50, ...small }, told = placedBounds(WRITER, box, ""), w = win(told, { minSize: WRITER.minSize });
    const placed = { box, told, work: small };
    expect(floatBox(w, small, placed), "it stays where it was put").toEqual(box);
    expect(floatBox(w, big, placed)).toEqual({ x: 60, y: 50, w: 1100, h: 760 });
    expect(floatBox(w, big), "opened again there").toEqual({ x: 60, y: 50, w: 1100, h: 760 });
  });

  it("dragged past the left edge it follows the pointer, never jumps right, and opens again whole at the left", () => {
    const at = (dx: number) => dragBox({ x: 40, y: 40, w: 700, h: 500 }, dx, 0, big).x;
    expect([-39, -41, -300, -5000].map(at)).toEqual([1, -1, -260, GRAB_PX - 700]);
    expect(floatBox(win({ x: -260, y: 40, w: 700, h: 500 }), big)).toEqual({ x: 0, y: 40, w: 700, h: 500 });
  });

  it("the kit's in-page windows: the same two rules", async () => {
    const data = new Map<string, string>();
    const storage = { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => void data.set(k, v) };
    const on = (surface: { w: number; h: number }) => new LocalWindowManager({ storage, surface: () => surface });
    type O = { wid: string; bounds: Box };
    const own = { x: 40, y: 40, w: 1100, h: 760 };
    const one = on({ w: 800, h: 600 }), o = (await one.call("os_win_open", { key: "k", bounds: own })) as O;
    expect(o.bounds).toMatchObject({ w: 800, h: 600 });
    await one.call("os_win_minimize", { wid: o.wid });
    await one.call("os_win_restore", { wid: o.wid });
    expect(((await on(big).call("os_win_open", { key: "k" })) as O).bounds).toEqual(own);
    await one.call("os_win_set", { wid: o.wid, bounds: { ...o.bounds, x: -200 } });
    expect(((await on(big).call("os_win_open", { key: "k" })) as O).bounds).toEqual({ ...own, x: -200 });
  });
});
