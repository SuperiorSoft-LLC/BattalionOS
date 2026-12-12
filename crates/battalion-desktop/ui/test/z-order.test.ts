// SPDX-License-Identifier: MPL-2.0
// OS-WINDOWS-1 (owner 12-02): "The blog window and I assume all windows stay on top of the Infantry AI window no matter what. If I click on
// Infantry AI, it still hides behind other windows." A fill main window (Infantry AI) and the floats (Blog, a windowed app) share ONE
// z-order, the WM's `z`: the fill area is drawn at its main window's z in the same stacking context as every float, so whichever was
// raised last is in front, and the taskbar's "showing" button is the window really on top.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AppFrames } from "../src/AppFrames";
import { FloatWindows } from "../src/FloatWindows";
import type { InstalledApp, Os } from "../src/os";
import { barItems, initial, reduce, topDrawn, type Model, type Win } from "../src/store";
import { frameOwner, watchFrameFocus, type FrameFocusEnv } from "../src/frameFocus";

import appSrc from "../src/App.tsx?raw";

const app = (id: string): InstalledApp => ({ id, name: id, version: "1.0.0", state: "running" }) as InstalledApp;
const fill = (id: string, z: number, more: Partial<Win> = {}): Win => ({ wid: `w-${id}-1`, app: id, key: "bos:main", title: id, state: "normal", z, kind: "fill", main: true, route: "/ui/index.html", ...more });
const windowed = (id: string, z: number, more: Partial<Win> = {}): Win => ({ wid: `w-${id}-1`, app: id, key: "bos:main", title: id, state: "normal", z, kind: "float", main: true, route: "/ui/index.html", bounds: { x: 100, y: 80, w: 600, h: 400 }, ...more });

const desk = (wins: Record<string, Win[]>): Model => {
  let m = reduce(reduce(initial, { type: "wm", on: true }), { type: "installed-loaded", apps: Object.keys(wins).map(app) });
  for (const [id, ws] of Object.entries(wins)) m = reduce(m, { type: "wins-loaded", id, wins: ws });
  return m;
};
const os = { onWin: () => () => {}, appPage: () => new Promise(() => {}) } as unknown as Os;
const area = (m: Model) => renderToStaticMarkup(createElement(AppFrames, { m, os, slots: null, close: () => {}, ended: () => {}, onSlotLimit: () => {}, minimize: () => {}, retry: () => {} } as never));
const layer = (m: Model) => renderToStaticMarkup(createElement(FloatWindows, { m, os, changed: () => {} }));
const zOf = (html: string, attr: string) => {
  const tag = new RegExp(`<div[^>]*${attr}[^>]*>`).exec(html)?.[0] ?? "";
  return Number(/z-index:\s*(\d+)/.exec(tag)?.[1] ?? NaN);
};

