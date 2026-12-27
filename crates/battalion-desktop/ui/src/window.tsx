// SPDX-License-Identifier: MPL-2.0
// OS-WINDOW-1 (WM-6): the host page of a native window `win-<app>-<n>`: the OS-owned WindowFrame bar (it drags the window, so Windows
// snap works with the decorations off) and ONE frame of the app at its route, on the app's own origin.
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import "../kit/styles.css";
import { ChromeButton, WindowFrame, type WindowEdge } from "../kit/blocks/window-frame";
import { ExternalLink } from "lucide-react";
import { winTokens } from "../kit/lib/win-tokens";
import { answer, themeEvents, winEventFor, type FrameEntry } from "./frames";
import { chromeCall, forwardNativeEvents, identity, nativeBackend, NATIVE_FRAME_STYLE, popInCall } from "./nativeWindow";
import { hostOs } from "./os";
import { framedByStranger } from "./remoteReady";

const me = identity((window as unknown as { __BOS_WIN?: unknown }).__BOS_WIN);
const post = (m: { to: unknown; origin: string; message: unknown }) => (m.to as Window).postMessage(m.message, m.origin);

function NativeWindow() {
  const frame = useRef<HTMLIFrameElement>(null);
  const [maximized, setMaximized] = useState(false);
  const entries = (): FrameEntry[] => (me && frame.current ? [{ id: me.app, origin: me.origin, window: frame.current.contentWindow, wid: me.wid }] : []);

  useEffect(() => {
    if (!me) return;
    document.title = me.title || me.app;
    // WINDOW-MODEL-2: the frame's app calls are the shell's own (hostOs, the os_frame_* commands); the host checks the label.
    const be = nativeBackend(me, (cmd, args) => hostOs.invoke(cmd, args), hostOs);
    const onMessage = async (ev: MessageEvent) => {
      const r = await answer(entries(), { source: ev.source, origin: ev.origin, data: ev.data }, be);
      if (r) post(r);
    };
    window.addEventListener("message", onMessage);
    const off = hostOs.listen("os://win", (payload) => {
      const p = payload as { wid?: string; change?: string; state?: unknown };
      if (p.wid === me.wid && p.change === "state") setMaximized(p.state === "maximized");
      const out = winEventFor(entries(), payload);
      if (out) post(out);
    });
    const offEvents = forwardNativeEvents(hostOs, entries, post);
    return () => {
      window.removeEventListener("message", onMessage);
      void off.then((un) => un());
      offEvents();
    };
  }, []);

  if (!me) return null;
  // BOS-WINCHROME-1: the bar's buttons are the OS's (no `window` permission of the app), as on a float or a fill window.
  const call = (cmd: Parameters<typeof chromeCall>[2]) => void chromeCall(me, (c, a) => hostOs.invoke(c, a), cmd).catch(() => {});
  const onLoad = () => {
    const dark = window.matchMedia?.("(prefers-color-scheme: dark)").matches ?? true;
    for (const t of themeEvents(entries(), winTokens(dark))) post(t);
  };
  return (
    <WindowFrame
      title={me.title || me.app}
      maximized={maximized}
      onMinimize={() => call("os_win_minimize")}
      onMaximize={() => call(maximized ? "os_win_restore" : "os_win_maximize")}
      onClose={() => call("os_win_close")}
      actions={
        // WIN-POPIN-1: the way back to the OS (the float of the same key), where pop-out is the way out.
        <ChromeButton label="Dock back into BattalionOS" onClick={() => void popInCall(me, (c, a) => hostOs.invoke(c, a)).catch(() => {})}>
          <ExternalLink size={14} style={{ transform: "scaleX(-1)" }} />
        </ChromeButton>
      }
      onDragStart={() => void hostOs.currentWindow().startDragging()}
      onResizeStart={(edge) => void hostOs.currentWindow().startResizeDragging(edge)}
    >
      <iframe ref={frame} title={me.title || me.app} src={me.src} onLoad={onLoad} style={NATIVE_FRAME_STYLE} />
    </WindowFrame>
  );
}

if (!framedByStranger()) createRoot(document.getElementById("root")!).render(<NativeWindow />);
