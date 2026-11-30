// SPDX-License-Identifier: MPL-2.0
// RESIZE-UX-1: the float drag loop. Pointer capture on the press, a page overlay over every iframe once the drag starts, one move per
// animation frame, nothing committed by a plain click, a lost pointer ends the drag; and the grab zones are big enough to hit.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { CORNER_PX, EDGE_PX, FRAME_STRIPS, frameStrips, WindowFrame } from "../kit/blocks/window-frame";
import { FloatWindows } from "../src/FloatWindows";
import type { Os } from "../src/os";
import { initial, reduce, type Model, type Win } from "../src/store";
import { DRAG_SLOP, edgeCursor, restoreUnder, trackDrag, type DragHost } from "../src/windowDrag";

function host() {
  const target = new EventTarget();
  const frames: (() => void)[] = [];
  const overlays: { cursor: string; removed: boolean }[] = [];
  const h: DragHost = {
    target,
    raf: (cb) => frames.push(cb),
    caf: (id) => { frames[id - 1] = () => {}; },
    overlay: (cursor) => {
      const o = { cursor, removed: false };
      overlays.push(o);
      return () => { o.removed = true; };
    },
  };
  const fire = (type: string, x = 0, y = 0) => target.dispatchEvent(Object.assign(new Event(type), { clientX: x, clientY: y }));
  const flush = () => { const fs = frames.splice(0); fs.forEach((f) => f()); };
  return { h, fire, flush, frames, overlays };
}
const capture = () => ({ setPointerCapture: vi.fn(), releasePointerCapture: vi.fn() });

describe("trackDrag (RESIZE-UX-1)", () => {
  it("takes pointer capture on the press and gives it back on release", () => {
    const t = host(), el = capture();
    trackDrag({ clientX: 10, clientY: 10, pointerId: 7, captureEl: el }, t.h, { move: () => {}, end: () => {} }, { cursor: "ew-resize" });
    expect(el.setPointerCapture).toHaveBeenCalledWith(7);
    t.fire("pointerup", 20, 10);
    expect(el.releasePointerCapture).toHaveBeenCalledWith(7);
  });

  it("covers the page (every iframe) with the drag cursor AT THE PRESS, before any move, and uncovers it on release", () => {
    // The first move after a press can land on an app iframe; capture alone would not get it back (it applies on the next event the
    // page itself gets), so the overlay is already up.
    const t = host(), begin = vi.fn();
    trackDrag({ clientX: 0, clientY: 0, pointerId: 1, captureEl: capture() }, t.h, { begin, move: () => {}, end: () => {} }, { cursor: "nwse-resize", slop: 2 });
    expect(t.overlays).toEqual([{ cursor: "nwse-resize", removed: false }]);
    expect(begin).not.toHaveBeenCalled();
    t.fire("pointermove", 3, 0);
    expect(t.overlays).toEqual([{ cursor: "nwse-resize", removed: false }]);
    expect(begin).toHaveBeenCalledOnce();
    t.fire("pointermove", 9, 0);
    expect(t.overlays).toHaveLength(1);
    t.fire("pointerup", 9, 0);
    expect(t.overlays[0]!.removed).toBe(true);
  });

  it("applies at most one move per animation frame, with the latest pointer", () => {
    const t = host(), move = vi.fn();
    trackDrag({ clientX: 100, clientY: 100, pointerId: 1, captureEl: capture() }, t.h, { move, end: () => {} }, { cursor: "default" });
    for (let i = 1; i <= 20; i++) t.fire("pointermove", 100 + i, 100 + 2 * i);
    expect(move).not.toHaveBeenCalled();
    expect(t.frames).toHaveLength(1);
    t.flush();
    expect(move).toHaveBeenCalledOnce();
    expect(move).toHaveBeenCalledWith(20, 40, 120, 140);
  });

  it("release applies the final pointer at once (no frame left pending) and stops listening", () => {
    const t = host(), move = vi.fn(), end = vi.fn();
    trackDrag({ clientX: 0, clientY: 0, pointerId: 1, captureEl: capture() }, t.h, { move, end }, { cursor: "default" });
    t.fire("pointermove", 50, 5);
    t.fire("pointerup", 60, 8);
    expect(move).toHaveBeenLastCalledWith(60, 8, 60, 8);
    expect(end).toHaveBeenCalledWith(60, 8, 60, 8, true);
    t.flush(); // the cancelled frame does nothing
    t.fire("pointermove", 500, 500);
    t.flush();
    expect(move).toHaveBeenCalledOnce();
    expect(end).toHaveBeenCalledOnce();
  });

  it("a title click inside the slop is not a drag: no move, the overlay gone, end says not moved", () => {
    const t = host(), move = vi.fn(), end = vi.fn();
    trackDrag({ clientX: 10, clientY: 10, pointerId: 1, captureEl: capture() }, t.h, { move, end }, { cursor: "default", slop: DRAG_SLOP });
    t.fire("pointermove", 12, 11);
    t.flush();
    t.fire("pointerup", 12, 11);
    expect(t.overlays[0]!.removed).toBe(true);
    expect(move).not.toHaveBeenCalled();
    expect(end).toHaveBeenCalledWith(2, 1, 12, 11, false);
  });

  it("a lost pointer (pointercancel, the window losing focus) ends the drag at the last box instead of hanging", () => {
    for (const lost of ["pointercancel", "blur"]) {
      const t = host(), end = vi.fn();
      trackDrag({ clientX: 0, clientY: 0, pointerId: 1, captureEl: capture() }, t.h, { move: () => {}, end }, { cursor: "default" });
      t.fire("pointermove", 30, 0);
      t.fire(lost, 0, 0);
      expect(end).toHaveBeenCalledWith(lost === "blur" ? 30 : 0, 0, lost === "blur" ? 30 : 0, 0, true);
      expect(t.overlays[0]!.removed).toBe(true);
    }
  });

  it("without a pointer id it falls back to mouse events", () => {
    const t = host(), end = vi.fn();
    trackDrag({ clientX: 0, clientY: 0 }, t.h, { move: () => {}, end }, { cursor: "default" });
    t.fire("pointerup", 5, 5);
    expect(end).not.toHaveBeenCalled();
    t.fire("mousemove", 5, 5);
    t.fire("mouseup", 6, 6);
    expect(end).toHaveBeenCalledWith(6, 6, 6, 6, true);
  });

  it("the returned stop ends the drag (unmount mid-drag)", () => {
    const t = host(), end = vi.fn();
    const stop = trackDrag({ clientX: 0, clientY: 0, pointerId: 1, captureEl: capture() }, t.h, { move: () => {}, end }, { cursor: "default" });
    stop();
    expect(end).toHaveBeenCalledOnce();
  });
});

