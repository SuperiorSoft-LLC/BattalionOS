// SPDX-License-Identifier: MPL-2.0
// OS-WINDOW-1 (WM-6): the pure half of a native window's host page (window.html). The window was made for one app and one wid
// (`window.__BOS_WIN`, set by the host before the page runs); its frame speaks to the OS through the same bridge as the frames in
// `main` (frames.ts `answer`), and the window calls go to the host as `os_win_*` from this window (the host names the app from the
// label `win-<app>-<n>`, never from the message).

import { appActionEventFor, armoryEventsFor, ARMORY_HOLDERS, eventFor, fsEventFor, keystoreEvents, networkEvents, openFileEventFor, sourcesEvents, wakeEventsFor, WIN_COMMANDS, type FrameBackend, type FrameEntry, type WinCommand } from "./frames";
import type { Os } from "./os";

/** What the host put in the page (`native::host_script`). */
export interface NativeIdentity { app: string; wid: string; title: string; origin: string; src: string }

/** The identity, or null when the page was not opened by the host as a native window (then it shows nothing). */
export function identity(v: unknown): NativeIdentity | null {
  const o = v as Record<string, unknown> | null;
  if (!o || typeof o !== "object") return null;
  if (!["app", "wid", "title", "origin", "src"].every((k) => typeof o[k] === "string")) return null;
  const { app, wid, origin, src } = o as unknown as NativeIdentity;
  const n = wid.startsWith(`w-${app}-`) ? wid.slice(app.length + 3) : "";
  if (!/^[0-9]+$/.test(n) || !src.startsWith(`${origin}/`)) return null;
  return o as unknown as NativeIdentity;
}

/** POPOUT-FIX-2: the app's frame fills the WindowFrame content box (positioned, like a float's frame). The content box is not a
 *  flex container, so `flex: 1` gave the iframe its default 150px height: only a strip of the app drew. */
export const NATIVE_FRAME_STYLE = { position: "absolute", inset: 0, width: "100%", height: "100%", border: 0 } as const;

type Invoke =(cmd: string, args?: Record<string, unknown>) => Promise<unknown>;

const notHere = (cmd: string) => () => Promise.reject(new Error(`'${cmd}' is not available in a native window`));

/** WINDOW-MODEL-2: the host's frame calls a native window's page reaches, the SAME ones the shell's frames reach (os.ts, the
 *  `os_frame_*` commands). The host checks that the window speaks for its own app (`access::authorize_frame`) and the app's
 *  manifest permission, exactly as for a frame in `main`. */
export type NativeOs = Pick<Os, "framePickFolder" | "framePickFile" | "frameOpenExternal" | "frameLoginOpen" | "frameLoginClose" | "frameNotify" | "frameFs" | "frameStore" | "frameOpenWith" | "frameOpenFileTake" | "frameActionTake" | "frameActionDone" | "frameArmory" | "frameCap">;

/** The host commands behind [NativeOs], granted to `win-*` by capabilities/native.json (checked by tests/commands_frozen.rs). */
export const NATIVE_FRAME_CALLS = ["os_frame_pick_folder", "os_frame_pick_file", "os_frame_open_external", "os_frame_login_open", "os_frame_login_close", "os_frame_notify", "os_frame_fs", "os_frame_store", "os_frame_open_with", "os_frame_open_file_take", "os_frame_action_take", "os_frame_action_done", "os_frame_armory", "os_frame_cap"] as const;

/** BOS-WINCHROME-1: a bar call on native window `me` (Minimize, Maximize / Restore, Close, and the frame's own close / minimize).
 *  It is the OS's call (`os_shell_win`, as the float and fill bars), on this window only, so it needs no `window` permission of the
 *  app: every app's window has these by default. A refusal is logged, never swallowed. */
export function chromeCall(me: NativeIdentity, invoke: Invoke, cmd: "os_win_minimize" | "os_win_maximize" | "os_win_restore" | "os_win_close" | "os_win_focus"): Promise<unknown> {
  return invoke("os_shell_win", { id: me.app, cmd, args: { wid: me.wid } }).catch((e) => {
    console.error(`${cmd} on ${me.wid} failed:`, e);
    throw e;
  });
}

/** WIN-POPIN-1: "Dock back into BattalionOS": this window closes and the app's float of the same key, route and size opens in the OS
 *  (`os_shell_win_pop_in`, the mirror of pop-out). The host accepts it from this window for its own wid only. A refusal is logged. */
export function popInCall(me: NativeIdentity, invoke: Invoke): Promise<unknown> {
  return invoke("os_shell_win_pop_in", { id: me.app, wid: me.wid }).catch((e) => {
    console.error(`dock back of ${me.wid} failed:`, e);
    throw e;
  });
}

/** The bridge backend of the frame in native window `me`. Closing or minimizing the content acts on this window. The app calls go
 *  through `os`, the same host calls as the shell's frames (no second copy of the API). */
