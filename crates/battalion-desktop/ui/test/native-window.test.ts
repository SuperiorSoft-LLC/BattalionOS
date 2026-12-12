// SPDX-License-Identifier: MPL-2.0
// WM-6: a native window's host page: its identity, and the frame in it speaks for its own app and its own wid only.
import { describe, expect, it, vi } from "vitest";
import { answer } from "../src/frames";
import page from "../src/window.tsx?raw";
import { popInCall, chromeCall, forwardNativeEvents, identity, nativeBackend, NATIVE_FRAME_STYLE, type NativeEventsOs, type NativeOs } from "../src/nativeWindow";

const me = { app: "demo-app", wid: "w-demo-app-3", title: "Chat", origin: "http://127.0.0.1:4100", src: "http://127.0.0.1:4100/session/e7" };

/** A stand-in for hostOs's frame calls: records [command, app, ...args] (the same os_frame_* calls the shell's frames make). */
function fakeOs(calls: unknown[][], openWith: unknown = { opened: "viewer", path: "a.txt" }): NativeOs {
  const rec = (name: string, result: unknown = null) => async (...a: unknown[]) => (calls.push([name, ...a]), result);
  return {
    framePickFolder: rec("os_frame_pick_folder", "C:/picked") as NativeOs["framePickFolder"],
    framePickFile: rec("os_frame_pick_file", "C:/picked.txt") as NativeOs["framePickFile"],
    frameOpenExternal: rec("os_frame_open_external") as NativeOs["frameOpenExternal"],
    frameLoginOpen: rec("os_frame_login_open") as NativeOs["frameLoginOpen"],
    frameLoginClose: rec("os_frame_login_close") as NativeOs["frameLoginClose"],
    frameNotify: rec("os_frame_notify") as NativeOs["frameNotify"],
    frameFs: rec("os_frame_fs", { entries: [] }),
    frameStore: rec("os_frame_store", 7),
    frameOpenWith: rec("os_frame_open_with", openWith) as NativeOs["frameOpenWith"],
    frameOpenFileTake: rec("os_frame_open_file_take", ["a.txt"]) as NativeOs["frameOpenFileTake"],
  };
}

