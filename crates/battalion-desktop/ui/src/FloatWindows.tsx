// SPDX-License-Identifier: MPL-2.0
// WM-8 (OS-WINDOW-1 §2.2, owner 11-28): the float layer. Every app's `float` windows, drawn by the OS with WindowFrame over the work
// area (the desktop area, never under the taskbar), in one z-order with the fill app view (OS-WINDOWS-1). Each holds a frame of its app at its route on the app's own
// origin, so it shares that app's renderer. The OS owns drag, resize, snap, z-order, maximize, close and minimize: a minimized float
// is hidden but kept alive (its frame stays loaded) and listed as its own taskbar entry (MIN-FLOAT-1); restore brings it back at its bounds.
// The title bar's "Pop out to its own window" turns it into a native window (same key and route).
import { ExternalLink } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { ChromeButton, WindowFrame, type WindowEdge } from "../kit/blocks/window-frame";
import { dragBox, fitBox, resizeBox, snapBox, snapZoneAt, type Box } from "../kit/lib/geometry";
import { winTokens } from "../kit/lib/win-tokens";
import { postTarget, themeEvents, winEventFor, type FrameBackend, type FrameEntry } from "./frames";
import { answerFloat, contentMin, floatBox, floatNodes, floatShown, floatsOf, floatUrl, placedBounds, type Placed } from "./floats";
import { errText, type AppPage, type Os } from "./os";
import { PresentationMenu, PresentedWindow } from "./PresentedWindow";
import { menuOf, parentOf, presentBox, presentationOf, type Presentation } from "./presentation";
import { topDrawn, type Model, type Win } from "./store";
import { DRAG_SLOP, domOverlay, edgeCursor, restoreUnder, trackDrag } from "./windowDrag";

const SNAP_EDGE = 24;
/** WINDOW-MODEL-1: a live resize never goes under the window's own minimum size (the WM keeps it there too), as far as the desk has room for it. */
const atLeast = (b: Box, min: { w: number; h: number } | undefined, work: { w: number; h: number }): Box => (min ? { ...b, w: Math.max(b.w, Math.min(min.w, work.w)), h: Math.max(b.h, Math.min(min.h, work.h)) } : b);
/** RESIZE-UX-1: px the resize zones of a float reach outside its border (half of the 8px zone, as on Windows). */
const FLOAT_RESIZE_OUTSET = 4;
/** RESIZE-UX-1: `localStorage["bos.debugResizeZones"] = "1"` outlines every float's resize zones. */
const debugZones = () => { try { return typeof localStorage !== "undefined" && localStorage.getItem("bos.debugResizeZones") === "1"; } catch { return false; } };
const EDGE_OF: Record<WindowEdge, string> = { North: "n", South: "s", East: "e", West: "w", NorthEast: "ne", NorthWest: "nw", SouthEast: "se", SouthWest: "sw" };

/** WINDOW-MODEL-1: the windowed main window of an app is drawn here like any float (box, chrome, drag, resize, snap, z-order); its
 *  content is the app's own frame, which AppFrames keeps (with the page's full bridge) and puts into the slot this layer gives it. */
