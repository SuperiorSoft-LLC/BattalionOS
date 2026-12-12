// SPDX-License-Identifier: MPL-2.0
// OS-WINDOWS-1 (owner 12-02): "If I click on the fill app, it still hides behind other windows." A click inside an app's frame (a
// cross-origin iframe) tells the shell nothing: the shell's window gets `blur` only the first time focus goes into a frame, and nothing
// at all when focus moves from one frame to another (measured in Chromium). So the frame holding focus (`document.activeElement`) is
// checked on blur and on a steady beat, and a frame newly holding it is reported. The shell then raises the window that frame belongs
// to (`frameOwner`).
import { activeFill, type Model, type Win } from "./store";

/** How often the frame holding focus is checked (ms). */
export const FRAME_FOCUS_CHECK_MS = 150;

export interface FrameFocusEnv {
  win: { addEventListener(t: "blur", f: () => void): void; removeEventListener(t: "blur", f: () => void): void; setInterval(f: () => void, ms: number): number; clearInterval(id: number): void };
  doc: { readonly activeElement: Element | null };
}

/** Report each frame that newly holds focus; the returned function stops watching. Checked at once on the shell window's `blur` and
 *  every `everyMs`: focus moved by UI Automation (a screen reader, a test) while the OS window is not the foreground window fires no
 *  `blur` either, yet `document.activeElement` follows it. A check is one property read. */
export function watchFrameFocus(env: FrameFocusEnv, onFrame: (frame: Element) => void, everyMs = FRAME_FOCUS_CHECK_MS): () => void {
  let last: Element | null = null;
  const check = () => {
    const a = env.doc.activeElement;
    if (!a || a.tagName !== "IFRAME") {
      last = null; // back in the shell: the next move into any frame is new
      return;
    }
    if (a === last) return;
    last = a;
    onFrame(a);
  };
  const timer = env.win.setInterval(check, everyMs);
  env.win.addEventListener("blur", check);
  return () => {
    env.win.clearInterval(timer);
    env.win.removeEventListener("blur", check);
  };
}

/** The window a frame (or any element) is drawn in: the float it sits in (a windowed main window is a float too), else the active
 *  fill main window when it sits in the fill area. */
export function frameOwner(m: Model, el: Element): Win | undefined {
  const f = el.closest("[data-float]");
  if (f) return Object.values(m.wins ?? {}).flat().find((w) => w.wid === f.getAttribute("data-float"));
  if (!el.closest('[data-testid="app-area"]')) return undefined;
  const fill = activeFill(m);
  return fill?.kind === "fill" ? fill : undefined;
}
