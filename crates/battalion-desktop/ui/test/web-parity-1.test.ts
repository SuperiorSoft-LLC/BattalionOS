// SPDX-License-Identifier: MPL-2.0
// WEB-PARITY-1 (owner 12-12: "Writer window does not minimize maximize"): a browser tab has no OS window, so the OS bar there shows
// no minimize / maximize / close (they could do nothing) and the shell draws no resize edges. The desktop keeps them. The app
// windows themselves keep their full bar (the host opens a fill main window as a float in a browser: battalion-host win_calls).
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { createWebOs, type OsWindow } from "../src/os";
import { ResizeEdges, TitleBar } from "../src/TitleBar";
import type { SocketLike, WebAuth } from "../src/webTransport";

class Quiet implements SocketLike {
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  send() {}
  close() {}
}

const desktopWin: OsWindow = {
  minimize: async () => {},
  toggleMaximize: async () => {},
  close: async () => {},
  startDrag: async () => {},
  startResize: async () => {},
  onMaximized: (cb) => (cb(false), () => {}),
};

const webWin = (): OsWindow => {
  const auth = { session: async () => ({ signedIn: true, login: true }), csrf: () => null, logout: async () => {} } as unknown as WebAuth;
  return createWebOs({ location: { protocol: "http:", host: "127.0.0.1:9", assign: () => {} } as unknown as Location, auth, socket: () => new Quiet() }).window;
};

describe("the OS bar in a browser tab", () => {
  it("the web host says its tab has no window controls; the desktop's window does not say so", () => {
    expect(webWin().controls).toBe(false);
    expect(desktopWin.controls).toBeUndefined();
  });

  it("the desktop bar has minimize, maximize and close; the browser bar has none and is no drag region", () => {
    const desk = renderToStaticMarkup(h(TitleBar, { win: desktopWin, appName: "Writer" }));
    for (const b of ["Minimize", "Maximize", "Close"]) expect(desk).toContain(`aria-label="${b}"`);
    expect(desk).toContain('data-tauri-drag-region="true"');
    const tab = renderToStaticMarkup(h(TitleBar, { win: webWin(), appName: "Writer" }));
    for (const b of ["Minimize", "Maximize", "Close"]) expect(tab).not.toContain(`aria-label="${b}"`);
    expect(tab).toContain("BattalionOS");
    expect(tab).toContain("/ Writer");
  });

  it("the desktop window resizes from its edges; a browser tab has none", () => {
    expect(renderToStaticMarkup(h(ResizeEdges, { win: desktopWin }))).toContain("data-resize");
    expect(renderToStaticMarkup(h(ResizeEdges, { win: webWin() }))).toBe("");
  });
});
