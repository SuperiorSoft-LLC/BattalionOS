// SPDX-License-Identifier: MPL-2.0
// The bridge between an app's page (in a frame the shell made) and the OS (docs/commands.md, "The page in a frame"). Pure: no DOM, so
// identity and the allow list are tested without a window.
//
// The page sends `{bos: 1, id: <request id>, cmd, args?}` to its parent. The shell never believes the message about WHO sent it:
// the app is the frame whose window is `event.source`, and the message must come from that frame's own origin. A message from a
// window the shell did not make gets no answer at all. Only today's app commands are served; the rest are refused.

import { osThemeEvent, type OsThemeEvent, type WinTokens } from "../kit/lib/win-tokens";
import { ARMORY_SHELL_COMMANDS, isArmoryShellCommand } from "./armoryRoutes";

/** WM-2 (OS-WINDOW-1): the window calls. The host checks the `window` permission and that a wid is the app's own. */
export const WIN_COMMANDS = ["os_win_open", "os_win_close", "os_win_minimize", "os_win_restore", "os_win_maximize", "os_win_focus", "os_win_snap", "os_win_set", "os_win_list"] as const;
export type WinCommand = (typeof WIN_COMMANDS)[number];

/** FS-API-2: the write side; the host checks `files.write` and every path (both ends of a rename or copy). */
export const FS_WRITE_COMMANDS = ["os_fs_write", "os_fs_mkdir", "os_fs_rename", "os_fs_copy", "os_fs_trash", "os_fs_delete", "os_fs_cancel"] as const;

/** FS-API-1: the file calls (read side) under the OS root. The host checks `files.read` and every path. */
export const FS_COMMANDS = ["os_fs_list", "os_fs_stat", "os_fs_read", "os_fs_watch", "os_fs_unwatch", "os_fs_roots", ...FS_WRITE_COMMANDS] as const;
export type FsCommand = (typeof FS_COMMANDS)[number];

/** APP-API-1: the app's own key/value store. No permission; the store is always the frame's app's own. */
export const STORE_COMMANDS = ["os_store_get", "os_store_set", "os_store_delete", "os_store_list"] as const;
export type StoreCommand = (typeof STORE_COMMANDS)[number];

/** OPEN-WITH-1: hand a file under the OS root to another app (no permission), and take the files handed to this app. */
export const OPEN_COMMANDS = ["os_open_with", "os_open_file_take"] as const;
export type OpenCommand = (typeof OPEN_COMMANDS)[number];

/** CAL-AGENT-1: the app's page takes the action calls agents asked it for, and answers each (no permission: only its own calls). */
export const ACTION_COMMANDS = ["os_app_action_take", "os_app_action_done"] as const;

/** OS-GAP-NET-1: an OS capability call of the page (`keystore.*`, `net.*`, `schedule.*`; the host checks the permission of each). */
export const CAP_COMMANDS = ["os_cap_call"] as const;

/** BOS-ARMORY-APP-1: the Armory app's calls (`os_frame_armory`; the host checks that the frame's app holds `armory.manage` and is
 *  installed signed by the OS key). The same names as `armory_calls.rs` COMMANDS (test/frames.test.ts reads it). */
export const ARMORY_COMMANDS = ["os_armory_list", "os_armory_catalog", "os_armory_install", "os_armory_update", "os_armory_update_later", "os_armory_rollback", "os_armory_remove", "os_armory_set_channel", "os_armory_switch_source", "os_armory_update_local", "os_armory_back_to_release", "os_armory_install_from_folder", "os_armory_local_repos", "os_armory_local_repo_add", "os_armory_local_repo_rename", "os_armory_local_repo_remove", "os_armory_local_repo_link", "os_armory_os_state", "os_armory_os_check", "os_armory_os_set_channel", "os_armory_os_install", "os_armory_open", "os_armory_pc_sources", "os_armory_pc_pair_check", "os_armory_pc_pair", "os_armory_pc_unpair", "os_armory_pc_auto_update", "os_armory_developer_installs"] as const;
export type ArmoryCommand = (typeof ARMORY_COMMANDS)[number];

/** BOS-ARMORY-APP-1: the host events the Armory app hears (`os://armory-progress`, `os://app-state`, `os://os-update`), as page events. */
export type ArmoryEvent = "os_armory_progress" | "os_armory_changed" | "os_armory_os_update" | "os_armory_route" | "os_armory_pc_notices";