export function FloatWindows({ m, os, changed, notify, onSlot }: { m: Model; os: Os; changed: (id: string) => void; notify?: (text: string) => void; onSlot?: (wid: string, el: HTMLElement | null) => void }) {
  const floats = floatNodes(m);
  const root = useRef<HTMLDivElement>(null);
  const [work, setWork] = useState({ w: 1200, h: 800 });
  const [pages, setPages] = useState<Record<string, AppPage>>({});
  // RESIZE-UX-1: while the pointer drags or resizes a float, its live box is in `drag` (a ref, applied to the element's style once per
  // animation frame: no React render per move). On release the box is `held` until the WM's next window list replaces that window
  // (so it never flashes back to its old bounds while the list is on its way), or until the call fails.
  const drag = useRef<{ wid: string; box: Box } | null>(null);
  const [dragging, setDragging] = useState(false);
  const [held, setHeld] = useState<{ wid: string; box: Box; was: Win } | null>(null);
  // Where the person left each float (floats.ts Placed), for as long as this page lives; a window opened later is fitted to the desk.
  const placed = useRef<Record<string, Placed>>({});
  const [preview, setPreview] = useState<Box | null>(null);
  const els = useRef<Record<string, HTMLDivElement | null>>({});
  // The pointer of the last press on a float: the mousedown handlers take capture of it.
  const press = useRef<{ id: number; el: Element } | null>(null);
  const stop = useRef<(() => void) | null>(null);
  useEffect(() => () => stop.current?.(), []);
  useEffect(() => {
    if (!held) return;
    const now = floatsOf(m).find((w) => w.wid === held.wid);
    if (!now || now !== held.was) setHeld(null);
  }, [m, held]);
  const frames = useRef<Record<string, Window | null>>({});
  // One stable ref callback per main window slot (a new one per render would hand the slot out and back on every render).
  const onSlotRef = useRef(onSlot);
  onSlotRef.current = onSlot;
  const slotRefs = useRef<Record<string, (el: HTMLElement | null) => void>>({});
  const slotRef = (wid: string) => (slotRefs.current[wid] ??= (el) => onSlotRef.current?.(wid, el));

  useEffect(() => {
    const el = root.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    // A hidden desktop measures 0: the last real size stays, so the windows are not squeezed while nobody sees them.
    const read = () => { if (el.clientWidth > 0 && el.clientHeight > 0) setWork({ w: el.clientWidth, h: el.clientHeight }); };
    const ob = new ResizeObserver(read);
    ob.observe(el);
    read();
    return () => ob.disconnect();
  }, []);

  // The page origin of every app that has a float.
  const apps = [...new Set(floats.filter((w) => !w.main).map((w) => w.app))].join(",");
  useEffect(() => {
    for (const id of apps ? apps.split(",") : []) {
      if (pages[id]) continue;
      os.appPage(id).then((p) => setPages((s) => ({ ...s, [id]: p })), (e) => notify?.(errText(e)));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [apps, os]);

  const entries = useCallback((): FrameEntry[] => floatsOf(mRef.current).filter((w) => !w.main).flatMap((w) => (pages[w.app] ? [{ id: w.app, origin: pages[w.app]!.origin, window: frames.current[w.wid] ?? null, wid: w.wid }] : [])), [pages]);
  const mRef = useRef(m);
  mRef.current = m;

  const call = useCallback(
    (app: string, cmd: string, args: Record<string, unknown>) =>
      (os.shellWin ? os.shellWin(app, cmd, args) : os.frameWin(app, cmd, args)).then(
        (r) => { changed(app); return r; },
        (e) => { notify?.(errText(e)); throw e; },
      ),
    [os, changed, notify],
  );

  // The frame in a float: window calls, its window info, its own app's status and health (floats.ts), answered here.
  const backend: FrameBackend = {
    appStatus: (id) => os.appStatus(id),
    appHealth: (id) => os.appHealth(id),
    badge: async () => {},
    close: () => {},
    minimize: () => {},
    pickFolder: async () => null,
    pickFile: async () => null,
    openExternal: async () => {},
    loginOpen: async () => {},
    loginClose: async () => {},
    notify: async () => {},
    scanCode: async () => null,
    win: (id, cmd, args) => os.frameWin(id, cmd, args).then((r) => { if (cmd !== "os_win_list") changed(id); return r; }),
  };
  const beRef = useRef(backend);
  beRef.current = backend;
  useEffect(() => {
    const on = (ev: MessageEvent) => {
      const fs = entries();
      if (!fs.some((f) => f.window != null && f.window === ev.source)) return;
      void answerFloat(fs, { source: ev.source, origin: ev.origin, data: ev.data }, beRef.current).then((r) => {
        if (r) (r.to as Window).postMessage(r.message, postTarget(r.origin));
      });
    };
    window.addEventListener("message", on);
    return () => window.removeEventListener("message", on);
  }, [entries]);
  // Window events of an app reach its floats' frames too.
  useEffect(
    () =>
      os.onWin((payload) => {
        const p = payload as { id?: string };
        for (const f of entries().filter((e) => e.id === p.id)) {
          const r = winEventFor([f], payload);
          if (r) (r.to as Window).postMessage(r.message, postTarget(r.origin));
        }
      }),
    [os, entries],
  );

  const onFrame = (w: Win, el: HTMLIFrameElement | null) => {
    const win = el?.contentWindow ?? null;
    if (frames.current[w.wid] === win) return;
    frames.current[w.wid] = win;
    const page = pages[w.app];
    const dark = typeof document === "undefined" || document.documentElement.classList.contains("dark");
    if (win && page) for (const r of themeEvents([{ id: w.app, origin: page.origin, window: win }], winTokens(dark))) win.postMessage(r.message, postTarget(r.origin));
  };

  // The box a float shows now: its live drag box, its held box (released, the WM list still on its way), or its model box.
  const boxOf = (w: Win): Box => (drag.current?.wid === w.wid ? drag.current.box : held?.wid === w.wid ? held.box : floatBox(w, work, placed.current[w.wid]));
  const apply = (wid: string, b: Box) => {
    const el = els.current[wid];
    if (!el) return;
    el.style.left = `${b.x}px`;
    el.style.top = `${b.y}px`;
    el.style.width = `${b.w}px`;
    el.style.height = `${b.h}px`;
  };
  // One press on a float's title or edge, to release: `move` gives the live box, `end` commits it (moved = past the slop).
  const track = (w: Win, e: ReactMouseEvent, cursor: string, slop: number, move: (dx: number, dy: number, px: number, py: number) => Box, end: (box: Box, px: number, py: number, moved: boolean) => void) => {
    e.preventDefault();
    stop.current?.();
    const r = root.current?.getBoundingClientRect();
    const ox = r?.left ?? 0, oy = r?.top ?? 0;
    let last = boxOf(w);
    const p = press.current;
    const target = e.currentTarget as Element | null;
    stop.current = trackDrag(
      { clientX: e.clientX, clientY: e.clientY, pointerId: p && target?.contains(p.el) ? p.id : undefined, captureEl: target as unknown as HTMLElement },
      { target: window, raf: (cb) => requestAnimationFrame(cb), caf: (id) => cancelAnimationFrame(id), overlay: domOverlay(document) },
      {
        begin: () => { drag.current = { wid: w.wid, box: last }; setDragging(true); },
        move: (dx, dy, px, py) => {
          last = move(dx, dy, px - ox, py - oy);
          drag.current = { wid: w.wid, box: last };
          apply(w.wid, last);
        },
        end: (dx, dy, px, py, moved) => {
          stop.current = null;
          setPreview(null);
          setDragging(false);
          drag.current = null;
          const was = floatsOf(mRef.current).find((x) => x.wid === w.wid);
          if (moved && was) setHeld({ wid: w.wid, box: last, was });
          end(last, px - ox, py - oy, moved);
        },
      },
      { cursor, slop },
    );
  };
  const release = () => setHeld(null);
  const moved = (w: Win, box: Box, edge: string) => {
    if (!os.shellWinBounds) return release();
    const told = placedBounds(w, box, edge);
    placed.current[w.wid] = { box, told, work };
    void os.shellWinBounds(w.app, w.wid, told).then(() => changed(w.app), (e) => { release(); notify?.(errText(e)); });
  };

  // OS-WINDOWS-1: the window on top of the desktop, a float or the fill main window (one z-order); a float under the fill app is not
  // active, and a press on it raises it. The layer sets no z-index: each float's own z competes with the fill area's (App's window-stack).
  const topWid = topDrawn(m);
  const top = floats.filter(floatShown).find((w) => w.wid === topWid);
  // OS-WINMODE-1: the window's menu switches its presentation (the OS's own os_win_set, under the same rules: the app's list).
  const present = (w: Win, p: Presentation) => void call(w.app, "os_win_set", { wid: w.wid, presentation: p }).catch(() => {});
  const allWins = Object.values(m.wins ?? {}).flat();
  return (
    <div ref={root} className="pointer-events-none absolute inset-0 overflow-hidden" data-testid="float-layer">
      {floats.map((w) => {
        const page = pages[w.app];
        const maximized = w.state === "maximized";
        const floor = presentationOf(w) === "window" ? contentMin(w, work) : {};
        const content = (
          <>
            {w.main && <div ref={slotRef(w.wid)} data-main-slot={w.wid} className="absolute inset-0" style={{ ...floor, pointerEvents: dragging ? "none" : undefined }} />}
            {page && !w.main && (
              <iframe
                ref={(el) => onFrame(w, el)}
                title={w.title || w.app}
                src={floatUrl(page.origin, w.route, w.app, w.wid, page.url)}
                data-float-frame={w.wid}
                className="absolute inset-0 size-full border-0 bg-background"
                style={{ ...floor, pointerEvents: dragging ? "none" : undefined }}
                allow="clipboard-read; clipboard-write"
              />
            )}
          </>
        );
        if (presentationOf(w) !== "window") {
          const parent = parentOf(w, allWins);
          const parentBox = parent?.kind === "float" ? boxOf(parent) : null;
          return (
            <PresentedWindow
              key={w.wid}
              w={w}
              box={presentBox(w, work, parentBox)}
              parentBox={parentBox}
              active={top?.wid === w.wid}
              onClose={() => void call(w.app, "os_win_close", { wid: w.wid }).catch(() => {})}
              onPresent={(p) => present(w, p)}
              onFocus={() => { if (top?.wid !== w.wid) void call(w.app, "os_win_focus", { wid: w.wid }).catch(() => {}); }}
            >
              {content}
            </PresentedWindow>
          );
        }
        const box = boxOf(w);
        return (
          <div
            key={w.wid}
            ref={(el) => { els.current[w.wid] = el; }}
            onPointerDownCapture={(e) => { press.current = { id: e.pointerId, el: e.target as Element }; }}
            data-float={w.wid} data-app={w.app} className={`pointer-events-auto absolute ${floatShown(w) ? "" : "hidden"}`} style={{ left: box.x, top: box.y, width: box.w, height: box.h, zIndex: w.z ?? 0 }}>
            <WindowFrame
              title={w.title || w.app}
              badge={w.badge?.count ?? w.badge?.text}
              active={top?.wid === w.wid}
              maximized={maximized}
              resizeOutset={FLOAT_RESIZE_OUTSET}
              debugZones={debugZones()}
              snapPreview={top?.wid === w.wid && preview ? { x: preview.x - box.x, y: preview.y - box.y, w: preview.w, h: preview.h } : null}
              controls={w.chrome}
              resizable={w.resizable !== false}
              actions={
                menuOf(w).length < 2 && !(os.shellWinPopOut && w.chrome?.popOut !== false) ? undefined : (
                <>
                  <PresentationMenu w={w} onPresent={(p) => present(w, p)} />
                  {os.shellWinPopOut && w.chrome?.popOut !== false && (
                    <ChromeButton label="Pop out to its own window" onClick={() => void os.shellWinPopOut!(w.app, w.wid).then(() => changed(w.app), (e) => notify?.(errText(e)))}>
                      <ExternalLink size={14} />
                    </ChromeButton>
                  )}
                </>
                )
              }
              onFocus={() => { if (top?.wid !== w.wid) void call(w.app, "os_win_focus", { wid: w.wid }).catch(() => {}); }}
              onMinimize={() => void call(w.app, "os_win_minimize", { wid: w.wid }).catch(() => {})}
              onMaximize={() => void call(w.app, maximized ? "os_win_restore" : "os_win_maximize", { wid: w.wid }).catch(() => {})}
              onClose={() => void call(w.app, "os_win_close", { wid: w.wid }).catch(() => {})}
              onDragStart={(e) => {
                const start = boxOf(w);
                // A maximized or snapped float restores to its own size under the pointer once the drag starts (as on Windows).
                const r = root.current?.getBoundingClientRect();
                const base = w.state === "normal" ? start : restoreUnder(start, fitBox(w.bounds ?? start, work, w.minSize), e.clientX - (r?.left ?? 0));
                let zone: string | null = null;
                track(
                  w,
                  e,
                  "default",
                  DRAG_SLOP,
                  (dx, dy, px, py) => {
                    const z = snapZoneAt(px, py, work, SNAP_EDGE);
                    if (z !== zone) { zone = z; setPreview(z ? snapBox(z, work) : null); }
                    return dragBox(base, dx, dy, work);
                  },
                  (b, px, py, didMove) => {
                    if (!didMove) return; // a click on the title bar: nothing moves (a maximized float stays maximized)
                    const z = snapZoneAt(px, py, work, SNAP_EDGE);
                    if (z) void call(w.app, "os_win_snap", { wid: w.wid, zone: z }).catch(release);
                    else moved(w, b, "");
                  },
                );
              }}
              onResizeStart={(edge, e) => {
                const start = boxOf(w);
                const ed = EDGE_OF[edge];
                track(w, e, edgeCursor(ed), 0, (dx, dy) => atLeast(resizeBox(start, ed, dx, dy, work), w.minSize, work), (b, _px, _py, didMove) => { if (didMove) moved(w, b, ed); });
              }}
            >
              {content}
            </WindowFrame>
          </div>
        );
      })}
    </div>
  );
}
