// SPDX-License-Identifier: MPL-2.0
// BOS-EXIT-TASKBAR-1: closing an app's main window ends the app (the host stops it, `win_calls::close_ends_app`), so its button
// goes; minimize keeps it running and on the taskbar; a secondary window's close keeps it. An app running with no window says it
// runs in the background, and its menu ends the app (`os_stop_app`), after which the button is gone.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { hostOs, type InstalledApp } from "../src/os";
import { barItems, initial, type Model, reduce } from "../src/store";
import { AppMenu, Taskbar } from "../src/Taskbar";

const app = (state: string): InstalledApp => ({ id: "infantry-ai", name: "Infantry AI", version: "0.8.17", state }) as InstalledApp;
const opened = (state = "running"): Model => reduce(reduce(initial, { type: "installed-loaded", apps: [app(state)] }), { type: "view-open", id: "infantry-ai" });
const bar = (m: Model, onEnd?: (id: string) => void) =>
  renderToStaticMarkup(createElement(Taskbar, { items: barItems(m), installedIds: ["infantry-ai"], label: () => "Infantry AI", icon: () => null, onOpen: () => {}, onTask: () => {}, onArmory: () => {}, onExit: () => {}, start: false, onStart: () => {}, onEnd }));

afterEach(() => vi.unstubAllGlobals());

describe("an app whose window was closed (BOS-EXIT-TASKBAR-1)", () => {
  it("keeps its button while its process runs, marked as running in the background", () => {
    const closed = reduce(opened(), { type: "view-close", id: "infantry-ai" });
    const [b] = barItems(closed);
    expect(b).toMatchObject({ id: "infantry-ai", running: true, open: false, background: true });
    const html = bar(closed, () => {});
    expect(html).toContain('data-background="true"');
    expect(html).toContain("(running in the background, no window)");
    expect(html).toContain(">background<");
    expect(html).toContain("Right-click to end it.");
  });

  it("is not marked background while its view is open", () => {
    const [b] = barItems(opened());
    expect(b!.background).toBe(false);
    expect(bar(opened(), () => {})).not.toContain("data-background");
  });

  it("has no button once it is ended (stopped, view closed, windows dropped)", () => {
    let m = reduce(opened(), { type: "view-close", id: "infantry-ai" });
    m = reduce(m, { type: "wins-loaded", id: "infantry-ai", wins: [] });
    m = reduce(m, { type: "installed-loaded", apps: [app("stopped")] });
    expect(barItems(m)).toEqual([]);
  });

  it("the button's menu offers End, and says the window is closed when it runs in the background", () => {
    const html = renderToStaticMarkup(createElement(AppMenu, { app: "Infantry AI", background: true, phone: false, onEnd: () => {} }));
    expect(html).toContain("End Infantry AI");
    expect(html).toContain("Infantry AI is running in the background. Its window is closed.");
    expect(renderToStaticMarkup(createElement(AppMenu, { app: "Infantry AI", background: false, phone: false, onEnd: () => {} }))).not.toContain("running in the background");
  });

  it("End stops the app through the host's os_stop_app", async () => {
    const invoke = vi.fn(async () => ({ id: "infantry-ai", state: "stopped" }));
    vi.stubGlobal("__TAURI__", { core: { invoke }, event: { listen: async () => () => {} } });
    await hostOs.stopApp("infantry-ai");
    expect(invoke).toHaveBeenCalledWith("os_stop_app", { id: "infantry-ai" });
  });
});

describe("close ends, minimize keeps (BOS-EXIT-TASKBAR-1 rework)", () => {
  const main = (state = "normal") => ({ wid: "win-infantry-ai-1", app: "infantry-ai", key: "bos:main", main: true, kind: "fill", title: "Infantry AI", state }) as never;
  const pop = { wid: "win-infantry-ai-2", app: "infantry-ai", key: "session.7", kind: "native", title: "Session", state: "normal" } as never;
  const wm = (wins: unknown[], state = "running"): Model => {
    let m = reduce(initial, { type: "wm", on: true });
    m = reduce(m, { type: "installed-loaded", apps: [app(state)] });
    return reduce(m, { type: "wins-loaded", id: "infantry-ai", wins: wins as never });
  };

  it("closing the main window: the host stops the app and the button goes", () => {
    let m = reduce(wm([main()]), { type: "win-closed", id: "infantry-ai", wid: "win-infantry-ai-1" });
    m = reduce(m, { type: "installed-loaded", apps: [app("stopped")] }); // os://app-state from the host's stop
    expect(barItems(m)).toEqual([]);
  });

  it("minimize keeps the app running and on the taskbar", () => {
    const [b] = barItems(wm([main("minimized")]));
    expect(b).toMatchObject({ id: "infantry-ai", running: true });
    expect(b!.main?.minimized).toBe(true);
  });

  it("closing a secondary window keeps the app and its main window", () => {
    const m = reduce(wm([main(), pop]), { type: "win-closed", id: "infantry-ai", wid: "win-infantry-ai-2" });
    const [b] = barItems(m);
    expect(b).toMatchObject({ id: "infantry-ai", running: true });
    expect(b!.main?.wid).toBe("win-infantry-ai-1");
  });
});
