// SPDX-License-Identifier: MPL-2.0
// BOS-EXIT-TASKBAR-1: closing an app's window leaves an app with a process running (e.g. an app's daemon goes on), so its taskbar
// button stays: it is real, not stale. The button says it runs in the background, and its menu ends the app (`os_stop_app`), after
// which the button is gone.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { hostOs, type InstalledApp } from "../src/os";
import { barItems, initial, type Model, reduce } from "../src/store";
import { AppMenu, Taskbar } from "../src/Taskbar";

const app = (state: string): InstalledApp => ({ id: "sample-app", name: "Sample App", version: "0.8.17", state }) as InstalledApp;
const opened = (state = "running"): Model => reduce(reduce(initial, { type: "installed-loaded", apps: [app(state)] }), { type: "view-open", id: "sample-app" });
const bar = (m: Model, onEnd?: (id: string) => void) =>
  renderToStaticMarkup(createElement(Taskbar, { items: barItems(m), installedIds: ["sample-app"], label: () => "Sample App", icon: () => null, onOpen: () => {}, onTask: () => {}, onArmory: () => {}, onExit: () => {}, start: false, onStart: () => {}, onEnd }));

afterEach(() => vi.unstubAllGlobals());

describe("an app whose window was closed (BOS-EXIT-TASKBAR-1)", () => {
  it("keeps its button while its process runs, marked as running in the background", () => {
    const closed = reduce(opened(), { type: "view-close", id: "sample-app" });
    const [b] = barItems(closed);
    expect(b).toMatchObject({ id: "sample-app", running: true, open: false, background: true });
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
    let m = reduce(opened(), { type: "view-close", id: "sample-app" });
    m = reduce(m, { type: "wins-loaded", id: "sample-app", wins: [] });
    m = reduce(m, { type: "installed-loaded", apps: [app("stopped")] });
    expect(barItems(m)).toEqual([]);
  });

  it("the button's menu offers End, and says the window is closed when it runs in the background", () => {
    const html = renderToStaticMarkup(createElement(AppMenu, { app: "Sample App", background: true, phone: false, onEnd: () => {} }));
    expect(html).toContain("End Sample App");
    expect(html).toContain("Sample App is running in the background. Its window is closed.");
    expect(renderToStaticMarkup(createElement(AppMenu, { app: "Sample App", background: false, phone: false, onEnd: () => {} }))).not.toContain("running in the background");
  });

  it("End stops the app through the host's os_stop_app", async () => {
    const invoke = vi.fn(async () => ({ id: "sample-app", state: "stopped" }));
    vi.stubGlobal("__TAURI__", { core: { invoke }, event: { listen: async () => () => {} } });
    await hostOs.stopApp("sample-app");
    expect(invoke).toHaveBeenCalledWith("os_stop_app", { id: "sample-app" });
  });
});