/** BOS-ARMORY-APP-1: the apps whose Armory call the host answered in this window: only their frames hear the Armory events. */
export const ARMORY_HOLDERS = new Set<string>();

/** The app commands a page may call from a frame (the `app-*` capability of docs/commands.md), same names and results. */
export const FRAME_COMMANDS = ["os_window_info", "os_app_status", "os_app_health", "os_close_app_window", "os_badge", "os_show_desktop", "os_pick_folder", "os_pick_file", "os_open_external", "os_login_window_open", "os_login_window_close", "os_notify", "os_scan_code", "os_phone_call", ...WIN_COMMANDS, ...FS_COMMANDS, ...STORE_COMMANDS, ...OPEN_COMMANDS, ...ACTION_COMMANDS, ...CAP_COMMANDS, ...ARMORY_COMMANDS, ...ARMORY_SHELL_COMMANDS] as const;
export type FrameCommand = (typeof FRAME_COMMANDS)[number];

/** A frame the shell made: the app it shows, the origin its page has, and its window (null once the frame is gone). `wid` (WM-6):
 *  the frame is the content of native window `wid` (its host page knows it from the window the host made it for). */
export interface FrameEntry { id: string; origin: string; window: unknown; wid?: string }

/** What the shell does for the app of a frame. The app id is always the frame's. */
export interface FrameBackend {
  appStatus(id: string): Promise<unknown>;
  appHealth(id: string): Promise<unknown>;
  badge(id: string, count: number | undefined, text: string | undefined): Promise<void>;
  /** Close = the view ends; the app and its agents go on. */
  close(id: string): void;
  /** Minimize = back to the desktop; the view keeps its state. */
  minimize(id: string): void;
  /** BOS-25: the native calls. The host checks the manifest permission of each (`files.user`, `network`, `login.window`). */
  pickFolder(id: string, title: string | undefined): Promise<string | null>;
  pickFile(id: string, title: string | undefined): Promise<string | null>;
  openExternal(id: string, url: string): Promise<void>;
  loginOpen(id: string, url: string): Promise<void>;
  loginClose(id: string): Promise<void>;
  /** AND-4: a notice on the app's own channel (`notifications`) and a QR code scanned by the OS (`scan.code`). */
  //  BOS-NOTIFY-1: on the desktop a notice inside BattalionOS (OS-NOTIFY-1: a desktop toast and the tray list, never a host toast); `tag` (a repeat replaces it) and `route` (given back on a click, `os_notify_click`).
  notify(id: string, title: string, text: string | undefined, extra?: { tag?: string; route?: string }): Promise<void>;
  scanCode(id: string): Promise<string | null>;
  /** PHONE-1: a phone call (`phone.call`): the OS's own confirm sheet, then the call. Absent = not on this device (the desktop:
   *  "calls are only on the phone"). The answer is `{placed, how: "call" | "dialer" | "cancelled"}`. */
  phoneCall?(id: string, args: { number: string; label?: string; onBehalfOf?: string }): Promise<unknown>;
  /** WM-2: a window call for the app of the frame (`os_frame_win_*`); `args` are the page's. */
  win(id: string, cmd: WinCommand, args: Record<string, unknown>): Promise<unknown>;
  /** FS-API-1: a file call for the app of the frame (`os_frame_fs`); `args` are the page's. Absent = not on this device. */
  fs?(id: string, cmd: FsCommand, args: Record<string, unknown>): Promise<unknown>;
  /** APP-API-1: a store call for the app of the frame (`os_frame_store`). Absent = not on this device. */
  store?(id: string, cmd: StoreCommand, args: Record<string, unknown>): Promise<unknown>;
  /** OPEN-WITH-1: app `id` asks to open a file (`os_open_with`); the chooser, when needed, is the shell's. Absent = not on this device. */
  openWith?(id: string, args: Record<string, unknown>): Promise<unknown>;
  /** OPEN-WITH-1: the files handed to app `id` (`os_open_file_take`). */
  openFileTake?(id: string): Promise<string[]>;
  /** CAL-AGENT-1: the action calls handed to app `id` (`os_app_action_take`) and its answer to one (`os_app_action_done`). */
  actionTake?(id: string): Promise<unknown[]>;
  actionDone?(id: string, args: Record<string, unknown>): Promise<unknown>;
  /** OS-GAP-NET-1: an OS capability call of app `id`'s page (`os_frame_cap`): `cmd` is `keystore.*`, `net.*` or `schedule.*`.
   *  Absent = not on this device. A `net.request_origin` waits for the person on the OS's own sheet. */
  cap?(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** AND-4: the reason a command outside the list is refused, when the device has its own (a phone: starting a program). */
  refusal?(id: string, cmd: string): Promise<string | undefined>;
  /** BOS-ARMORY-APP-1: an Armory call of app `id` (`os_frame_armory`; the host checks `armory.manage`). Absent = not on this device. */
  armory?(id: string, cmd: ArmoryCommand, args: Record<string, unknown>): Promise<unknown>;
  /** ARMORY-PC-1: an Armory call the shell answers itself (armoryRoutes.ts ARMORY_SHELL_COMMANDS: routes, Scan QR, PC notices,
   *  the package picker). Absent = refused like an unknown call. */
  armoryShell?(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** PHONE-UPDATE-SAFE-1: a call of app `id`'s page was answered with `error` (told after the reply is made; never changes it). */
  failed?(id: string, cmd: string, error: string): void;
}

export interface FrameEvent { source: unknown; origin: string; data: unknown }
export type FrameReply = { to: unknown; origin: string; message: { bos: 1; id: string; ok: true; result: unknown } | { bos: 1; id: string; ok: false; error: string } };

/** PHONE-1: the plain answer to `os_phone_call` where there is no phone (the same words as frame_calls.rs PHONE_ONLY). */
export const PHONE_ONLY = "calls are only on the phone [not_available]";

/** WEB-5: the `targetOrigin` to post to a frame at `origin`. A sandbox page (bos-server, `web.appOrigins: sandbox`) has an
 *  opaque origin, `"null"`, which postMessage cannot name: it is posted to `"*"`, and only ever to that frame's own window (every
 *  message here goes to `frame.window`, the window the shell made, never to a window a message names). */
export const postTarget = (origin: string): string => (origin === "null" ? "*" : origin);

const REQUEST_ID = /^[A-Za-z0-9_.:-]{1,64}$/;
const text = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));

