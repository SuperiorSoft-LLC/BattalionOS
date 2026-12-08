// SPDX-License-Identifier: Apache-2.0
// Window Lab's choices, pure (tested without a page): the child windows it opens, the route of each, which page a frame shows.
import type { Presentation, SheetEdge, WindowSpec } from "@battalionos/app-api";

export const PRESENTATIONS: readonly Presentation[] = ["window", "modal", "sheet", "fullscreen", "overlay"];
export const EDGES: readonly SheetEdge[] = ["bottom", "top", "left", "right"];

/** One child the lab can open. */
export interface Child {
  id: string;
  label: string;
  presentation: Presentation;
  edge?: SheetEdge;
  /** A modal or sheet over the lab's own window (else over the desktop). */
  overParent?: boolean;
  size: { w: number; h: number };
}

export const CHILDREN: readonly Child[] = [
  { id: "modal-parent", label: "Modal over this window", presentation: "modal", overParent: true, size: { w: 420, h: 260 } },
  { id: "modal-desktop", label: "Modal over the desktop", presentation: "modal", size: { w: 420, h: 260 } },
  { id: "sheet-bottom", label: "Sheet from the bottom", presentation: "sheet", edge: "bottom", overParent: true, size: { w: 0, h: 240 } },
  { id: "sheet-right", label: "Side sheet (right)", presentation: "sheet", edge: "right", size: { w: 340, h: 0 } },
  { id: "fullscreen", label: "Fullscreen view", presentation: "fullscreen", size: { w: 800, h: 600 } },
  { id: "overlay", label: "Overlay (mini player)", presentation: "overlay", size: { w: 320, h: 180 } },
  { id: "window", label: "Plain window", presentation: "window", size: { w: 420, h: 300 } },
];

/** The page a frame shows: the lab (its main window) or a child (`?lab=child&c=<id>`). */
export function viewOf(search: string): { view: "lab" } | { view: "child"; child: Child | null } {
  const q = new URLSearchParams(search);
  if (q.get("lab") !== "child") return { view: "lab" };
  return { view: "child", child: CHILDREN.find((c) => c.id === q.get("c")) ?? null };
}

/** The `os_win_open` spec of child `c` (`parent`: the lab's own wid, for a modal or sheet over it). The route is the lab's own page. */
export function childSpec(c: Child, entry: string, parent?: string): WindowSpec {
  const spec: WindowSpec = {
    key: `lab.${c.id}`,
    kind: "float",
    title: c.label,
    route: `${entry}?lab=child&c=${encodeURIComponent(c.id)}`,
    presentation: c.presentation,
    bounds: { x: 80, y: 80, w: c.size.w || 400, h: c.size.h || 300 },
  };
  if (c.edge) spec.edge = c.edge;
  if (c.overParent && parent) spec.parent = parent;
  return spec;
}

/** The wid of the window this frame is in (`bos-wid`, set by the OS on a float's frame), or null (the main window). */
export function ownWid(search: string): string | null {
  return new URLSearchParams(search).get("bos-wid");
}
