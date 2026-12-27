// SPDX-License-Identifier: MPL-2.0
// OS-WINMODE-1: the focus rules every presentation uses (D-pad direction, focus trap, Back) and bos.windows.present.
import { describe, expect, it } from "vitest";
import { backCloses, blocks, createBos, installDpad, keyOf, spatialNext, takesFocus, trapIndex, type Box } from "../src/index";

// A 3 x 2 grid of buttons: 0 1 2 / 3 4 5.
const grid: Box[] = [0, 1, 2, 3, 4, 5].map((i) => ({ x: (i % 3) * 100, y: Math.floor(i / 3) * 60, w: 80, h: 40 }));

describe("OS-WINMODE-1 focus", () => {
  it("moves by direction to the nearest box that way, and nowhere past the edge", () => {
    expect(spatialNext(grid, 0, "right")).toBe(1);
    expect(spatialNext(grid, 1, "down")).toBe(4);
    expect(spatialNext(grid, 4, "left")).toBe(3);
    expect(spatialNext(grid, 5, "up")).toBe(2);
    expect(spatialNext(grid, 2, "right")).toBeNull();
    expect(spatialNext(grid, 0, "up")).toBeNull();
    expect(spatialNext(grid, null, "down")).toBe(0);
    expect(spatialNext([], 0, "down")).toBeNull();
  });

  it("prefers the box straight ahead over a nearer one off to the side", () => {
    const boxes: Box[] = [{ x: 0, y: 0, w: 10, h: 10 }, { x: 60, y: 300, w: 10, h: 10 }, { x: 0, y: 400, w: 10, h: 10 }];
    expect(spatialNext(boxes, 0, "down")).toBe(2);
  });

  it("traps Tab inside the window: it wraps both ways", () => {
    expect(trapIndex(3, 2, false)).toBe(0);
    expect(trapIndex(3, 0, true)).toBe(2);
    expect(trapIndex(3, null, false)).toBe(0);
    expect(trapIndex(3, null, true)).toBe(2);
    expect(trapIndex(0, null, false)).toBeNull();
  });

  it("maps keys, and Back closes only a modal or a sheet", () => {
    expect(["Escape", "GoBack", "BrowserBack"].map((key) => keyOf({ key }))).toEqual(["back", "back", "back"]);
    expect(keyOf({ key: "Tab", shiftKey: true })).toBe("shift-tab");
    expect(keyOf({ key: "a" })).toBeNull();
    expect((["window", "modal", "sheet", "fullscreen", "overlay"] as const).map(backCloses)).toEqual([false, true, true, false, false]);
    expect(blocks("modal") && blocks("sheet") && !blocks("overlay")).toBe(true);
    expect(takesFocus("fullscreen") && !takesFocus("overlay") && !takesFocus("window")).toBe(true);
  });

  it("installDpad: arrows move focus, an unhandled Back calls onBack, a handled one does not, Tab is trapped on request", () => {
    let focused = -1;
    const els = grid.map((b, i) => ({ getBoundingClientRect: () => ({ left: b.x, top: b.y, width: b.w, height: b.h }), focus: () => void (focused = i) }));
    let fn: ((e: KeyboardEvent) => void) | null = null;
    const doc = { get activeElement() { return focused < 0 ? null : els[focused]; } };
    const root = { querySelectorAll: () => els, addEventListener: (_: string, f: (e: KeyboardEvent) => void) => void (fn = f), removeEventListener: () => void (fn = null), ownerDocument: doc };
    let backs = 0;
    const off = installDpad(root, { onBack: () => void backs++, trap: true });
    const key = (k: string, extra: Partial<KeyboardEvent> = {}) => {
      let prevented = !!extra.defaultPrevented;
      fn!({ key: k, shiftKey: false, ...extra, get defaultPrevented() { return prevented; }, preventDefault: () => void (prevented = true) } as unknown as KeyboardEvent);
      return prevented;
    };
    key("ArrowDown");
    expect(focused).toBe(0);
    key("ArrowRight");
    key("ArrowDown");
    expect(focused).toBe(4);
    expect(key("Escape")).toBe(true);
    expect(backs).toBe(1);
    key("Escape", { defaultPrevented: true } as Partial<KeyboardEvent>);
    expect(backs).toBe(1);
    focused = 5;
    key("Tab");
    expect(focused).toBe(0);
    off();
    expect(fn).toBeNull();
  });

  it("bos.windows.present sends os_win_set with the presentation (and the edge only when given)", async () => {
    const sent: [string, Record<string, unknown>][] = [];
    const bos = createBos({ send: async (cmd, args) => { sent.push([cmd, args]); return null; }, listen: () => () => undefined }, "os");
    await bos.windows.present("w-lab-1", "modal");
    await bos.windows.present("w-lab-1", "sheet", { edge: "left" });
    expect(sent).toEqual([["os_win_set", { wid: "w-lab-1", presentation: "modal" }], ["os_win_set", { wid: "w-lab-1", presentation: "sheet", edge: "left" }]]);
  });
});