/** The answer to one message, or null when the message gets nothing (a window the shell did not make, a frame that left its origin, not a request). */
/** PHONE-UPDATE-SAFE-1: answer a page's request, and tell `be.failed` (when given) which call of which app was answered with an error,
 *  so the shell can see an app that cannot do its work here (the Armory app whose calls are refused). */
export async function answer(frames: readonly FrameEntry[], ev: FrameEvent, be: FrameBackend): Promise<FrameReply | null> {
  const r = await answerOnce(frames, ev, be);
  if (r && !r.message.ok && be.failed) {
    const frame = frames.find((f) => f.window != null && f.window === r.to);
    const cmd = (ev.data as { cmd?: unknown } | null)?.cmd;
    if (frame && typeof cmd === "string") be.failed(frame.id, cmd, r.message.error);
  }
  return r;
}

async function answerOnce(frames: readonly FrameEntry[], ev: FrameEvent, be: FrameBackend): Promise<FrameReply | null> {
  const frame = ev.source == null ? undefined : frames.find((f) => f.window != null && f.window === ev.source);
  if (!frame || ev.origin !== frame.origin) return null;
  const d = ev.data as { bos?: unknown; id?: unknown; cmd?: unknown; args?: unknown } | null;
  if (!d || typeof d !== "object" || d.bos !== 1 || typeof d.id !== "string" || !REQUEST_ID.test(d.id) || typeof d.cmd !== "string") return null;
  const reply = (r: { ok: true; result: unknown } | { ok: false; error: string }): FrameReply => ({ to: frame.window, origin: frame.origin, message: { bos: 1, id: d.id as string, ...r } });
  if (!(FRAME_COMMANDS as readonly string[]).includes(d.cmd)) {
    const why = be.refusal ? await be.refusal(frame.id, d.cmd).catch((e) => text(e)) : undefined;
    return reply({ ok: false, error: why ?? `'${d.cmd}' is not available to an app's page` });
  }
  const args = d.args && typeof d.args === "object" ? (d.args as Record<string, unknown>) : {};
  // Today's app commands name no app or only their own; a page can never act for another one.
  if (args.id !== undefined && args.id !== frame.id) return reply({ ok: false, error: `app '${frame.id}' may not act on app '${String(args.id)}'` });
  try {
    switch (d.cmd as FrameCommand) {
      case "os_window_info":
        return reply({ ok: true, result: frame.wid ? { label: `win-${frame.wid.slice(2)}`, app: frame.id, wid: frame.wid } : { label: `app-${frame.id}`, app: frame.id } });
      case "os_app_status":
        return reply({ ok: true, result: await be.appStatus(frame.id) });
      case "os_app_health":
        return reply({ ok: true, result: await be.appHealth(frame.id) });
      case "os_badge": {
        const count = typeof args.count === "number" ? args.count : undefined;
        const t = typeof args.text === "string" ? args.text : undefined;
        await be.badge(frame.id, count, t);
        return reply({ ok: true, result: null });
      }
      case "os_close_app_window":
        be.close(frame.id);
        return reply({ ok: true, result: null });
      case "os_show_desktop":
        be.minimize(frame.id);
        return reply({ ok: true, result: null });
      case "os_pick_folder":
        return reply({ ok: true, result: await be.pickFolder(frame.id, typeof args.title === "string" ? args.title : undefined) });
      case "os_pick_file":
        return reply({ ok: true, result: await be.pickFile(frame.id, typeof args.title === "string" ? args.title : undefined) });
      case "os_open_external":
        if (typeof args.url !== "string") return reply({ ok: false, error: "os_open_external needs a url" });
        await be.openExternal(frame.id, args.url);
        return reply({ ok: true, result: null });
      case "os_login_window_open":
        if (typeof args.url !== "string") return reply({ ok: false, error: "os_login_window_open needs a url" });
        await be.loginOpen(frame.id, args.url);
        return reply({ ok: true, result: null });
      case "os_login_window_close":
        await be.loginClose(frame.id);
        return reply({ ok: true, result: null });
      case "os_notify":
        if (typeof args.title !== "string") return reply({ ok: false, error: "os_notify needs a title" });
        await be.notify(frame.id, args.title, typeof args.text === "string" ? args.text : typeof args.body === "string" ? args.body : undefined, {
          ...(typeof args.tag === "string" ? { tag: args.tag } : {}),
          ...(typeof args.route === "string" ? { route: args.route } : {}),
        });
        return reply({ ok: true, result: null });
      case "os_scan_code":
        return reply({ ok: true, result: await be.scanCode(frame.id) });
      case "os_phone_call":
        if (!be.phoneCall) return reply({ ok: false, error: PHONE_ONLY });
        if (typeof args.number !== "string") return reply({ ok: false, error: "os_phone_call needs a number [bad_args]" });
        return reply({
          ok: true,
          result: await be.phoneCall(frame.id, {
            number: args.number,
            ...(typeof args.label === "string" ? { label: args.label } : {}),
            ...(typeof args.onBehalfOf === "string" ? { onBehalfOf: args.onBehalfOf } : {}),
          }),
        });
      case "os_win_open":
      case "os_win_close":
      case "os_win_minimize":
      case "os_win_restore":
      case "os_win_maximize":
      case "os_win_focus":
      case "os_win_snap":
      case "os_win_set":
      case "os_win_list":
        return reply({ ok: true, result: (await be.win(frame.id, d.cmd as WinCommand, args)) ?? null });
      case "os_fs_list":
      case "os_fs_stat":
      case "os_fs_read":
      case "os_fs_watch":
      case "os_fs_unwatch":
      case "os_fs_roots":
      case "os_fs_write":
      case "os_fs_mkdir":
      case "os_fs_rename":
      case "os_fs_copy":
      case "os_fs_trash":
      case "os_fs_delete":
      case "os_fs_cancel":
        if (!be.fs) return reply({ ok: false, error: "file calls are not available on this device yet" });
        return reply({ ok: true, result: (await be.fs(frame.id, d.cmd as FsCommand, args)) ?? null });
      case "os_store_get":
      case "os_store_set":
      case "os_store_delete":
      case "os_store_list":
        if (!be.store) return reply({ ok: false, error: "the app store is not available on this device yet" });
        return reply({ ok: true, result: (await be.store(frame.id, d.cmd as StoreCommand, args)) ?? null });
      case "os_open_with":
        if (!be.openWith) return reply({ ok: false, error: "open with is not available on this device yet" });
        if (typeof args.path !== "string") return reply({ ok: false, error: "os_open_with needs a path [bad_args]" });
        return reply({ ok: true, result: await be.openWith(frame.id, { path: args.path, ...(typeof args.appId === "string" ? { appId: args.appId } : {}) }) });
      case "os_open_file_take":
        return reply({ ok: true, result: be.openFileTake ? await be.openFileTake(frame.id) : [] });
      case "os_app_action_take":
        return reply({ ok: true, result: be.actionTake ? await be.actionTake(frame.id) : [] });
      case "os_cap_call":
        if (!be.cap) return reply({ ok: false, error: "the OS capabilities are not available on this device yet [unavailable]" });
        if (typeof args.cmd !== "string") return reply({ ok: false, error: "os_cap_call needs a cmd [bad-args]" });
        return reply({ ok: true, result: (await be.cap(frame.id, args.cmd, args.args && typeof args.args === "object" ? (args.args as Record<string, unknown>) : {})) ?? null });
      case "os_app_action_done":
        if (!be.actionDone) return reply({ ok: false, error: "app actions are not available on this device yet" });
        if (typeof args.rid !== "string" || typeof args.ok !== "boolean") return reply({ ok: false, error: "os_app_action_done needs rid and ok [bad_args]" });
        return reply({ ok: true, result: (await be.actionDone(frame.id, args)) ?? null });
      default: {
        if (isArmoryShellCommand(d.cmd)) {
          if (!be.armoryShell) return reply({ ok: false, error: `'${d.cmd}' is not available on this device yet [unavailable]` });
          return reply({ ok: true, result: (await be.armoryShell(frame.id, d.cmd, args)) ?? null });
        }
        if (!(ARMORY_COMMANDS as readonly string[]).includes(d.cmd)) return reply({ ok: false, error: `'${d.cmd}' is not available to an app's page` });
        if (!be.armory) return reply({ ok: false, error: "the Armory calls are not available on this device yet" });
        const result = (await be.armory(frame.id, d.cmd as ArmoryCommand, args)) ?? null;
        ARMORY_HOLDERS.add(frame.id);
        return reply({ ok: true, result });
      }
    }
  } catch (e) {
    return reply({ ok: false, error: text(e) });
  }
}