describe("native window host page", () => {
  it("takes only an identity the host could have made", () => {
    expect(identity(me)).toEqual(me);
    expect(identity(null)).toBeNull();
    expect(identity({ ...me, wid: "w-other-3" })).toBeNull();
    expect(identity({ ...me, wid: "w-demo-app-x" })).toBeNull();
    expect(identity({ ...me, src: "https://evil.example/session" })).toBeNull();
  });

  it("the frame learns its wid and its window calls name this window", async () => {
    const calls: [string, unknown][] = [];
    const be = nativeBackend(me, async (cmd, args) => {
      calls.push([cmd, args]);
      return null;
    }, fakeOs([]));
    const child = {};
    const frames = [{ id: me.app, origin: me.origin, window: child, wid: me.wid }];
    const ask = (cmd: string, args?: unknown) => answer(frames, { source: child, origin: me.origin, data: { bos: 1, id: "r1", cmd, args } }, be);

    expect((await ask("os_window_info"))?.message).toEqual({ bos: 1, id: "r1", ok: true, result: { label: "win-demo-app-3", app: "demo-app", wid: "w-demo-app-3" } });
    await ask("os_app_status");
    await ask("os_close_app_window");
    await ask("os_badge", { count: 4 });
    await ask("os_win_snap", { wid: me.wid, zone: "left" });
    expect(calls).toEqual([
      ["os_app_status", { id: "demo-app" }],
      // BOS-WINCHROME-1: the frame's own close is the OS's on this window (no `window` permission), as in main.
      ["os_shell_win", { id: "demo-app", cmd: "os_win_close", args: { wid: me.wid } }],
      ["os_win_set", { wid: me.wid, badge: { count: 4, text: undefined } }],
      ["os_win_snap", { wid: me.wid, zone: "left" }],
    ]);
    // Another app's id in the message is refused; a message from another origin gets nothing.
    expect((await ask("os_win_list", { id: "other" }))?.message).toMatchObject({ ok: false });
    expect(await answer(frames, { source: child, origin: "http://127.0.0.1:9", data: { bos: 1, id: "r2", cmd: "os_win_list" } }, be)).toBeNull();
    // A code scanner is a phone's; a native window is the desktop's.
    expect((await ask("os_scan_code"))?.message).toMatchObject({ ok: false, error: "'os_scan_code' is not available in a native window" });
  });

  it("BOS-WINCHROME-1: the bar of a native window asks as the OS, for this window only, and a refusal is not swallowed", async () => {
    const calls: [string, unknown][] = [];
    const ok = async (cmd: string, args?: Record<string, unknown>) => { calls.push([cmd, args]); return null; };
    for (const cmd of ["os_win_minimize", "os_win_maximize", "os_win_restore", "os_win_close"] as const) await chromeCall(me, ok, cmd);
    expect(calls).toEqual(["os_win_minimize", "os_win_maximize", "os_win_restore", "os_win_close"].map((cmd) => ["os_shell_win", { id: "demo-app", cmd, args: { wid: me.wid } }]));
    const err = vi.spyOn(console, "error").mockImplementation(() => {});
    await expect(chromeCall(me, async () => { throw new Error("refused"); }, "os_win_close")).rejects.toThrow("refused");
    expect(err).toHaveBeenCalled();
    err.mockRestore();
  });

  it("WINDOW-MODEL-2: the frame gets the same app API as a frame in main, always for this window's own app", async () => {
    const calls: unknown[][] = [];
    const be = nativeBackend(me, async () => null, fakeOs(calls));
    const child = {};
    const frames = [{ id: me.app, origin: me.origin, window: child, wid: me.wid }];
    const ask = (cmd: string, args?: unknown) => answer(frames, { source: child, origin: me.origin, data: { bos: 1, id: "r1", cmd, args } }, be);

    // Before WINDOW-MODEL-2 these were refused ("file calls are not available", "not available in a native window").
    expect((await ask("os_fs_list", { path: "" }))?.message).toEqual({ bos: 1, id: "r1", ok: true, result: { entries: [] } });
    await ask("os_fs_mkdir", { path: "New folder" });
    expect((await ask("os_pick_file", { title: "Pick" }))?.message).toMatchObject({ ok: true, result: "C:/picked.txt" });
    await ask("os_pick_folder");
    await ask("os_open_external", { url: "https://example.com" });
    await ask("os_notify", { title: "Hi", text: "there", tag: "t1" });
    await ask("os_login_window_open", { url: "https://login.example" });
    await ask("os_login_window_close");
    expect((await ask("os_store_get", { key: "k" }))?.message).toMatchObject({ ok: true, result: 7 });
    expect((await ask("os_open_with", { path: "a.txt" }))?.message).toMatchObject({ ok: true, result: { opened: "viewer", path: "a.txt" } });
    expect((await ask("os_open_file_take"))?.message).toMatchObject({ ok: true, result: ["a.txt"] });
    expect(calls).toEqual([
      ["os_frame_fs", "demo-app", "os_fs_list", { path: "" }],
      ["os_frame_fs", "demo-app", "os_fs_mkdir", { path: "New folder" }],
      ["os_frame_pick_file", "demo-app", "Pick"],
      ["os_frame_pick_folder", "demo-app", undefined],
      ["os_frame_open_external", "demo-app", "https://example.com"],
      ["os_frame_notify", "demo-app", { title: "Hi", text: "there", tag: "t1" }],
      ["os_frame_login_open", "demo-app", "https://login.example"],
      ["os_frame_login_close", "demo-app"],
      ["os_frame_store", "demo-app", "os_store_get", { key: "k" }],
      ["os_frame_open_with", "demo-app", { path: "a.txt" }],
      ["os_frame_open_file_take", "demo-app"],
    ]);
    // The page can never make the window act for another app: a message naming one is refused before any host call.
    expect((await ask("os_fs_list", { id: "other", path: "" }))?.message).toMatchObject({ ok: false, error: "app 'demo-app' may not act on app 'other'" });
    expect(calls).toHaveLength(11);
  });

  it("WINDOW-MODEL-2: an open-with choice left to the person opens nothing in a native window (the chooser is the shell's)", async () => {
    const be = nativeBackend(me, async () => null, fakeOs([], { choose: [{ id: "a", name: "A", label: "A" }], path: "x.md", ext: "md" }));
    const child = {};
    const r = await answer([{ id: me.app, origin: me.origin, window: child, wid: me.wid }], { source: child, origin: me.origin, data: { bos: 1, id: "r1", cmd: "os_open_with", args: { path: "x.md" } } }, be);
    expect(r?.message).toMatchObject({ ok: true, result: { opened: null, path: "x.md" } });
  });

  it("WINDOW-MODEL-2: the frame call events reach this window's frame only, at its origin", () => {
    const cbs: Record<string, (p: never) => void> = {};
    let offs = 0;
    const on = (k: string) => (cb: (p: never) => void) => ((cbs[k] = cb), () => void offs++);
    const os = { onFrameFsChanged: on("fs"), onOpenFile: on("open"), onFrameLogin: on("login"), onFrameNotifyClick: on("click") } as unknown as NativeEventsOs;
    const child = {};
    const posted: unknown[] = [];
    const off = forwardNativeEvents(os, () => [{ id: me.app, origin: me.origin, window: child, wid: me.wid }], (m) => posted.push(m));
    const fire = (k: string, p: unknown) => cbs[k]!(p as never);
    fire("fs", { id: "demo-app", watch: "w1", path: "a", change: "created" });
    fire("fs", { id: "other", watch: "w1", path: "a", change: "created" });
    fire("open", { id: "demo-app", path: "b.txt" });
    fire("login", { id: "demo-app", url: "https://x.example/cb" });
    fire("login", { id: "demo-app", closed: true });
    fire("click", { id: "demo-app", tag: "t", route: "/r" });
    fire("click", { id: "other", tag: "t", route: "/r" });
    expect(posted).toEqual([
      { to: child, origin: me.origin, message: { bos: 1, event: "os_fs_changed", watch: "w1", path: "a", change: "created" } },
      { to: child, origin: me.origin, message: { bos: 1, event: "os_open_file", path: "b.txt" } },
      { to: child, origin: me.origin, message: { bos: 1, event: "os_login_url", url: "https://x.example/cb" } },
      { to: child, origin: me.origin, message: { bos: 1, event: "os_login_closed" } },
      { to: child, origin: me.origin, message: { bos: 1, event: "os_notify_click", tag: "t", route: "/r" } },
    ]);
    off();
    expect(offs).toBe(4);
  });

  it("WINDOW-MODEL-2: the host page wires the shell's own host calls and events into the frame", () => {
    expect(page).toContain("nativeBackend(me, (cmd, args) => hostOs.invoke(cmd, args), hostOs)");
    expect(page).toContain("forwardNativeEvents(hostOs, entries, post)");
    // BOS-WINCHROME-1: the bar's buttons go through chromeCall (the OS's call), never the app's own os_win_* call.
    expect(page).toContain("chromeCall(me,");
    expect(page).not.toMatch(/invoke\(cmd, \{ wid/);
  });

  it("POPOUT-FIX-2: the app's frame fills the window (not the iframe's default 150px) and its edges resize the window", () => {
    // The WindowFrame content box is a positioned block, not a flex container: the frame must be positioned to fill it.
    expect(NATIVE_FRAME_STYLE).toMatchObject({ position: "absolute", inset: 0, width: "100%", height: "100%" });
    expect(NATIVE_FRAME_STYLE).not.toHaveProperty("flex");
    expect(page).toContain("style={NATIVE_FRAME_STYLE}");
    // Decorations are off: the page starts the native resize from the frame's edge strips.
    expect(page).toMatch(/onResizeStart=\{\(edge\) => void hostOs\.currentWindow\(\)\.startResizeDragging\(edge\)\}/);
  });

  it("WIN-POPIN-1: the bar docks the window back into the OS: os_shell_win_pop_in for its own app and wid, with a button on the bar", async () => {
    const calls: unknown[][] = [];
    const invoke = async (cmd: string, args?: Record<string, unknown>) => (calls.push([cmd, args]), { wid: "w-demo-app-9", kind: "float" });
    await popInCall(me, invoke);
    expect(calls).toEqual([["os_shell_win_pop_in", { id: "demo-app", wid: "w-demo-app-3" }]]);
    await expect(popInCall(me, async () => { throw new Error("refused"); })).rejects.toThrow("refused");
    expect(page).toContain("Dock back into BattalionOS");
    expect(page).toContain("popInCall(me");
  });
});
