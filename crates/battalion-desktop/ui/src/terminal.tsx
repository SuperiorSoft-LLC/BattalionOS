// SPDX-License-Identifier: MPL-2.0
// BOS-TERM-1: the page of a BattalionOS terminal window `term-<id>`. The OS window bar (WindowFrame, decorations are off) and
// xterm.js on the window's own session: `os_term_attach` gives what it printed so far, `os://term` every chunk after it and the
// exit; keys go back with `os_term_write`, the size in cells with `os_term_resize`. Closing the window ends the program (the host).
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import "../kit/styles.css";
import { WindowFrame, type WindowEdge } from "../kit/blocks/window-frame";
import { hostOs } from "./os";
import { framedByStranger } from "./remoteReady";
import { exitLine, fromBase64 } from "./terminalText";

interface Attached { title: string; backlog: string; exited: boolean; exitCode: number | null }

function TerminalWindow() {
  const host = useRef<HTMLDivElement>(null);
  const [title, setTitle] = useState("Terminal");
  const [maximized, setMaximized] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const t = hostOs;
    const win = t.currentWindow();
    const term = new Terminal({ cursorBlink: true, fontFamily: "Cascadia Mono, Consolas, 'DejaVu Sans Mono', monospace", fontSize: 13, scrollback: 5000, theme: { background: "#0e0f12" }, allowProposedApi: false });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(el);
    let ended = false;
    let lastSize = "";
    const resize = () => {
      try {
        fit.fit();
      } catch {
        return;
      }
      const size = `${term.cols}x${term.rows}`;
      if (size === lastSize || ended) return;
      lastSize = size;
      void t.invoke("os_term_resize", { cols: term.cols, rows: term.rows }).catch(() => {});
    };
    const ended_ = (code: number | null) => {
      if (ended) return;
      ended = true;
      term.write(exitLine(code));
    };
    const offData = term.onData((data) => {
      if (!ended) void t.invoke("os_term_write", { data }).catch(() => {});
    });
    const sub = t.listen("os://term", (payload) => {
      const p = payload as { data?: string; exit?: number | null };
      if (typeof p.data === "string") term.write(fromBase64(p.data));
      if ("exit" in p) ended_(p.exit ?? null);
    });
    // Listen first, then attach: the host hands the backlog and sends every later chunk to this window.
    void sub.then(() =>
      t.invoke("os_term_attach").then(
        (v) => {
          const a = v as Attached;
          setTitle(a.title);
          document.title = a.title;
          if (a.backlog) term.write(fromBase64(a.backlog));
          if (a.exited) ended_(a.exitCode);
          resize();
          term.focus();
        },
        (e) => setError(String(e)),
      ),
    );
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => resize());
    ro?.observe(el);
    const offResized = win.onResized(() => void win.isMaximized().then(setMaximized, () => {}));
    return () => {
      offData.dispose();
      ro?.disconnect();
      void sub.then((un) => un());
      void offResized.then((un) => un());
      term.dispose();
    };
  }, []);

  const w = () => hostOs.currentWindow();
  return (
    <WindowFrame
      title={title}
      maximized={maximized}
      onMinimize={() => void w().minimize()}
      onMaximize={() => void w().toggleMaximize()}
      onClose={() => void w().close()}
      onDragStart={() => void w().startDragging()}
      onResizeStart={(edge) => void w().startResizeDragging(edge)}
    >
      <div style={{ position: "absolute", inset: 0, padding: 6, background: "#0e0f12" }}>
        {error ? <p role="alert" style={{ color: "#fb7185", font: "13px system-ui", margin: 8 }}>{error}</p> : <div ref={host} data-terminal style={{ width: "100%", height: "100%" }} />}
      </div>
    </WindowFrame>
  );
}

if (!framedByStranger()) createRoot(document.getElementById("root")!).render(<TerminalWindow />);