/** BOS-25: an event for ONE app's frame (the sign-in window of that app reached an address, or ended). Sent to that frame only, at its origin. */
export function eventFor(frames: readonly FrameEntry[], appId: string, event: "os_login_url" | "os_login_closed" | "os_notify_click", data?: { url: string } | { tag: string | null; route: string | null }): { to: unknown; origin: string; message: Record<string, unknown> } | null {
  const frame = frames.find((f) => f.id === appId && f.window != null);
  return frame ? { to: frame.window, origin: frame.origin, message: { bos: 1, event, ...(data ?? {}) } } : null;
}

/** BOS-ARMORY-APP-1: a host Armory event for the frames of the apps in `holders` only (an app whose Armory call the host
 *  answered, so it holds `armory.manage`): `{bos: 1, event, ...payload}` (a payload that is not an object is `value`). */
export function armoryEventsFor(frames: readonly FrameEntry[], holders: ReadonlySet<string>, event: ArmoryEvent, payload: unknown): { to: unknown; origin: string; message: Record<string, unknown> }[] {
  const body = payload && typeof payload === "object" && !Array.isArray(payload) ? (payload as Record<string, unknown>) : { value: payload ?? null };
  return frames.filter((f) => f.window != null && holders.has(f.id)).map((f) => ({ to: f.window, origin: f.origin, message: { ...body, bos: 1, event } }));
}

