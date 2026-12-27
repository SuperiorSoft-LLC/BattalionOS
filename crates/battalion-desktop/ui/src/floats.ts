// SPDX-License-Identifier: MPL-2.0
// WM-8 (OS-WINDOW-1 §2.2, owner 11-28): the `float` window kind. The OS shell draws an app's float with WindowFrame over the work area
// of the OS window (above the app views, never under the taskbar), holding a frame of the app at its route. Pure: no DOM, so the
// geometry, the taskbar listing and the frame's allow list are tested without a window.

import { BAR_PX, MIN_H, MIN_W, fitBox, snapBox, type Box, type Snap, type Surface } from "../kit/lib/geometry";
import { answer, type FrameBackend, type FrameEntry, type FrameEvent, type FrameReply } from "./frames";
import type { Model, Win } from "./store";

/** The query a float's frame gets besides `bos-app`: the wid it is the content of. */
export const FLOAT_WID_FLAG = "bos-wid";

/** What the page in a float may call: the window calls, its window info and its own app's status and health. Nothing wider. */
export const FLOAT_COMMANDS = ["os_window_info", "os_app_status", "os_app_health", "os_win_open", "os_win_close", "os_win_minimize", "os_win_restore", "os_win_maximize", "os_win_focus", "os_win_snap", "os_win_set", "os_win_list"] as const;

const snapOf = (state: unknown): Snap | null => {
  const s = state as { snap?: unknown } | null;
  return s && typeof s === "object" && typeof s.snap === "string" ? (s.snap as Snap) : null;
};

/** Every float of every app, bottom to top (the OS z-order). */
export function floatsOf(m: Model): Win[] {
  return Object.values(m.wins ?? {})
    .flat()
    .filter((w) => w.kind === "float")
    .sort((a, b) => (a.z ?? 0) - (b.z ?? 0));
}

/** TASKBAR-RELOAD-1: the same floats in the order of their nodes, which no change of z, state or bounds alters: a browser reloads an
 *  iframe whose node moves, so a window comes to the front by its z-index only. */
export const floatNodes = (m: Model): Win[] => floatsOf(m).sort((a, b) => (a.wid < b.wid ? -1 : a.wid > b.wid ? 1 : 0));

/** Minimized = hidden but kept alive (its frame stays loaded), listed as its own taskbar entry, marked minimized (MIN-FLOAT-1). */
export const floatShown = (w: Win): boolean => w.state !== "minimized";

/** The box a float takes in work area `work` (the desktop area above the taskbar): maximized fills the work area and nothing more,
 *  a snap takes that half or quarter of it, otherwise its own bounds fitted whole into the work area, so its bar is always in reach
 *  (a manifest size larger than the desk, a desk that shrank, a place saved on a bigger screen). `placed`: where the person left it. */
export function floatBox(w: Win, work: Surface, placed?: Placed): Box {
  if (w.state === "maximized") return { x: work.x ?? 0, y: work.y ?? 0, w: work.w, h: work.h };
  const zone = snapOf(w.state);
  if (zone) return snapBox(zone, work);
  const fit = fitBox(w.bounds ?? { x: 40, y: 40, w: 480, h: 360 }, work, w.minSize);
  const own = w.bounds;
  if (!placed || !own || (["x", "y", "w", "h"] as const).some((k) => Math.abs(placed.told[k] - own[k]) > 1)) return fit;
  // The person's own place holds per axis: a banner that takes height does not pull back a window parked past the right side. On a
  // larger desk only what the person chose holds: a size that was cut down to the smaller desk comes back.
  const { box, told, work: then } = placed;
  const hold = (k: keyof Box, side: "w" | "h") => (work[side] < then[side] || (work[side] > then[side] && box[k] !== told[k]) ? fit[k] : box[k]);
  return { x: hold("x", "w"), y: hold("y", "h"), w: hold("w", "w"), h: hold("h", "h") };
}

/** Where the person dragged or resized a float to, and the work area they did it in: it may hang off the desk (only its grip is
 *  kept on), and stays there until the desk gets smaller or the window is placed anew. */
export interface Placed {
  /** The box as shown on that desk. */
  box: Box;
  /** The bounds told to the WM for it (placedBounds). */
  told: Box;
  work: Surface;
}

/** The smallest size a float's content is laid out at, where its minimum does not fit the work area: the frame then scrolls it
 *  under a bar that stays in reach. Absent on an axis: the content just fills the window. */
export function contentMin(w: Win, work: Surface): { minWidth?: number; minHeight?: number } {
  // A window that cannot be resized never draws smaller than its own size: that is its minimum.
  const fixed = w.resizable === false ? w.bounds : undefined;
  const mw = Math.max(MIN_W, w.minSize?.w ?? 0, fixed?.w ?? 0), mh = Math.max(MIN_H, w.minSize?.h ?? 0, fixed?.h ?? 0);
  return { ...(work.w < mw ? { minWidth: mw } : {}), ...(work.h < mh ? { minHeight: mh - BAR_PX } : {}) };
}

/** The bounds told to the WM (and saved) after the person moved (`edge` "") or resized (`edge`: n s e w letters) a float shown at
 *  `box`: only what they chose. A move chooses the place; a resize the sides it pulled. The rest keeps the window's own bounds,
 *  which a small desk only draws smaller: the fitted size is never saved. */
export function placedBounds(w: Win, box: Box, edge: string): Box {
  const own = w.bounds;
  if (!own) return box;
  const pulled = (a: string, b: string) => edge.includes(a) || edge.includes(b);
  const move = edge === "";
  return {
    x: move || edge.includes("w") ? box.x : own.x,
    y: move || edge.includes("n") ? box.y : own.y,
    w: pulled("e", "w") ? box.w : own.w,
    h: pulled("n", "s") ? box.h : own.h,
  };
}

/** The url a float's frame loads: the route on the app's own origin, with the shell's flags. */
export function floatUrl(origin: string, route: string | undefined, app: string, wid: string, pageUrl = ""): string {
  const r = route && route.startsWith("/") && !route.startsWith("//") ? route : "/";
  // PAIR-FIX-1: in a paired computer's window a server ties the app's page to the session by this field: a float's page carries it too.
  const within = /[?&](bos-in=[0-9a-f]+)/.exec(pageUrl)?.[1]?.replace(/^/, "&") ?? "";
  return `${origin}${r}${r.includes("?") ? "&" : "?"}bos-app=${encodeURIComponent(app)}&${FLOAT_WID_FLAG}=${encodeURIComponent(wid)}${within}`;
}

/** The answer to a message from a float's frame: as frames.ts answers any frame (the app is the frame's, the wid the float's), but a
 *  command outside FLOAT_COMMANDS is refused by name. */
export function answerFloat(frames: readonly FrameEntry[], ev: FrameEvent, be: FrameBackend): Promise<FrameReply | null> {
  const d = ev.data as { cmd?: unknown } | null;
  const cmd = d && typeof d === "object" && typeof d.cmd === "string" ? d.cmd : null;
  if (cmd === null || (FLOAT_COMMANDS as readonly string[]).includes(cmd)) return answer(frames, ev, be);
  // Not served here: answered as a refusal through the same identity checks (a window the shell did not make still gets nothing).
  const refuse: FrameBackend = { ...be, refusal: async () => `'${cmd}' is not available in a float window` };
  return answer(frames, { ...ev, data: { ...(d as object), cmd: `${cmd}#float` } }, refuse);
}
