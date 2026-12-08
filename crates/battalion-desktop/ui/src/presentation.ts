// SPDX-License-Identifier: MPL-2.0
// OS-WINMODE-1 (docs/apps/windows.md): how the shell draws a window's presentation. Pure: the box each presentation takes in the work
// area, what blocks what, which chrome it shows, what Back does. Which presentation a window has is the app's choice (its call,
// else its manifest, else window), kept by the WM; the shell only draws what the window record says. The focus rules are app-api's (one rule for the shell and pages).
import type { Box, Surface } from "../kit/lib/geometry";
import type { Presentation, SheetEdge } from "../../../../packages/app-api/src/window.gen";
import { backCloses, blocks, takesFocus } from "../../../../packages/app-api/src/focus";
import { floatBox } from "./floats";
import type { Win } from "./store";

export { backCloses, blocks, takesFocus };
export type { Presentation, SheetEdge };

export const PRESENTATIONS: readonly Presentation[] = ["window", "modal", "sheet", "fullscreen", "overlay"];
/** The label of each presentation in the window's menu. */
export const PRESENTATION_LABEL: Record<Presentation, string> = { window: "Window", modal: "Modal", sheet: "Sheet", fullscreen: "Full screen", overlay: "Overlay" };

/** A window's presentation (absent: `window`, every window before OS-WINMODE-1). An unknown name is drawn as a window. */
export function presentationOf(w: Win): Presentation {
  return (PRESENTATIONS as readonly string[]).includes(w.presentation ?? "") ? (w.presentation as Presentation) : "window";
}

export function edgeOf(w: Win): SheetEdge {
  return w.edge === "top" || w.edge === "left" || w.edge === "right" ? w.edge : "bottom";
}

/** What the person may switch it to from the window's menu (the WM's list for this device); the menu shows only with two or more. */
export function menuOf(w: Win): Presentation[] {
  return (w.presentations ?? []).filter((p): p is Presentation => (PRESENTATIONS as readonly string[]).includes(p));
}

/** The largest part of the area a modal or overlay may take (a modal never hides its whole parent). */
export const MODAL_MAX = 0.9;
/** The part of the area a sheet without a size takes across its edge. */
export const SHEET_PART = 0.45;
/** An overlay's default size and its gap from the area's corner. */
export const OVERLAY_DEFAULT = { w: 320, h: 180 };
export const OVERLAY_GAP = 16;

/** The box window `w` takes: `work` is the work area, `parent` the box of the window a modal or sheet belongs to (absent: the work
 *  area, a desktop modal). A window keeps its float box. */
export function presentBox(w: Win, work: Surface, parent?: Box | null): Box {
  const area: Box = parent ?? { x: work.x ?? 0, y: work.y ?? 0, w: work.w, h: work.h };
  const asked = w.bounds;
  switch (presentationOf(w)) {
    case "window":
      return floatBox(w, work);
    case "fullscreen":
      return { x: work.x ?? 0, y: work.y ?? 0, w: work.w, h: work.h };
    case "modal": {
      const bw = Math.min(asked?.w ?? 480, area.w * MODAL_MAX), bh = Math.min(asked?.h ?? 320, area.h * MODAL_MAX);
      return { x: area.x + (area.w - bw) / 2, y: area.y + (area.h - bh) / 2, w: bw, h: bh };
    }
    case "sheet": {
      const edge = edgeOf(w);
      if (edge === "left" || edge === "right") {
        const bw = Math.min(asked?.w ?? area.w * SHEET_PART, area.w);
        return { x: edge === "left" ? area.x : area.x + area.w - bw, y: area.y, w: bw, h: area.h };
      }
      const bh = Math.min(asked?.h ?? area.h * SHEET_PART, area.h);
      return { x: area.x, y: edge === "top" ? area.y : area.y + area.h - bh, w: area.w, h: bh };
    }
    case "overlay": {
      const bw = Math.min(asked?.w ?? OVERLAY_DEFAULT.w, area.w * MODAL_MAX), bh = Math.min(asked?.h ?? OVERLAY_DEFAULT.h, area.h * MODAL_MAX);
      return { x: area.x + area.w - bw - OVERLAY_GAP, y: area.y + area.h - bh - OVERLAY_GAP, w: bw, h: bh };
    }
  }
}

/** An overlay floats above every other window: its z-order is lifted by this much (the WM's z stays its own). */
export const OVERLAY_LIFT = 1_000_000;
export const zOf = (w: Win): number => (w.z ?? 0) + (presentationOf(w) === "overlay" ? OVERLAY_LIFT : 0);

/** The chrome each presentation shows: a window has the full bar (drag, resize, minimize, maximize); a modal, sheet and overlay a bar
 *  with close only (the OS places them); fullscreen no bar, only a corner with the menu and close. */
export function chromeOf(p: Presentation): { bar: boolean; move: boolean; resize: boolean; minimize: boolean; maximize: boolean } {
  switch (p) {
    case "window": return { bar: true, move: true, resize: true, minimize: true, maximize: true };
    case "fullscreen": return { bar: false, move: false, resize: false, minimize: false, maximize: false };
    default: return { bar: true, move: false, resize: false, minimize: false, maximize: false };
  }
}

/** The window whose box a modal or sheet blocks: its parent, when that is open and drawn; else null (the whole desktop). */
export function parentOf(w: Win, all: readonly Win[]): Win | null {
  if (!w.parent || !blocks(presentationOf(w))) return null;
  return all.find((x) => x.wid === w.parent && x.state !== "minimized") ?? null;
}

/** What a key press on the shell's part of a window does: Back closes a modal or sheet; anything else is not the shell's. */
export function onBackKey(p: Presentation): "close" | null {
  return backCloses(p) ? "close" : null;
}