export function nativeBackend(me: NativeIdentity, invoke: Invoke, os: NativeOs): FrameBackend {
  return {
    // POPOUT-1: the frame finds its daemon like a frame in `main` (its own app only; the host checks the label).
    appStatus: () => invoke("os_app_status", { id: me.app }),
    appHealth: () => invoke("os_app_health", { id: me.app }),
    badge: async (_id, count, text) => {
      await invoke("os_win_set", { wid: me.wid, badge: count === undefined && text === undefined ? null : { count, text } });
    },
    close: () => void chromeCall(me, invoke, "os_win_close").catch(() => {}),
    minimize: () => void chromeCall(me, invoke, "os_win_minimize").catch(() => {}),
    // WINDOW-MODEL-2: the app id is always this window's app (`answer` already refused a message naming another one).
    pickFolder: (_id, title) => os.framePickFolder(me.app, title),
    pickFile: (_id, title) => os.framePickFile(me.app, title),
    openExternal: (_id, url) => os.frameOpenExternal(me.app, url),
    loginOpen: (_id, url) => os.frameLoginOpen(me.app, url),
    loginClose: () => os.frameLoginClose(me.app),
    notify: (_id, title, text, extra) => os.frameNotify(me.app, { title, ...(text !== undefined ? { text } : {}), ...extra }),
    // A code scanner is a phone's; native windows are the desktop's (as in `main` on the desktop).
    scanCode: notHere("os_scan_code"),
    win: (_id, cmd: WinCommand, args) => ((WIN_COMMANDS as readonly string[]).includes(cmd) ? invoke(cmd, args) : Promise.reject(new Error(`'${cmd}' is not a window call`))),
    fs: (_id, cmd, args) => os.frameFs(me.app, cmd, args),
    store: os.frameStore ? (_id, cmd, args) => os.frameStore!(me.app, cmd, args) : undefined,
    // OPEN-WITH-1: the host opens the named app or the remembered default; the chooser is the shell's, so a choice left to the
    // person opens nothing here (the page is told `{opened: null}`, as when the person cancels the chooser).
    openWith: os.frameOpenWith
      ? async (_id, args) => {
          const r = await os.frameOpenWith!(me.app, args);
          return "choose" in r ? { opened: null, path: r.path } : r;
        }
      : undefined,
    openFileTake: os.frameOpenFileTake ? () => os.frameOpenFileTake!(me.app) : undefined,
    actionTake: os.frameActionTake ? () => os.frameActionTake!(me.app) : undefined,
    actionDone: os.frameActionDone ? (_id, args) => os.frameActionDone!(me.app, args) : undefined,
    // BOS-ARMORY-APP-1: the Armory app popped out keeps its calls (the host checks armory.manage for this window's app).
    armory: os.frameArmory ? (_id, cmd, args) => os.frameArmory!(me.app, cmd, args) : undefined,
    // OS-GAP-NET-1: keystore.*, net.*, schedule.* of this window's app (the host checks its permissions).
    cap: os.frameCap ? (_id, cmd, args) => os.frameCap!(me.app, cmd, args) : undefined,
  };
}

/** WINDOW-MODEL-2: the host events of the frame calls (`os_fs_changed`/`os_fs_progress`, `os_open_file`, `os_login_url`/
 *  `os_login_closed`, `os_notify_click`), told to this window's frame by the same routers as in `main` (frames.ts): only the frame
 *  of the event's app gets it, at its origin. Returns the unsubscribe. */
export type NativeEventsOs = Pick<Os, "onFrameFsChanged" | "onOpenFile" | "onAppAction" | "onFrameLogin" | "onFrameNotifyClick" | "onArmoryEvent" | "onSourcesChanged" | "onAppWake" | "onNetwork" | "keystore">;
type Post = (m: { to: unknown; origin: string; message: unknown }) => void;
export function forwardNativeEvents(os: NativeEventsOs, entries: () => FrameEntry[], post: Post): () => void {
  const send = (m: { to: unknown; origin: string; message: unknown } | null) => void (m && post(m));
  const offs = [
    os.onFrameFsChanged((p) => send(fsEventFor(entries(), p))),
    os.onOpenFile?.((p) => send(openFileEventFor(entries(), p))) ?? (() => {}),
    os.onAppAction?.((p) => send(appActionEventFor(entries(), p))) ?? (() => {}),
    os.onFrameLogin((e) => send(e.closed ? eventFor(entries(), e.id, "os_login_closed") : e.url ? eventFor(entries(), e.id, "os_login_url", { url: e.url }) : null)),
    os.onFrameNotifyClick((e) => send(eventFor(entries(), e.id, "os_notify_click", { tag: e.tag ?? null, route: e.route ?? null }))),
    os.onArmoryEvent?.((ev, p) => armoryEventsFor(entries(), ARMORY_HOLDERS, ev, p).forEach(send)) ?? (() => {}),
    // SOURCES-LIVE-1: a popped-out app hears where apps come from changed, as in the OS window.
    os.onSourcesChanged?.((c) => sourcesEvents(entries(), c).forEach(send)) ?? (() => {}),
    // OS-GAP-NET-1: its schedule wakes and the network changes reach a popped-out app too.
    os.onAppWake?.((e) => wakeEventsFor(entries(), e).forEach(send)) ?? (() => {}),
    os.onNetwork?.(() => networkEvents(entries()).forEach(send)) ?? (() => {}),
    os.keystore?.onChange((s) => keystoreEvents(entries(), s).forEach(send)) ?? (() => {}),
  ];
  return () => offs.forEach((off) => off());
}
