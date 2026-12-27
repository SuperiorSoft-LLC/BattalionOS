// SPDX-License-Identifier: MPL-2.0
// OS-WINMODE-1 (docs/apps/windows.md): the shell draws each presentation (box, blocking, chrome), the person switches from the
// window's menu, Esc/Back closes a modal or sheet, Tab is trapped in it, arrows move focus by direction.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { PresentationMenu, PresentedWindow, presentedKey } from "../src/PresentedWindow";
import { chromeOf, menuOf, OVERLAY_GAP, OVERLAY_LIFT, parentOf, presentBox, presentationOf, zOf } from "../src/presentation";
import type { Win } from "../src/store";

const work = { x: 0, y: 0, w: 1000, h: 800 };
const win = (o: Partial<Win> = {}): Win => ({ wid: "w-lab-1", app: "window-lab", title: "Lab", state: "normal", kind: "float", z: 3, bounds: { x: 50, y: 60, w: 400, h: 300 }, ...o });

describe("OS-WINMODE-1 presentation boxes", () => {
  it("a window without a presentation is drawn as today (its float box)", () => {
    expect(presentationOf(win())).toBe("window");
    expect(presentationOf(win({ presentation: "popup" }))).toBe("window");
    expect(presentBox(win(), work)).toEqual({ x: 50, y: 60, w: 400, h: 300 });
  });

  it("modal: centered on its parent, or on the work area; never larger than 90% of it", () => {
    expect(presentBox(win({ presentation: "modal" }), work)).toEqual({ x: 300, y: 250, w: 400, h: 300 });
    expect(presentBox(win({ presentation: "modal" }), work, { x: 100, y: 100, w: 600, h: 400 })).toEqual({ x: 200, y: 150, w: 400, h: 300 });
    const big = presentBox(win({ presentation: "modal", bounds: { x: 0, y: 0, w: 5000, h: 5000 } }), work);
    expect([big.w, big.h]).toEqual([900, 720]);
  });

  it("sheet: on its edge, full width or height", () => {
    expect(presentBox(win({ presentation: "sheet" }), work)).toEqual({ x: 0, y: 500, w: 1000, h: 300 });
    expect(presentBox(win({ presentation: "sheet", edge: "top" }), work)).toEqual({ x: 0, y: 0, w: 1000, h: 300 });
    expect(presentBox(win({ presentation: "sheet", edge: "left" }), work)).toEqual({ x: 0, y: 0, w: 400, h: 800 });
    expect(presentBox(win({ presentation: "sheet", edge: "right" }), work)).toEqual({ x: 600, y: 0, w: 400, h: 800 });
  });

  it("fullscreen takes the work area; overlay sits in the corner and above everything", () => {
    expect(presentBox(win({ presentation: "fullscreen" }), work)).toEqual(work);
    expect(presentBox(win({ presentation: "overlay" }), work)).toEqual({ x: 1000 - 400 - OVERLAY_GAP, y: 800 - 300 - OVERLAY_GAP, w: 400, h: 300 });
    expect(zOf(win({ presentation: "overlay" }))).toBe(3 + OVERLAY_LIFT);
    expect(zOf(win({ presentation: "modal" }))).toBe(3);
  });

  it("chrome: a window moves and resizes; the others are placed by the OS; fullscreen has no bar", () => {
    expect(chromeOf("window")).toMatchObject({ bar: true, move: true, resize: true });
    expect(chromeOf("modal")).toMatchObject({ bar: true, move: false, resize: false, minimize: false });
    expect(chromeOf("fullscreen").bar).toBe(false);
  });

  it("a modal blocks its open parent; without one (or a gone one) the desktop", () => {
    const parent = win({ wid: "w-lab-1" });
    const modal = win({ wid: "w-lab-2", presentation: "modal", parent: "w-lab-1" });
    expect(parentOf(modal, [parent, modal])?.wid).toBe("w-lab-1");
    expect(parentOf(modal, [modal])).toBeNull();
    expect(parentOf(win({ presentation: "overlay", parent: "w-lab-1" }), [parent])).toBeNull();
  });

  it("the menu lists what the WM allows here, and only with two or more", () => {
    expect(menuOf(win({ presentations: ["window", "modal", "bogus"] }))).toEqual(["window", "modal"]);
    expect(renderToStaticMarkup(createElement(PresentationMenu, { w: win({ presentations: ["window"] }), onPresent: () => {} }))).toBe("");
    expect(renderToStaticMarkup(createElement(PresentationMenu, { w: win({ presentations: ["window", "sheet"] }), onPresent: () => {} }))).toContain('data-win-btn="presentation"');
  });
});