describe("one z-order for the fill area and the floats (OS-WINDOWS-1)", () => {
  it("the float layer is not a stacking context of its own above the fill area", () => {
    const html = layer(desk({ blog: [windowed("blog", 3)] }));
    const tag = /<div[^>]*data-testid="float-layer"[^>]*>/.exec(html)?.[0] ?? "";
    expect(tag).not.toBe("");
    expect(tag).not.toMatch(/z-\[|z-index/);
  });

  it("the fill area is drawn at its main window's z: raised above Blog it covers it, Blog raised again covers it", () => {
    const up = desk({ "infantry-ai": [fill("infantry-ai", 5)], blog: [windowed("blog", 3)] });
    expect(zOf(area(up), 'data-testid="app-area"')).toBe(5);
    expect(zOf(layer(up), 'data-float="w-blog-1"')).toBe(3);
    const down = desk({ "infantry-ai": [fill("infantry-ai", 5)], blog: [windowed("blog", 7)] });
    expect(zOf(area(down), 'data-testid="app-area"')).toBeLessThan(zOf(layer(down), 'data-float="w-blog-1"'));
  });

  it("the window on top is the highest z of the fill main window and the shown floats", () => {
    expect(topDrawn(desk({ "infantry-ai": [fill("infantry-ai", 5)], blog: [windowed("blog", 3)] }))).toBe("w-infantry-ai-1");
    expect(topDrawn(desk({ "infantry-ai": [fill("infantry-ai", 5)], blog: [windowed("blog", 7)] }))).toBe("w-blog-1");
    expect(topDrawn(desk({ "infantry-ai": [fill("infantry-ai", 5)], blog: [windowed("blog", 7, { state: "minimized" })] }))).toBe("w-infantry-ai-1");
  });

  it("the taskbar marks the window really on top: a click on a covered app's button brings it forward, not minimizes it", () => {
    const active = (m: Model) => Object.fromEntries(barItems(m).map((t) => [t.key, t.active]));
    expect(active(desk({ "infantry-ai": [fill("infantry-ai", 5)], blog: [windowed("blog", 3)] }))).toEqual({ "infantry-ai": true, blog: false });
    expect(active(desk({ "infantry-ai": [fill("infantry-ai", 5)], blog: [windowed("blog", 7)] }))).toEqual({ "infantry-ai": false, blog: true });
  });

  it("the fill area and the float layer share one isolated stacking context in the shell", () => {
    expect(appSrc).toMatch(/data-testid="window-stack"/);
  });
});

describe("a click into an app's frame raises its window (OS-WINDOWS-1, frameFocus)", () => {
  /** A fake window: `blur`/`focus` listeners and a manual interval, and a document whose active element the test sets. */
  const env = () => {
    const on: Record<string, (() => void) | undefined> = {};
    let tick: (() => void) | null = null;
    const doc = { activeElement: null as Element | null };
    const e: FrameFocusEnv = {
      win: { addEventListener: (t, f) => { on[t] = f; }, removeEventListener: (t) => { on[t] = undefined; }, setInterval: (f) => { tick = f; return 1; }, clearInterval: () => { tick = null; } },
      doc,
    };
    return { e, doc, fire: (t: string) => on[t]?.(), tick: () => tick?.(), ticking: () => tick !== null, on };
  };
  const frame = (id: string) => ({ tagName: "IFRAME", id }) as unknown as Element;

  it("a frame newly holding focus is reported once: on blur, and on the beat (frame to frame fires no event)", () => {
    const t = env();
    const seen: string[] = [];
    const stop = watchFrameFocus(t.e, (f) => seen.push(f.id));
    expect(t.ticking()).toBe(true);
    const a = frame("a"), b = frame("b");
    t.doc.activeElement = a;
    t.fire("blur");
    t.tick();
    expect(seen).toEqual(["a"]);
    t.doc.activeElement = b;
    t.tick();
    expect(seen).toEqual(["a", "b"]);
    // Back in the shell, then into the same frame again: reported again.
    t.doc.activeElement = { tagName: "BODY" } as Element;
    t.tick();
    t.doc.activeElement = b;
    t.tick();
    expect(seen).toEqual(["a", "b", "b"]);
    stop();
    expect([t.ticking(), t.on.blur]).toEqual([false, undefined]);
  });

  it("a frame belongs to the float it sits in, or to the active fill main window in the fill area", () => {
    const m = desk({ "infantry-ai": [fill("infantry-ai", 5)], blog: [windowed("blog", 7)] });
    const el = (sel: string) => ({ closest: (s: string) => (s === sel ? { getAttribute: () => "w-blog-1" } : null) }) as unknown as Element;
    expect(frameOwner(m, el("[data-float]"))?.wid).toBe("w-blog-1");
    expect(frameOwner(m, el('[data-testid="app-area"]'))?.wid).toBe("w-infantry-ai-1");
    expect(frameOwner(m, el("nothing"))).toBeUndefined();
  });
});
