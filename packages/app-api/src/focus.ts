// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
// OS-WINMODE-1: focus and D-pad navigation for every window presentation (docs/apps/windows.md, "Focus and D-pad"). A TV has no
// mouse: arrows move focus by direction, Enter presses, Back closes a modal or sheet. The pure rules (spatialNext, trapIndex,
// backCloses, keyOf) are shared by the OS shell and by pages; installDpad wires them to a page's DOM.
import type { Presentation } from "./window.gen";

export type Dir = "up" | "down" | "left" | "right";
export type FocusKey = Dir | "enter" | "back" | "tab" | "shift-tab";
export interface Box { x: number; y: number; w: number; h: number }

/** Esc / Back closes these presentations (the shell's and the page's unhandled Back follow it). */
export const backCloses = (p: Presentation | undefined): boolean => p === "modal" || p === "sheet";
/** These block their parent (or the desktop) under a backdrop and trap focus. */
export const blocks = (p: Presentation | undefined): boolean => p === "modal" || p === "sheet";
/** These take focus when they open or are switched to (an overlay never takes focus by itself). */
export const takesFocus = (p: Presentation | undefined): boolean => p === "modal" || p === "sheet" || p === "fullscreen";

/** The focus key of a keydown (`key`, `shiftKey`), or null. Back is Escape, GoBack (TV remotes) or BrowserBack. */
export function keyOf(e: { key: string; shiftKey?: boolean }): FocusKey | null {
  switch (e.key) {
    case "ArrowUp": return "up";
    case "ArrowDown": return "down";
    case "ArrowLeft": return "left";
    case "ArrowRight": return "right";
    case "Enter": return "enter";
    case "Escape": case "GoBack": case "BrowserBack": return "back";
    case "Tab": return e.shiftKey ? "shift-tab" : "tab";
    default: return null;
  }
}

const centre = (b: Box) => ({ x: b.x + b.w / 2, y: b.y + b.h / 2 });

/** The index of the box nearest to `boxes[from]` in direction `dir` (only boxes whose centre lies that way; the distance along the
 *  direction counts once, the sideways distance twice, so a box straight ahead beats a nearer one off to the side), or null when
 *  there is none. `from` null: the first box. */
export function spatialNext(boxes: readonly Box[], from: number | null, dir: Dir): number | null {
  if (boxes.length === 0) return null;
  if (from === null || from < 0 || from >= boxes.length) return 0;
  const c = centre(boxes[from]!);
  let best: number | null = null;
  let bestScore = Infinity;
  boxes.forEach((b, i) => {
    if (i === from) return;
    const o = centre(b);
    const dx = o.x - c.x, dy = o.y - c.y;
    const along = dir === "up" ? -dy : dir === "down" ? dy : dir === "left" ? -dx : dx;
    const side = dir === "up" || dir === "down" ? Math.abs(dx) : Math.abs(dy);
    if (along <= 0) return;
    const score = along + 2 * side;
    if (score < bestScore) { bestScore = score; best = i; }
  });
  return best;
}

/** The focus trap: Tab / Shift+Tab from index `i` among `n` parts wraps inside them, never out. */
export function trapIndex(n: number, i: number | null, back: boolean): number | null {
  if (n <= 0) return null;
  if (i === null || i < 0 || i >= n) return back ? n - 1 : 0;
  return back ? (i - 1 + n) % n : (i + 1) % n;
}

/** What a page or the shell counts as focusable for the D-pad. */
export const FOCUSABLE = 'button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), iframe, [tabindex]:not([tabindex="-1"])';

export interface DpadOptions {
  /** An unhandled Back (Escape, GoBack, BrowserBack). The page's own handler runs first; `preventDefault()` there keeps it. */
  onBack?: () => void;
  /** Tab cycles inside `root` (a trap). Default false: Tab works as the browser's. */
  trap?: boolean;
}

interface El { getBoundingClientRect(): { left: number; top: number; width: number; height: number }; focus(): void; click?(): void }
interface Root {
  querySelectorAll(sel: string): ArrayLike<El>;
  addEventListener(t: "keydown", fn: (e: KeyboardEvent) => void): void;
  removeEventListener(t: "keydown", fn: (e: KeyboardEvent) => void): void;
  ownerDocument?: { activeElement: unknown } | null;
}

/** Arrows move focus by direction inside `root`, Enter presses the focused button, Back calls `onBack`. Returns the uninstall. The
 *  listener sits on `root` in the bubble phase, so a page's own key handler (and its `preventDefault()`) comes first. */
export function installDpad(root: Root, opts: DpadOptions = {}): () => void {
  const on = (e: KeyboardEvent) => {
    if (e.defaultPrevented) return;
    const k = keyOf(e);
    if (!k) return;
    const els = Array.from(root.querySelectorAll(FOCUSABLE));
    const active = root.ownerDocument?.activeElement ?? null;
    const at = els.findIndex((x) => x === active);
    if (k === "back") {
      if (opts.onBack) { e.preventDefault(); opts.onBack(); }
      return;
    }
    if (k === "enter") return; // a focused button gets Enter from the browser itself
    if (k === "tab" || k === "shift-tab") {
      if (!opts.trap) return;
      const i = trapIndex(els.length, at < 0 ? null : at, k === "shift-tab");
      if (i !== null) { e.preventDefault(); els[i]!.focus(); }
      return;
    }
    // A text field keeps left and right for its caret.
    const tag = (active as { tagName?: string } | null)?.tagName;
    if ((k === "left" || k === "right") && (tag === "INPUT" || tag === "TEXTAREA")) return;
    const boxes = els.map((x) => { const r = x.getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height }; });
    const i = spatialNext(boxes, at < 0 ? null : at, k);
    if (i !== null) { e.preventDefault(); els[i]!.focus(); }
  };
  root.addEventListener("keydown", on);
  return () => root.removeEventListener("keydown", on);
}