describe("OS-WINMODE-1 keys: Esc/Back, focus trap, D-pad", () => {
  const parts = [0, 1, 2].map((i) => ({ getBoundingClientRect: () => ({ left: i * 50, top: 0, width: 40, height: 30 }) }) as unknown as HTMLElement);
  const run = (p: Parameters<typeof presentedKey>[0], key: string, at: number, shiftKey = false) => {
    const log: string[] = [];
    const handled = presentedKey(p, { key, shiftKey }, parts, at, { close: () => log.push("close"), focus: (i) => log.push(`focus ${i}`) });
    return { handled, log };
  };

  it("Esc, GoBack and BrowserBack close a modal or sheet, and nothing else", () => {
    for (const key of ["Escape", "GoBack", "BrowserBack"]) {
      expect(run("modal", key, 0)).toEqual({ handled: true, log: ["close"] });
      expect(run("sheet", key, 0)).toEqual({ handled: true, log: ["close"] });
    }
    for (const p of ["window", "fullscreen", "overlay"] as const) expect(run(p, "Escape", 0)).toEqual({ handled: false, log: [] });
  });

  it("Tab and Shift+Tab wrap inside a modal or sheet (the trap); a window leaves Tab to the browser", () => {
    expect(run("modal", "Tab", 2).log).toEqual(["focus 0"]);
    expect(run("sheet", "Tab", 0, true).log).toEqual(["focus 2"]);
    expect(run("window", "Tab", 2).handled).toBe(false);
  });

  it("arrows move focus by direction in every presentation", () => {
    expect(run("fullscreen", "ArrowRight", 0).log).toEqual(["focus 1"]);
    expect(run("modal", "ArrowLeft", 2).log).toEqual(["focus 1"]);
    expect(run("modal", "ArrowRight", 2).handled).toBe(false);
  });
});

describe("OS-WINMODE-1 PresentedWindow renders", () => {
  const html = (o: Partial<Win>, parentBox: { x: number; y: number; w: number; h: number } | null = null) =>
    renderToStaticMarkup(
      createElement(PresentedWindow, { w: win(o), box: presentBox(win(o), work, parentBox), parentBox, active: true, onClose: () => {}, onPresent: () => {}, onFocus: () => {} }, createElement("p", null, "body")),
    );

  it("a modal: a dialog with a backdrop over its parent's box, a bar with close only", () => {
    const h = html({ presentation: "modal", parent: "w-lab-0" }, { x: 10, y: 20, w: 600, h: 400 });
    expect(h).toContain('role="dialog"');
    expect(h).toContain('aria-modal="true"');
    expect(h).toContain('data-backdrop="w-lab-1"');
    expect(h).toContain("left:10px;top:20px;width:600px;height:400px");
    expect(h).toContain("<p>body</p>");
    expect(h).toContain('data-win-btn="close"');
    expect(h).not.toContain('data-win-btn="minimize"');
    expect(h).not.toContain('data-win-btn="maximize"');
  });

  it("an overlay blocks nothing and is not modal; fullscreen has the corner bar", () => {
    const o = html({ presentation: "overlay" });
    expect(o).not.toContain("data-backdrop");
    expect(o).not.toContain("aria-modal");
    const f = html({ presentation: "fullscreen", presentations: ["window", "fullscreen"] });
    expect(f).toContain("data-fullscreen-bar");
    expect(f).toContain('data-win-btn="presentation"');
    expect(f).toContain('data-win-btn="close"');
  });

  it("a sheet slides in from its edge", () => {
    expect(html({ presentation: "sheet", edge: "left" })).toContain("slide-in-from-left");
  });
});