/** PHONE-ARMORY-2: the Armory calls of an app's page, on every device whose host serves `os_frame_armory` (the desktop, and the
 *  phone since PHONE-ARMORY-1 registers it). The host checks `armory.manage` and the OS key; absent only where the host has none. */
export function armoryBackend(os: { frameArmory?(id: string, cmd: string, args: Record<string, unknown>): Promise<unknown> }): FrameBackend["armory"] {
  const f = os.frameArmory;
  return f ? (id, cmd, args) => f(id, cmd, args) : undefined;
}

/** PHONE-ARMORY-2: events addressed to frame windows, as replies to the slots that show them (a phone's app page runs in a slot,
 *  whose window token is the frame's `window`). An event for a window no frame owns is dropped. */
export function slotReplies(frames: readonly FrameEntry[], rs: readonly { to: unknown; message: Record<string, unknown> }[]): { id: string; message: Record<string, unknown> }[] {
  const out: { id: string; message: Record<string, unknown> }[] = [];
  for (const r of rs) {
    const owner = frames.find((f) => f.window != null && f.window === r.to);
    if (owner) out.push({ id: owner.id, message: r.message });
  }
  return out;
}

/** FS-API-2: the apps whose frame was in `before` and is gone in `after` (their file watches are dropped). */
export function closedFrames(before: readonly string[], after: readonly string[]): string[] {
  const now = new Set(after);
  return before.filter((id) => !now.has(id));
}

