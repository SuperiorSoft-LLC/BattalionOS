// SPDX-License-Identifier: MPL-2.0
// OS-WINMODE-1 (docs/apps/windows.md): a float window drawn in a presentation other than `window`: a modal (centered, a backdrop over
// its parent or the desktop, focus trapped), a sheet (from an edge, same blocking), fullscreen (the work area, a corner bar) or an
// overlay (a small box above everything, no blocking, no focus taken). Drawn with the kit's WindowFrame and ChromeButton only, inside
// the OS (no host popups). A form factor that draws them differently gets a sibling (PresentedWindow.phone.tsx) picked in App.tsx.
import { Layers, X } from "lucide-react";
import { useEffect, useRef, type CSSProperties, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { ChromeButton, tok, WindowFrame } from "../kit/blocks/window-frame";
import { DropdownMenu, DropdownMenuContent, DropdownMenuLabel, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuTrigger } from "../kit/components/dropdown-menu";
import type { Box } from "../kit/lib/geometry";
import { FOCUSABLE, keyOf, spatialNext, trapIndex } from "../../../../packages/app-api/src/focus";
import { blocks, chromeOf, edgeOf, menuOf, onBackKey, presentationOf, PRESENTATION_LABEL, takesFocus, zOf, type Presentation } from "./presentation";
import type { Win } from "./store";

/** The window's menu (the layers button in its bar): the presentations it may switch to on this device. Nothing with fewer than two. */
export function PresentationMenu({ w, onPresent }: { w: Win; onPresent: (p: Presentation) => void }) {
  const items = menuOf(w);
  if (items.length < 2) return null;
  const now = presentationOf(w);
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        aria-label="Presentation"
        title="Presentation"
        data-win-btn="presentation"
        onMouseDown={(e) => e.stopPropagation()}
        style={{ display: "grid", placeItems: "center", width: 40, height: "100%", minHeight: 28, border: 0, padding: 0, background: "transparent", color: "inherit", cursor: "default" }}
        className="focus-visible:outline-2 focus-visible:outline-[var(--bos-win-focus-ring,#f59e0b)]"
      >
        <Layers size={14} />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" data-presentation-menu={w.wid}>
        <DropdownMenuLabel>Show as</DropdownMenuLabel>
        <DropdownMenuRadioGroup value={now} onValueChange={(v) => v !== now && onPresent(v as Presentation)}>
          {items.map((p) => (
            <DropdownMenuRadioItem key={p} value={p} data-presentation-item={p}>
              {PRESENTATION_LABEL[p]}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

const ENTER: Record<string, string> = { modal: "animate-in fade-in zoom-in-95", overlay: "animate-in fade-in", fullscreen: "animate-in fade-in", "sheet-bottom": "animate-in slide-in-from-bottom", "sheet-top": "animate-in slide-in-from-top", "sheet-left": "animate-in slide-in-from-left", "sheet-right": "animate-in slide-in-from-right" };

const px = (b: Box): CSSProperties => ({ left: b.x, top: b.y, width: b.w, height: b.h });

export interface PresentedWindowProps {
  w: Win;
  /** The box it takes (presentation.ts presentBox). */
  box: Box;
  /** A modal's or sheet's parent box: the backdrop covers only it. Null: the whole work area. */
  parentBox: Box | null;
  active: boolean;
  onClose: () => void;
  onPresent: (p: Presentation) => void;
  onFocus: () => void;
  /** No pointer on the content while a drag elsewhere runs. */
  children?: ReactNode;
}

/** The key rules of the shell's part of a presented window (its bar, its box): Back closes a modal or sheet; Tab is trapped in a
 *  modal or sheet; arrows move focus by direction among its parts (a D-pad has nothing else). Keys inside the frame are the page's
 *  (app-api's installDpad sends an unhandled Back to the OS). Exported for the tests. */
export function presentedKey(p: Presentation, e: { key: string; shiftKey?: boolean }, parts: readonly HTMLElement[], at: number, act: { close: () => void; focus: (i: number) => void }): boolean {
  const k = keyOf(e);
  if (!k) return false;
  if (k === "back") {
    if (onBackKey(p) !== "close") return false;
    act.close();
    return true;
  }
  if (k === "tab" || k === "shift-tab") {
    if (!blocks(p)) return false;
    const i = trapIndex(parts.length, at < 0 ? null : at, k === "shift-tab");
    if (i === null) return false;
    act.focus(i);
    return true;
  }
  if (k === "enter") return false;
  const boxes = parts.map((el) => { const r = el.getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height }; });
  const i = spatialNext(boxes, at < 0 ? null : at, k);
  if (i === null) return false;
  act.focus(i);
  return true;
}

export function PresentedWindow({ w, box, parentBox, active, onClose, onPresent, onFocus, children }: PresentedWindowProps) {
  const p = presentationOf(w);
  const chrome = chromeOf(p);
  const boxEl = useRef<HTMLDivElement>(null);
  // Initial focus: a modal, sheet or fullscreen window takes focus when it opens or is switched to (its frame, else its box).
  useEffect(() => {
    if (!takesFocus(p)) return;
    const el = boxEl.current;
    if (!el) return;
    const t = setTimeout(() => (el.querySelector<HTMLElement>("iframe") ?? el).focus(), 0);
    return () => clearTimeout(t);
  }, [p, w.wid]);
  const onKeyDown = (e: ReactKeyboardEvent) => {
    const el = boxEl.current;
    if (!el) return;
    const parts = Array.from(el.querySelectorAll<HTMLElement>(FOCUSABLE));
    const at = parts.findIndex((x) => x === document.activeElement);
    if (presentedKey(p, e, parts, at, { close: onClose, focus: (i) => parts[i]!.focus() })) e.preventDefault();
  };
  const menu = <PresentationMenu w={w} onPresent={onPresent} />;
  const enter = ENTER[p === "sheet" ? `sheet-${edgeOf(w)}` : p] ?? "";
  return (
    <div data-presented={w.wid} data-presentation={p} data-app={w.app} className={`pointer-events-none absolute inset-0 ${w.state === "minimized" ? "hidden" : ""}`} style={{ zIndex: zOf(w) }} onKeyDown={onKeyDown}>
      {blocks(p) && (
        <div
          data-backdrop={w.wid}
          aria-hidden
          className="pointer-events-auto absolute bg-black/45 animate-in fade-in"
          style={parentBox ? px(parentBox) : { inset: 0 }}
          // The backdrop blocks what is under it; a press on it keeps focus in the window.
          onMouseDown={(e) => { e.preventDefault(); onFocus(); boxEl.current?.focus(); }}
        />
      )}
      <div
        ref={boxEl}
        role={blocks(p) ? "dialog" : undefined}
        aria-modal={blocks(p) || undefined}
        aria-label={w.title || w.app}
        tabIndex={-1}
        data-focus-ring
        data-float={w.wid}
        className={`pointer-events-auto absolute outline-none focus-within:outline-2 focus-within:outline-offset-2 ${enter}`}
        style={{ ...px(box), outlineColor: tok("--bos-win-focus-ring") }}
        onMouseDown={() => { if (!active) onFocus(); }}
      >
        {chrome.bar ? (
          <WindowFrame title={w.title || w.app} badge={w.badge?.count ?? w.badge?.text} active={active} controls={{ minimize: false, maximize: false, close: w.chrome?.close !== false }} resizable={false} actions={menu} onClose={onClose} onFocus={onFocus}>
            {children}
          </WindowFrame>
        ) : (
          <>
            <div className="absolute inset-0 bg-background">{children}</div>
            <div data-fullscreen-bar className="absolute right-2 top-2 flex h-8 items-stretch overflow-hidden rounded-md shadow" style={{ background: tok("--bos-win-title-bg"), color: tok("--bos-win-fg") }}>
              {menu}
              <ChromeButton label="Close" danger onClick={onClose}>
                <X size={14} />
              </ChromeButton>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
