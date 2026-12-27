// SPDX-License-Identifier: MPL-2.0
// BOS-PROMPT-WIN-1 (owner 2026-12-25): a request that waits for the person (an agent's action, an app's ask, a signature) is a normal
// BattalionOS window, not a modal: movable, resizable, minimizable, no backdrop (the rest of the OS stays usable), and it never takes
// the keyboard focus. Minimized or closed, the request keeps waiting and its taskbar button (PromptDockButton) reopens it. Esc does not
// close it. Requests queue in the same window: its place and size live here, not in the request's component, so the next request opens
// where the person left it.
import { Minus, X } from "lucide-react";
import { useEffect, useRef, useSyncExternalStore, type PointerEvent as RPointerEvent, type ReactNode } from "react";

type Box = { x: number; y: number; w: number; h: number };
type Dock = { active: number; min: boolean; title: string; box: Box | null; last: string };
let dock: Dock = { active: 0, min: false, title: "", box: null, last: "" };
const subs = new Set<() => void>();
const set = (p: Partial<Dock>) => { dock = { ...dock, ...p }; subs.forEach((f) => f()); };
const use = () => useSyncExternalStore((f) => (subs.add(f), () => void subs.delete(f)), () => dock);

const MIN_W = 320;
const MIN_H = 180;
const MARGIN = 8;
const defaultBox = (): Box => {
  const w = Math.min(460, window.innerWidth - 2 * MARGIN);
  const h = Math.min(420, window.innerHeight - 80);
  return { x: Math.max(MARGIN, window.innerWidth - w - 16), y: Math.max(MARGIN, window.innerHeight - h - 64), w, h };
};

/** The window of the request `id`. A request not seen before opens it again (on top, no focus taken); the same one keeps the person's choice. */
export function PromptWindow({ id, title, description, footer, children }: { id: string; title: string; description?: string; footer?: ReactNode; children: ReactNode }) {
  const d = use();
  const el = useRef<HTMLDivElement>(null);
  useEffect(() => {
    set({ active: dock.active + 1, title, ...(dock.last !== id ? { min: false, last: id } : {}) });
    return () => set({ active: dock.active - 1 });
  }, [id]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { if (d.title !== title) set({ title }); }, [title]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    const n = el.current;
    if (!n || typeof ResizeObserver === "undefined") return;
    const ob = new ResizeObserver(() => {
      if (d.min || n.offsetWidth === 0) return;
      const b = dock.box ?? defaultBox();
      if (Math.abs(b.w - n.offsetWidth) > 1 || Math.abs(b.h - n.offsetHeight) > 1) dock = { ...dock, box: { ...b, w: n.offsetWidth, h: n.offsetHeight } };
    });
    ob.observe(n);
    return () => ob.disconnect();
  }, [d.min]);
  const box = d.box ?? defaultBox();
  const drag = (e: RPointerEvent) => {
    if ((e.target as HTMLElement).closest("button")) return;
    const sx = e.clientX, sy = e.clientY, b = dock.box ?? box;
    const move = (m: PointerEvent) => {
      const x = Math.min(Math.max(b.x + m.clientX - sx, MARGIN - b.w + 80), window.innerWidth - 80);
      const y = Math.min(Math.max(b.y + m.clientY - sy, 0), window.innerHeight - 40);
      set({ box: { ...(dock.box ?? b), x, y } });
    };
    const up = () => { window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", up); };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  const hide = () => set({ min: true });
  return (
    <div
      ref={el}
      role="dialog"
      aria-label={title}
      data-prompt-window={id}
      data-minimized={d.min ? "true" : "false"}
      style={{ left: box.x, top: box.y, width: box.w, height: box.h, minWidth: MIN_W, minHeight: MIN_H, resize: "both", display: d.min ? "none" : undefined }}
      className="fixed z-[60] flex max-h-[calc(100vh-3rem)] max-w-[calc(100vw-1rem)] flex-col overflow-hidden rounded-xl border bg-popover text-popover-foreground shadow-2xl"
    >
      <div onPointerDown={drag} className="flex cursor-move select-none items-center gap-2 border-b bg-card px-3 py-2" data-prompt-titlebar>
        <div className="min-w-0 flex-1">
          <div className="truncate text-sm font-semibold">{title}</div>
          {description && <div className="truncate text-xs text-muted-foreground" title={description}>{description}</div>}
        </div>
        <button type="button" onClick={hide} aria-label="Minimize" title="Minimize: the request keeps waiting" className="grid size-7 place-items-center rounded-md hover:bg-muted" data-prompt-minimize><Minus className="size-4" /></button>
        <button type="button" onClick={hide} aria-label="Close" title="Close: the request keeps waiting; reopen it from the taskbar" className="grid size-7 place-items-center rounded-md hover:bg-muted" data-prompt-close><X className="size-4" /></button>
      </div>
      <div className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto p-4">{children}</div>
      {footer && <div className="flex justify-end border-t p-3">{footer}</div>}
    </div>
  );
}

/** The taskbar button of the waiting request: one click shows or hides its window. Nothing while no request waits. */
export function PromptDockButton() {
  const d = use();
  if (d.active <= 0) return null;
  return (
    <button
      type="button"
      onClick={() => set({ min: !dock.min })}
      title={d.min ? `Waiting for you: ${d.title}` : "Minimize the request"}
      className={`max-w-48 truncate rounded-md border px-2 py-1 text-xs hover:bg-muted ${d.min ? "animate-pulse border-warn/60 text-warn" : ""}`}
      data-prompt-dock
      data-minimized={d.min ? "true" : "false"}
    >
      {d.min ? `Waiting: ${d.title}` : d.title}
    </button>
  );
}