describe("restore on drag and cursors", () => {
  it("a maximized window restores to its own size under the pointer at the same fraction of the title", () => {
    expect(restoreUnder({ x: 0, y: 0, w: 1600, h: 860 }, { w: 600, h: 400 }, 800)).toEqual({ x: 500, y: 0, w: 600, h: 400 });
    expect(restoreUnder({ x: 0, y: 0, w: 1600, h: 860 }, { w: 600, h: 400 }, 0)).toEqual({ x: 0, y: 0, w: 600, h: 400 });
  });
  it("the overlay shows the cursor of the edge being dragged", () => {
    expect([edgeCursor("n"), edgeCursor("e"), edgeCursor("se"), edgeCursor("ne")]).toEqual(["ns-resize", "ew-resize", "nwse-resize", "nesw-resize"]);
  });
});

describe("grab zones (RESIZE-UX-1)", () => {
  it("edges are 8px and corners 16px, each with its resize cursor", () => {
    expect([EDGE_PX, CORNER_PX]).toEqual([8, 16]);
    const by = Object.fromEntries(FRAME_STRIPS.map((s) => [s.edge, s]));
    expect(by.North!.style.height).toBe(8);
    expect(by.East!.style.width).toBe(8);
    expect([by.SouthEast!.style.width, by.SouthEast!.style.height]).toEqual([16, 16]);
    expect(by.SouthEast!.cursor).toBe("nwse-resize");
    expect(by.NorthEast!.cursor).toBe("nesw-resize");
  });
  it("with an outset the zones straddle the border (half outside, as on Windows)", () => {
    const by = Object.fromEntries(frameStrips(4).map((s) => [s.edge, s.style]));
    expect(by.North).toMatchObject({ top: -4, left: 12, right: 12, height: 8 });
    expect(by.SouthWest).toMatchObject({ bottom: -4, left: -4, width: 16, height: 16 });
    const h = renderToStaticMarkup(createElement(WindowFrame, { title: "T", resizeOutset: 4 }));
    expect(h).toContain("top:-4px");
  });
  it("debug mode outlines the zones", () => {
    expect(renderToStaticMarkup(createElement(WindowFrame, { title: "T", debugZones: true }))).toContain("outline:1px solid");
    expect(renderToStaticMarkup(createElement(WindowFrame, { title: "T" }))).not.toContain("outline:1px solid");
  });
  it("a float's frame reaches its zones outside its border", () => {
    const w: Win = { wid: "w1", app: "a", title: "A", state: "normal", z: 0, kind: "float", route: "/", bounds: { x: 100, y: 80, w: 600, h: 400 } };
    let m: Model = reduce(initial, { type: "installed-loaded", apps: [{ id: "a", name: "a", version: "1", state: "running" } as never] });
    m = reduce(m, { type: "wins-loaded", id: "a", wins: [w] });
    const h = renderToStaticMarkup(createElement(FloatWindows, { m, os: { onWin: () => () => {} } as unknown as Os, changed: () => {} }));
    expect(h).toContain('data-float="w1"');
    expect(h.match(/data-win-resize=/g)).toHaveLength(8);
    expect(h).toContain("top:-4px");
  });
});