/** FS-API-1: the host's `os://frame-fs-changed` event (`{id, watch, path, change}`; FS-REMOTE-2: `root` on a remote root's; PAIR-3: `{id, root, status}` when a peer root's status changes) for the frame of app `id` only, without `id`. */
export function fsEventFor(frames: readonly FrameEntry[], payload: unknown): { to: unknown; origin: string; message: Record<string, unknown> } | null {
  const p = payload as Record<string, unknown> | null;
  if (!p || typeof p !== "object" || typeof p.id !== "string") return null;
  // FS-REMOTE-3: a cross-root job's progress (`{id, job, progress}`) rides the same channel, as `os_fs_progress`.
  if (typeof p.job === "string" && p.progress && typeof p.progress === "object") {
    const pf = frames.find((f) => f.id === p.id && f.window != null);
    return pf ? { to: pf.window, origin: pf.origin, message: { bos: 1, event: "os_fs_progress", job: p.job, ...(p.progress as Record<string, unknown>) } } : null;
  }
  // PAIR-3: a peer root's status changed (`{id, root, status}`): the Files sidebar shows Offline at once.
  if (typeof p.root === "string" && typeof p.status === "string" && typeof p.watch !== "string") {
    const sf = frames.find((f) => f.id === p.id && f.window != null);
    return sf ? { to: sf.window, origin: sf.origin, message: { bos: 1, event: "os_fs_root_status", root: p.root, status: p.status } } : null;
  }
  if (typeof p.watch !== "string") return null;
  const frame = frames.find((f) => f.id === p.id && f.window != null);
  return frame ? { to: frame.window, origin: frame.origin, message: { bos: 1, event: "os_fs_changed", watch: p.watch, ...(typeof p.root === "string" ? { root: p.root } : {}), path: p.path ?? null, change: p.change ?? null } } : null;
}

/** OPEN-WITH-1: the host's `os://open-file` event (`{id, path}`) for the frame of app `id` only: `{bos:1, event:"os_open_file", path}`. */
export function openFileEventFor(frames: readonly FrameEntry[], payload: unknown): { to: unknown; origin: string; message: Record<string, unknown> } | null {
  const p = payload as Record<string, unknown> | null;
  if (!p || typeof p !== "object" || typeof p.id !== "string" || typeof p.path !== "string") return null;
  const frame = frames.find((f) => f.id === p.id && f.window != null);
  return frame ? { to: frame.window, origin: frame.origin, message: { bos: 1, event: "os_open_file", path: p.path } } : null;
}

/** CAL-AGENT-1: the host's `os://app-action` event (`{id}`) for the frame of app `id` only: `{bos:1, event:"os_app_action"}`. */
export function appActionEventFor(frames: readonly FrameEntry[], payload: unknown): { to: unknown; origin: string; message: Record<string, unknown> } | null {
  const p = payload as Record<string, unknown> | null;
  if (!p || typeof p !== "object" || typeof p.id !== "string") return null;
  const frame = frames.find((f) => f.id === p.id && f.window != null);
  return frame ? { to: frame.window, origin: frame.origin, message: { bos: 1, event: "os_app_action" } } : null;
}

