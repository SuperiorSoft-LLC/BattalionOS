// SPDX-License-Identifier: MPL-2.0
// RESIZE-UX-1 (owner 11-28: resizing a float inside the OS webview "is incredibly frustrating"): the one pointer-drag loop the float
// layer moves and resizes with. What made it frustrating, and what this does about each:
//  - an app iframe under the pointer took pointermove/pointerup, so a fast drag stalled and a release over an iframe was lost (the
//    window then "stuck" to the pointer): AT THE PRESS a transparent overlay covers the whole page (every iframe, the app views too,
//    not only the floats) with the drag cursor, and the press takes pointer capture. The overlay must be up before the first move:
//    capture only takes effect on the next event the page itself gets, and a first move that lands on a cross-origin iframe is routed
//    to that iframe by the browser, so with capture alone a quick flick off a thin edge never started the drag;
//  - a React render on every mousemove lagged: moves are batched to one per animation frame and applied by the caller to the
//    element's style; React state changes only at the start and the end;
//  - a plain click on a maximized title bar "moved" it to its own full-size box: nothing commits until the pointer passes the slop;
//  - a drag that loses the pointer (pointercancel, the window loses focus) ends at the last box shown instead of hanging.
// No DOM is needed: the event target, the frame scheduler and the overlay are passed in, so the loop is tested in node.

import type { Box } from "../kit/lib/geometry";

/** Pixels a title press travels before it is a drag (Windows' SM_CXDRAG is 4). A resize starts at once (slop 0). */
export const DRAG_SLOP = 4;

export interface DragHost {
  /** Where pointer/mouse move and up events are listened for: the top window. */
  target: EventTarget;
  raf: (cb: () => void) => number;
  caf: (id: number) => void;
  /** Cover the page for the drag (blocks every iframe, shows `cursor`); returns the remover. */
  overlay: (cursor: string) => () => void;
}

export interface DragPress {
  clientX: number;
  clientY: number;
  /** The pointer of the press, when known: the press element takes capture of it. */
  pointerId?: number;
  captureEl?: { setPointerCapture?: (id: number) => void; releasePointerCapture?: (id: number) => void } | null;
}

export interface DragCallbacks {
  /** The drag passed the slop (once): the caller turns iframe pointer-events off. */
  begin?: () => void;
  /** At most once per animation frame, with the offset from the press and the pointer. */
  move: (dx: number, dy: number, px: number, py: number) => void;
  /** Release (or a lost pointer). `moved` is false when the pointer never passed the slop: a click, not a drag. */
  end: (dx: number, dy: number, px: number, py: number, moved: boolean) => void;
}

/** Track one press until release. Returns a function that ends the drag early (unmount). */
export function trackDrag(press: DragPress, host: DragHost, cb: DragCallbacks, opts: { cursor: string; slop?: number }): () => void {
  const slop = opts.slop ?? 0;
  const x0 = press.clientX, y0 = press.clientY;
  let x = x0, y = y0;
  let moved = false, frame: number | null = null, done = false;
  const unOverlay = host.overlay(opts.cursor);
  const pointer = press.pointerId != null;
  if (pointer) {
    try {
      press.captureEl?.setPointerCapture?.(press.pointerId!);
    } catch {
      /* the pointer is already gone: the overlay still covers the iframes */
    }
  }
  const flush = () => {
    frame = null;
    if (moved) cb.move(x - x0, y - y0, x, y);
  };
  const onMove = (ev: Event) => {
    const e = ev as MouseEvent;
    x = e.clientX;
    y = e.clientY;
    if (!moved) {
      if (Math.abs(x - x0) < slop && Math.abs(y - y0) < slop) return;
      moved = true;
      cb.begin?.();
    }
    if (frame == null) frame = host.raf(flush);
  };
  const finish = (ev?: Event) => {
    if (done) return;
    done = true;
    const e = ev as MouseEvent | undefined;
    if (e && typeof e.clientX === "number" && ev!.type !== "blur") {
      x = e.clientX;
      y = e.clientY;
    }
    if (frame != null) host.caf(frame);
    frame = null;
    for (const [k, f] of listeners) host.target.removeEventListener(k, f);
    if (pointer) {
      try {
        press.captureEl?.releasePointerCapture?.(press.pointerId!);
      } catch {
        /* already released */
      }
    }
    unOverlay();
    if (moved) cb.move(x - x0, y - y0, x, y);
    cb.end(x - x0, y - y0, x, y, moved);
  };
  const listeners: [string, (e: Event) => void][] = pointer
    ? [["pointermove", onMove], ["pointerup", finish], ["pointercancel", finish], ["blur", finish]]
    : [["mousemove", onMove], ["mouseup", finish], ["blur", finish]];
  for (const [k, f] of listeners) host.target.addEventListener(k, f);
  return () => finish();
}

/** A maximized or snapped window dragged by its title bar restores to its own size under the pointer, keeping the press at the same
 *  fraction of the title bar's width (as Windows does); the title bar stays at the same height. `px` is the press in work-area x. */
export function restoreUnder(start: Box, own: { w: number; h: number }, px: number): Box {
  const f = start.w > 0 ? Math.min(Math.max((px - start.x) / start.w, 0), 1) : 0.5;
  return { x: Math.round(px - f * own.w), y: start.y, w: own.w, h: own.h };
}

/** The resize cursor of a frame edge (n s e w letters), for the drag overlay. */
export function edgeCursor(edge: string): string {
  if (edge === "n" || edge === "s") return "ns-resize";
  if (edge === "e" || edge === "w") return "ew-resize";
  return edge === "nw" || edge === "se" ? "nwse-resize" : "nesw-resize";
}

/** The page overlay for a drag: a transparent fixed layer over everything, iframes included, showing the drag cursor. */
export function domOverlay(doc: Document): (cursor: string) => () => void {
  return (cursor) => {
    const el = doc.createElement("div");
    el.setAttribute("data-drag-overlay", "");
    el.style.cssText = `position:fixed;inset:0;z-index:2147483647;cursor:${cursor};background:transparent;touch-action:none;user-select:none`;
    doc.body.appendChild(el);
    return () => el.remove();
  };
}