/** WM-2: the host's `os://win` event (`{bos:1, event:"os_win", id, wid, change, ...}`) for the frame of app `id` only, without `id`. */
export function winEventFor(frames: readonly FrameEntry[], payload: unknown): { to: unknown; origin: string; message: Record<string, unknown> } | null {
  const p = payload as Record<string, unknown> | null;
  if (!p || typeof p !== "object" || p.event !== "os_win" || typeof p.id !== "string" || typeof p.wid !== "string") return null;
  const { id, ...rest } = p;
  const frame = frames.find((f) => f.id === id && f.window != null);
  return frame ? { to: frame.window, origin: frame.origin, message: { ...rest, bos: 1, event: "os_win" } } : null;
}

/** SVC-APP-2: the OS session locked or unlocked (`os://session`): `{bos: 1, event: "os_session", locked}` for every app frame that
 *  has a window. No permission: it says nothing about any app. */
export function sessionEvents(frames: readonly FrameEntry[], locked: boolean): { to: unknown; origin: string; message: Record<string, unknown> }[] {
  return frames.filter((f) => f.window != null).map((f) => ({ to: f.window, origin: f.origin, message: { bos: 1, event: "os_session", locked } }));
}

/** SOURCES-LIVE-1: where apps come from changed (`os://sources-changed`, `{what, sources, updates}`): `{bos: 1, event:
 *  "os_sources_changed", what, sources, updates}` for every app frame that has a window. An app that shows a catalog or update
 *  state reads the OS again; none polls on its own. No permission: it names sources and versions, never an app's data. */
export function sourcesEvents(frames: readonly FrameEntry[], change: unknown): { to: unknown; origin: string; message: Record<string, unknown> }[] {
  const c = change && typeof change === "object" ? (change as Record<string, unknown>) : {};
  const message = { what: c.what ?? [], sources: c.sources ?? [], updates: c.updates ?? [], bos: 1, event: "os_sources_changed" };
  return frames.filter((f) => f.window != null).map((f) => ({ to: f.window, origin: f.origin, message }));
}

/** OS-GAP-NET-1: the host's `os://app-wake` (`{id, name}`): app `id`'s schedule is due. To that app's frames only:
 *  `{bos: 1, event: "os_schedule", name}`. */
export function wakeEventsFor(frames: readonly FrameEntry[], payload: unknown): { to: unknown; origin: string; message: Record<string, unknown> }[] {
  const p = payload as Record<string, unknown> | null;
  if (!p || typeof p !== "object" || typeof p.id !== "string" || typeof p.name !== "string") return [];
  return frames.filter((f) => f.id === p.id && f.window != null).map((f) => ({ to: f.window, origin: f.origin, message: { bos: 1, event: "os_schedule", name: p.name } }));
}

/** OS-GAP-NET-1: the keystore was created, unlocked or locked (`os://keystore`): `{bos: 1, event: "os_keystore", exists, unlocked}`
 *  for every app frame (the page's `keystore.*` calls answer `locked` until it is unlocked; process parts hear `keystore`). Public
 *  state only, the same every process part hears. */
export function keystoreEvents(frames: readonly FrameEntry[], s: unknown): { to: unknown; origin: string; message: Record<string, unknown> }[] {
  const v = (s && typeof s === "object" ? s : {}) as Record<string, unknown>;
  const message = { bos: 1, event: "os_keystore", exists: v.exists === true, unlocked: v.unlocked === true };
  return frames.filter((f) => f.window != null).map((f) => ({ to: f.window, origin: f.origin, message }));
}

/** OS-GAP-NET-1: the network changed (`os://network`): `{bos: 1, event: "os_network", changed: true}` for every app frame that has a
 *  window. No permission: it says nothing about any app. */
export function networkEvents(frames: readonly FrameEntry[]): { to: unknown; origin: string; message: Record<string, unknown> }[] {
  return frames.filter((f) => f.window != null).map((f) => ({ to: f.window, origin: f.origin, message: { bos: 1, event: "os_network", changed: true } }));
}

/** WM-4: the `os_theme` event for every app frame that has a window (sent at start, on a frame load and on a light/dark change). */
export function themeEvents(frames: readonly FrameEntry[], tokens: WinTokens): { id: string; to: unknown; origin: string; message: OsThemeEvent }[] {
  return frames.filter((f) => f.window != null).map((f) => ({ id: f.id, to: f.window, origin: f.origin, message: osThemeEvent(tokens) }));
}
