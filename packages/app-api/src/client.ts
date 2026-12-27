// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
// APP-API-1: the promise client. Every method is one documented OS call (docs/commands.md); errors are typed (errors.ts).
import { toError } from "./errors";
import type { FsChangedEvent, FsCopy, FsEncoding, FsProgressEvent, FsEntry, FsList, FsRead, FsRoot, FsRootId, FsRootStatusEvent, FsRootsArgs, FsStat, FsWatch, FsWrite } from "./fs.gen";
import type { ActionCall } from "./actions.gen";
import type { OpenWithResult } from "./open.gen";
import type { Transport } from "./transport";
import type { Opened, Presentation, SheetEdge, SnapZone, WinEvent, WindowInfo, WindowPatch, WindowSpec } from "./window.gen";

/** Which backend a client runs on. */
export type BackendKind = "os" | "local" | "remote";

export interface Bos {
  /** `os`: under BattalionOS. `local`: the local backend (a plain browser, tests). `remote` (FS-REMOTE-4): a plain browser
   *  page on a bos-fs-service. */
  readonly backend: BackendKind;
  /** Any call by name (a newer OS call this client does not wrap yet). */
  call<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T>;
  /** Every OS event for this page. Returns the unsubscribe. */
  onEvent(fn: (event: Record<string, unknown>) => void): () => void;
  fs: FsApi;
  store: StoreApi;
  windows: WindowsApi;
  /** A notice on the app's own channel (`notifications`). */
  notify(title: string, text?: string, opts?: { tag?: string; route?: string }): Promise<void>;
  /** PHONE-1: ask the phone to call `number` (`phone.call`). The OS always shows its own confirm sheet ("<app> wants to call
   *  <label> (<number>)"); `onBehalfOf` names who asked (e.g. an agent). `how`: `call` (placed), `dialer` (no call permission:
   *  the phone's dialer opened with the number), `cancelled`. Not on a desktop: refused with `not_available`. */
  phoneCall(number: string, opts?: { label?: string; onBehalfOf?: string }): Promise<PhoneCallResult>;
  /** The app's badge (a count, a short text, or neither to clear it). */
  badge(count?: number, text?: string): Promise<void>;
  /** The person chooses a folder / a file (`files.user`): the path, or null when cancelled. */
  pickFolder(title?: string): Promise<string | null>;
  pickFile(title?: string): Promise<string | null>;
  /** A link in the system browser (`network`): http, https, mailto. */
  openExternal(url: string): Promise<void>;
  /** OPEN-WITH-1: open a file under the OS root in another app. No permission. With `appId` that app (it must declare the
   *  type in its `fileTypes`); else the remembered default for the type, else the person chooses. `opened` is the app, or
   *  null when the person cancelled the chooser. */
  openWith(path: string, appId?: string): Promise<OpenWithResult>;
  /** OPEN-WITH-1: `fn` gets each file handed to this app (a path under the OS root): the ones handed before the page loaded,
   *  then each new one. Without `files.read` the app may read and stat that one file only. Returns the unsubscribe. */
  onOpenFile(fn: (path: string) => void): () => void;
  /** CAL-AGENT-1: run the actions agents ask this app for (declared in app.json `actions`). Each handler gets the call's
   *  arguments; what it returns (or throws) is the agent's answer. The OS has already asked the person for a `write` action,
   *  and opens the app when it is not open. Calls run one at a time, oldest first. Returns the unsubscribe. */
  onAction(handlers: ActionHandlers): () => void;
  /** OS-GAP-NET-1: the app's own records in the OS keystore (`keystore`), the same ones its process part reaches. The page never
   *  sees the passphrase; unlocking happens only in the OS's own sheet. */
  keystore: KeystoreApi;
  /** OS-GAP-NET-1: HTTP(S) requests the OS makes for the app, to origins the person allowed at run time (`net.user-origins`). */
  net: NetApi;
  /** OS-GAP-NET-1: the OS wakes the app every N minutes (`schedule`). */
  schedule: ScheduleApi;
  /** OS-BIN-1: the BattalionOS Path (bos.tools): find a command-line tool by its bare name, or list them all. Every app. */
  tools: ToolsApi;
}

/** OS-GAP-NET-1: the keystore's public state. */
export interface KeystoreStatus { exists: boolean; unlocked: boolean }

export interface KeystoreApi {
  status(): Promise<KeystoreStatus>;
  /** A text value by name (1 to 128 of `A-Z a-z 0-9 . _ - /`), or `undefined` when there is none. Locked: a `locked` error. */
  getText(name: string): Promise<string | undefined>;
  putText(name: string, text: string): Promise<void>;
  get(name: string): Promise<Uint8Array | undefined>;
  put(name: string, bytes: Uint8Array): Promise<void>;
  /** True when it was there. */
  remove(name: string): Promise<boolean>;
  list(): Promise<{ name: string; kind: string }[]>;
  /** Ask the person to unlock (or create) the keystore: the OS shows its own sheet naming the app and `reason`. */
  unlockPrompt(reason?: string): Promise<{ asked: boolean; exists: boolean; unlocked: boolean }>;
  /** Unlocked now, or after asking the person (resolves false when it is still locked after `waitMs`, default 120000). */
  ensureUnlocked(reason?: string, waitMs?: number): Promise<boolean>;
  /** The keystore was created, unlocked or locked (`os_keystore`). Returns the unsubscribe. */
  onChange(fn: (s: KeystoreStatus) => void): () => void;
}

/** OS-GAP-NET-1: one origin the person allowed this app. */
export interface NetGrant { origin: string; localNet: boolean; insecure: boolean; grantedAt: number }
/** OS-GAP-NET-1: the answer of `net.request_origin`. `asked`: the OS showed its prompt (false when already granted, or when
 *  the person refused it a moment ago). */
export interface NetOriginResult { origin: string; granted: boolean; localNet: boolean; insecure: boolean; asked: boolean }
export interface NetRequest {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  /** A text body; or `bodyBase64` for bytes (up to net.maxRequestBytes, 32 MiB); or `bodyFile` (bos.net 1.2). */
  body?: string;
  bodyBase64?: string;
  /** bos.net 1.2: a file in the app's own folder (relative path), streamed as the body (up to net.maxFileBytes). */
  bodyFile?: string;
  timeoutMs?: number;
  /** `text` (default) or `base64` for the response body. */
  as?: "text" | "base64";
  /** bos.net 1.2: write a 2xx answer's body to this file in the app's own folder instead of returning it. */
  saveTo?: string;
}
export interface NetResponse {
  status: number;
  statusText: string;
  /** Lowercase names. */
  headers: Record<string, string>;
  body?: string;
  bodyBase64?: string;
  /** bos.net 1.2: with `saveTo`, the file written and its size; no body then. */
  file?: string;
  size?: number;
  url: string;
}
export interface NetApi {
  /** Ask the person (the OS's own prompt) to let this app reach the origin of `url`. Already granted: answers at once. */
  requestOrigin(url: string, reason?: string): Promise<NetOriginResult>;
  origins(): Promise<NetGrant[]>;
  /** Drop this app's grant for `origin` (or a url on it). */
  forgetOrigin(origin: string): Promise<boolean>;
  /** One request through the OS (no CORS involved). Any status is an answer; a refused origin is an `origin` error. */
  fetch(req: NetRequest): Promise<NetResponse>;
  /** A `fetch`-shaped function over `net.fetch` (text bodies; no redirects followed), for code written against `fetch`. */
  fetcher(): typeof fetch;
  /** The network changed (`os_network`): a good moment to try a sync. Returns the unsubscribe. */
  onNetworkChange(fn: () => void): () => void;
}
export interface ScheduleApi {
  /** Wake this app every `minutes` (os.json `schedule.minMinutes` to `maxMinutes`) as `name` (default `default`). */
  every(minutes: number, name?: string): Promise<void>;
  cancel(name?: string): Promise<boolean>;
  list(): Promise<{ name: string; minutes: number; nextInMs: number }[]>;
  /** `fn` gets the name of each wake (`os_schedule`). Returns the unsubscribe. */
  onWake(fn: (name: string) => void): () => void;
}

/** OS-BIN-1: one tool on the BattalionOS Path. `app`: the app that placed it (tools of the OS tools folder only). `shadowed`:
 *  an earlier folder has one of the same name, so this one never runs by its bare name. */
export interface Tool {
  name: string;
  path: string;
  dir: string;
  app?: string;
  /** The real file a tool of the OS tools folder runs (`<home>/lib/<app>/...`); its entry is a link (a `.cmd` shim on Windows). */
  target?: string;
  shadowed: boolean;
  /** `cli` (a command) or `mcp` (an MCP server an app ships). */
  kind: "cli" | "mcp";
  /** `mcp` only: the transport (`stdio`). */
  transport?: string;
  /** `mcp` only: what starts the server: the resolved program, its arguments, and the variables to set on top of the host's
   *  (`BOS_PATH`, and the BattalionOS Path in front of `PATH`). */
  command?: string;
  args?: string[];
  env?: Record<string, string>;
}
export interface ToolsApi {
  /** The tool a process the OS starts runs for `name` (the first match on the BattalionOS Path); `null` when there is none. */
  find(name: string): Promise<Tool | null>;
  /** The BattalionOS Path (folders in order) and every tool on it; `{kind: "mcp"}` lists the MCP servers with what starts each. */
  list(opts?: { kind?: "cli" | "mcp" }): Promise<{ path: string[]; tools: Tool[] }>;
}

/** PHONE-1: the answer of `os_phone_call`. */
export interface PhoneCallResult {
  placed: boolean;
  how: "call" | "dialer" | "cancelled";
}

/** CAL-AGENT-1: the page's handler of each action it declares, by name. */
export type ActionHandlers = Record<string, (args: unknown, call: ActionCall) => unknown | Promise<unknown>>;

export interface FsApi {
  /** FS-REMOTE-5: the root this api's calls name (`undefined` = the OS's own root, "local"). */
  readonly rootId: FsRootId | undefined;
  /** FS-REMOTE-5: the file roots this page may name (`os_fs_roots`), the OS's own root ("local") first. A remote root's
   *  url and token stay with the OS. PAIR-3: a paired computer is a root of kind "peer" with a `status`; `retry` names one to
   *  reconnect now (Files' "Retry"), and the answer is the list as it is then. */
  roots(opts?: FsRootsArgs): Promise<FsRoot[]>;
  /** PAIR-3: a peer root's status changed (online, offline, ...); told after this page listed roots once. Returns the unsubscribe. */
  onRootStatus(fn: (e: FsRootStatusEvent) => void): () => void;
  /** FS-REMOTE-5: the same api with every call on root `id` (`"local"` or `undefined` = the OS's own root). */
  root(id: FsRootId | undefined): FsApi;
  list(path?: string, opts?: { cursor?: string; limit?: number }): Promise<FsList>;
  /** Every entry of a folder, following the pages (`cursor`). */
  listAll(path?: string): Promise<FsEntry[]>;
  stat(path?: string): Promise<FsStat>;
  read(path: string, opts?: { offset?: number; length?: number; as?: FsEncoding }): Promise<FsRead>;
  /** The whole text file, read in chunks of at most `fs.readMaxBytes`. */
  readText(path: string): Promise<string>;
  /** The whole file as bytes, read in base64 chunks. */
  readBytes(path: string): Promise<Uint8Array>;
  /** FS-REMOTE-3: `append: true` adds `data` at the end of the file (created when missing; not atomic). */
  write(path: string, data: string, opts?: { as?: FsEncoding; overwrite?: boolean; append?: boolean }): Promise<FsWrite>;
  /** FS-REMOTE-3: add text at the end of a file (created when missing). */
  appendText(path: string, text: string): Promise<FsWrite>;
  writeText(path: string, text: string, opts?: { overwrite?: boolean }): Promise<FsWrite>;
  writeBytes(path: string, bytes: Uint8Array, opts?: { overwrite?: boolean }): Promise<FsWrite>;
  mkdir(path: string): Promise<void>;
  /** FS-REMOTE-3: with `toRoot` other than this api's root, a move to that root: copied in chunks, checked, then the source
   *  is deleted. See {@link XferOpts}. */
  rename(from: string, to: string, opts?: XferOpts): Promise<void>;
  /** FS-REMOTE-3: with `toRoot` other than this api's root, a copy to that root, in chunks. See {@link XferOpts}. */
  copy(from: string, to: string, opts?: XferOpts): Promise<FsCopy>;
  /** FS-REMOTE-3: stop a running cross-root copy or move by its `job` id; its call then fails with `cancelled`. */
  cancel(job: string): Promise<void>;
  trash(path: string): Promise<void>;
  delete(path: string, opts?: { recursive?: boolean }): Promise<void>;
  /** Watch a file or folder; `fn` gets its changes. Resolves with the stop function. */
  watch(path: string, fn: (e: FsChangedEvent) => void): Promise<() => Promise<void>>;
}

/** FS-REMOTE-3: a copy or move to another root. */
export interface XferOpts {
  /** The root `to` is on (`"local"` = the OS's own root). Missing or this api's root = the one-step same-root call. */
  toRoot?: FsRootId;
  /** An id for this job (1 to 64 characters, unique among this app's running jobs): it gets progress and can be cancelled.
   *  Made up for you when `onProgress` is given without one. */
  job?: string;
  /** Called with the job's progress (cross-root only). */
  onProgress?: (p: FsProgressEvent) => void;
}

export interface StoreApi {
  /** The value, or `undefined` when the key is not set. */
  get<T = unknown>(key: string): Promise<T | undefined>;
  /** Any JSON value; `null`/`undefined` deletes the key. The whole store is at most `store.maxBytes` (1 MiB by default). */
  set(key: string, value: unknown): Promise<void>;
  /** True when the key was there. */
  delete(key: string): Promise<boolean>;
  /** The keys, sorted, that start with `prefix`. */
  list(prefix?: string): Promise<string[]>;
}

export interface WindowsApi {
  open(spec: WindowSpec): Promise<Opened>;
  close(wid: string): Promise<void>;
  minimize(wid: string): Promise<void>;
  restore(wid: string): Promise<void>;
  maximize(wid: string): Promise<void>;
  focus(wid: string): Promise<void>;
  snap(wid: string, zone: SnapZone): Promise<void>;
  set(wid: string, patch: WindowPatch): Promise<void>;
  /** OS-WINMODE-1 (bos.window 1.1): switch window `wid` to `presentation` (`edge` for a sheet). The OS refuses one the app's
   *  `ui.window.presentations` does not list, or one this device cannot draw, with the reason (docs/apps/windows.md). */
  present(wid: string, presentation: Presentation, opts?: { edge?: SheetEdge }): Promise<void>;
  list(): Promise<WindowInfo[]>;
  /** WINDOW-MODEL-1: this app's main window (opened by the OS from app.json `ui.window`), or undefined while it has none. Minimize,
   *  restore and close it with its wid like any window. */
  main(): Promise<WindowInfo | undefined>;
  onEvent(fn: (e: WinEvent) => void): () => void;
}

/** base64 <-> bytes without Node's Buffer (pages, workers and Node 18+ all have atob/btoa). */
export function toBase64(bytes: Uint8Array): string {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}
export function fromBase64(b64: string): Uint8Array {
  const s = atob(b64);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

function opt(o: Record<string, unknown>): Record<string, unknown> {
  return Object.fromEntries(Object.entries(o).filter(([, v]) => v !== undefined));
}

/** A client over `transport`. `connect()` (index.ts) picks the transport for you. */
export function createBos(transport: Transport, backend: BackendKind = "os"): Bos {
  const call = async <T = unknown>(cmd: string, args: Record<string, unknown> = {}): Promise<T> => {
    try {
      return (await transport.send(cmd, args)) as T;
    } catch (e) {
      throw toError(cmd, e);
    }
  };
  const nothing = async (cmd: string, args: Record<string, unknown>): Promise<void> => {
    await call(cmd, args);
  };

  let jobSeq = 0;
  const makeFs = (root: FsRootId | undefined): FsApi => {
    // `root` rides on every call; "local" and undefined are left out, so the local root's calls are what they were.
    const r = root === undefined || root === "local" ? undefined : root;
    // FS-REMOTE-3: a copy or rename, with `toRoot`/`job` when given; progress events of the job go to `onProgress`.
    const xfer = async <T = unknown>(cmd: string, from: string, to: string, o: XferOpts): Promise<T> => {
      const job = o.job ?? (o.onProgress ? `job-${++jobSeq}-${Date.now().toString(36)}` : undefined);
      const off = o.onProgress
        ? transport.listen((m) => {
            if (m.event === "os_fs_progress" && m.job === job) o.onProgress!(m as unknown as FsProgressEvent);
          })
        : undefined;
      try {
        return await call<T>(cmd, opt({ root: r, from, to, toRoot: o.toRoot, job }));
      } finally {
        off?.();
      }
    };
    const fs: FsApi = {
      rootId: r,
      roots: (o = {}) => call<FsRoot[]>("os_fs_roots", opt({ retry: o.retry })),
      onRootStatus: (fn) =>
        transport.listen((m) => {
          if (m.event === "os_fs_root_status" && typeof m.root === "string") fn(m as unknown as FsRootStatusEvent);
        }),
      root: (id) => makeFs(id),
      list: (path, o = {}) => call<FsList>("os_fs_list", opt({ root: r, path, cursor: o.cursor, limit: o.limit })),
      async listAll(path) {
        const out: FsEntry[] = [];
        let cursor: string | undefined;
        do {
          const page = await fs.list(path, { cursor });
          out.push(...page.entries);
          cursor = page.cursor ?? undefined;
        } while (cursor);
        return out;
      },
      stat: (path) => call<FsStat>("os_fs_stat", opt({ root: r, path })),
      read: (path, o = {}) => call<FsRead>("os_fs_read", opt({ root: r, path, offset: o.offset, length: o.length, as: o.as })),
      async readText(path) {
        let text = "";
        let offset = 0;
        for (;;) {
          const r = await fs.read(path, { offset, as: "text" });
          text += r.data;
          offset = r.offset + r.length;
          if (r.eof || r.length === 0) return text;
        }
      },
      async readBytes(path) {
        const parts: Uint8Array[] = [];
        let offset = 0;
        for (;;) {
          const r = await fs.read(path, { offset, as: "base64" });
          parts.push(fromBase64(r.data));
          offset = r.offset + r.length;
          if (r.eof || r.length === 0) break;
        }
        const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
        let at = 0;
        for (const p of parts) {
          out.set(p, at);
          at += p.length;
        }
        return out;
      },
      write: (path, data, o = {}) => call<FsWrite>("os_fs_write", opt({ root: r, path, data, as: o.as, overwrite: o.overwrite, append: o.append })),
      appendText: (path, text) => fs.write(path, text, { as: "text", append: true }),
      writeText: (path, text, o = {}) => fs.write(path, text, { as: "text", overwrite: o.overwrite }),
      writeBytes: (path, bytes, o = {}) => fs.write(path, toBase64(bytes), { as: "base64", overwrite: o.overwrite }),
      mkdir: (path) => nothing("os_fs_mkdir", opt({ root: r, path })),
      rename: async (from, to, o = {}) => {
        await xfer("os_fs_rename", from, to, o);
      },
      copy: (from, to, o = {}) => xfer<FsCopy>("os_fs_copy", from, to, o),
      cancel: (job) => nothing("os_fs_cancel", { job }),
      trash: (path) => nothing("os_fs_trash", opt({ root: r, path })),
      delete: (path, o = {}) => nothing("os_fs_delete", opt({ root: r, path, recursive: o.recursive })),
      async watch(path, fn) {
        const { watch } = await call<FsWatch>("os_fs_watch", opt({ root: r, path }));
        const off = transport.listen((m) => {
          if (m.event === "os_fs_changed" && m.watch === watch) fn(m as unknown as FsChangedEvent);
        });
        return async () => {
          off();
          await nothing("os_fs_unwatch", opt({ root: r, watch }));
        };
      },
    };
    return fs;
  };
  const fs = makeFs(undefined);

  const store: StoreApi = {
    async get<T = unknown>(key: string): Promise<T | undefined> {
      const v = await call<T | null>("os_store_get", { key });
      return v === null ? undefined : v;
    },
    set: (key, value) => nothing("os_store_set", { key, value: value === undefined ? null : value }),
    delete: (key) => call<boolean>("os_store_delete", { key }),
    list: (prefix) => call<string[]>("os_store_list", opt({ prefix })),
  };

  const windows: WindowsApi = {
    open: (spec) => call<Opened>("os_win_open", spec as unknown as Record<string, unknown>),
    close: (wid) => nothing("os_win_close", { wid }),
    minimize: (wid) => nothing("os_win_minimize", { wid }),
    restore: (wid) => nothing("os_win_restore", { wid }),
    maximize: (wid) => nothing("os_win_maximize", { wid }),
    focus: (wid) => nothing("os_win_focus", { wid }),
    snap: (wid, zone) => nothing("os_win_snap", { wid, zone }),
    set: (wid, patch) => nothing("os_win_set", { wid, ...patch }),
    present: (wid, presentation, opts = {}) => nothing("os_win_set", opt({ wid, presentation, edge: opts.edge })),
    list: () => call<WindowInfo[]>("os_win_list", {}),
    main: async () => (await call<WindowInfo[]>("os_win_list", {})).find((w) => w.main === true),
    onEvent: (fn) =>
      transport.listen((m) => {
        if (m.event !== "os_win" || typeof m.wid !== "string") return;
        const { bos: _b, event: _e, id: _i, ...rest } = m;
        fn(rest as unknown as WinEvent);
      }),
  };

  // OS-GAP-NET-1: the OS capabilities a page reaches (`os_cap_call`).
  const cap = <T = unknown>(cmd: string, args: Record<string, unknown> = {}) => call<T>("os_cap_call", { cmd, args });
  const text = new TextDecoder();
  const enc = new TextEncoder();
  const isNotFound = (e: unknown) => (e as { code?: string } | null)?.code === "not_found";
  const keystore: KeystoreApi = {
    status: () => cap<KeystoreStatus>("keystore.status"),
    async get(name) {
      try {
        return fromBase64((await cap<{ value: string }>("keystore.value_get", { name })).value);
      } catch (e) {
        if (isNotFound(e)) return undefined;
        throw e;
      }
    },
    put: async (name, bytes) => void (await cap("keystore.value_put", { name, value: toBase64(bytes) })),
    getText: async (name) => {
      const b = await keystore.get(name);
      return b === undefined ? undefined : text.decode(b);
    },
    putText: (name, t) => keystore.put(name, enc.encode(t)),
    remove: async (name) => (await cap<{ removed: boolean }>("keystore.remove", { name })).removed,
    list: async () => (await cap<{ names: { name: string; kind: string }[] }>("keystore.list")).names,
    unlockPrompt: (reason) => cap("keystore.unlock_prompt", opt({ reason })),
    async ensureUnlocked(reason, waitMs = 120000) {
      if ((await keystore.status()).unlocked) return true;
      return new Promise<boolean>((resolve) => {
        let done = false;
        const finish = (v: boolean) => {
          if (done) return;
          done = true;
          off();
          clearTimeout(timer);
          resolve(v);
        };
        const off = keystore.onChange((s) => s.unlocked && finish(true));
        const timer = setTimeout(() => void keystore.status().then((s) => finish(s.unlocked), () => finish(false)), waitMs);
        keystore.unlockPrompt(reason).then((r) => r.unlocked && finish(true), () => finish(false));
      });
    },
    onChange: (fn) =>
      transport.listen((m) => {
        if (m.event === "os_keystore") fn({ exists: m.exists === true, unlocked: m.unlocked === true });
      }),
  };
  const net: NetApi = {
    requestOrigin: (url, reason) => cap<NetOriginResult>("net.request_origin", opt({ url, reason })),
    origins: async () => (await cap<{ origins: NetGrant[] }>("net.origins")).origins,
    forgetOrigin: async (origin) => (await cap<{ removed: boolean }>("net.forget_origin", { origin })).removed,
    fetch: (req) => cap<NetResponse>("net.fetch", opt({ ...req })),
    fetcher() {
      return (async (input: RequestInfo | URL, init: RequestInit = {}) => {
        const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
        const headers: Record<string, string> = {};
        new Headers(init.headers ?? (typeof input === "object" && "headers" in input ? input.headers : undefined)).forEach((v, k) => (headers[k] = v));
        if (init.body != null && typeof init.body !== "string") throw new TypeError("net.fetcher sends text bodies only");
        const r = await net.fetch(opt({ url, method: init.method ?? (typeof input === "object" && "method" in input ? input.method : undefined), headers, body: init.body ?? undefined }) as unknown as NetRequest);
        // A Response with these statuses may not carry a body.
        const empty = [101, 103, 204, 205, 304].includes(r.status) || (init.method ?? "GET").toUpperCase() === "HEAD";
        return new Response(empty ? null : (r.body ?? ""), { status: r.status < 200 || r.status > 599 ? 502 : r.status, statusText: r.statusText, headers: r.headers });
      }) as typeof fetch;
    },
    onNetworkChange: (fn) =>
      transport.listen((m) => {
        if (m.event === "os_network") fn();
      }),
  };
  const schedule: ScheduleApi = {
    every: async (minutes, name) => void (await cap("schedule.every", opt({ minutes, name }))),
    cancel: async (name) => (await cap<{ cancelled: boolean }>("schedule.cancel", opt({ name }))).cancelled,
    list: async () => (await cap<{ schedules: { name: string; minutes: number; nextInMs: number }[] }>("schedule.list")).schedules,
    onWake: (fn) =>
      transport.listen((m) => {
        if (m.event === "os_schedule" && typeof m.name === "string") fn(m.name);
      }),
  };

  const tools: ToolsApi = {
    async find(name) {
      try {
        return await cap<Tool>("tools.find", { name });
      } catch (e) {
        if (isNotFound(e)) return null;
        throw e;
      }
    },
    list: (opts) => cap<{ path: string[]; tools: Tool[] }>("tools.list", opts?.kind ? { kind: opts.kind } : {}),
  };

  return {
    backend,
    call,
    keystore,
    net,
    schedule,
    tools,
    onEvent: (fn) => transport.listen(fn),
    fs,
    store,
    windows,
    notify: (title, text, o = {}) => nothing("os_notify", opt({ title, text, tag: o.tag, route: o.route })),
    badge: (count, text) => nothing("os_badge", opt({ count, text })),
    phoneCall: (number, o = {}) => call<PhoneCallResult>("os_phone_call", opt({ number, label: o.label, onBehalfOf: o.onBehalfOf })),
    pickFolder: (title) => call<string | null>("os_pick_folder", opt({ title })),
    pickFile: (title) => call<string | null>("os_pick_file", opt({ title })),
    openExternal: (url) => nothing("os_open_external", { url }),
    openWith: (path, appId) => call<OpenWithResult>("os_open_with", opt({ path, appId })),
    onOpenFile(fn) {
      let live = true;
      // The event only says "there is a file": the paths come from os_open_file_take, so each one is handed over once.
      const take = () =>
        call<string[]>("os_open_file_take", {}).then(
          (paths) => {
            if (live) for (const p of paths) fn(p);
          },
          () => undefined,
        );
      const off = transport.listen((m) => {
        if (m.event === "os_open_file") void take();
      });
      void take();
      return () => {
        live = false;
        off();
      };
    },
    onAction(handlers) {
      let live = true;
      // The event only says "there is a call": the calls come from os_app_action_take, each handed over once; one at a time.
      let chain: Promise<unknown> = Promise.resolve();
      const run = async (c: ActionCall) => {
        const h = Object.prototype.hasOwnProperty.call(handlers, c.action) ? handlers[c.action] : undefined;
        let done: Record<string, unknown>;
        try {
          if (!h) throw new Error(`this app has no handler for '${c.action}'`);
          const result = await h(c.args, c);
          done = { rid: c.rid, ok: true, result: result === undefined ? null : result };
        } catch (e) {
          done = { rid: c.rid, ok: false, error: e instanceof Error ? e.message : String(e) };
        }
        await nothing("os_app_action_done", done).catch(() => undefined);
      };
      const take = () => {
        chain = chain.then(() =>
          call<ActionCall[]>("os_app_action_take", {}).then(
            async (calls) => {
              for (const c of calls) if (live) await run(c);
            },
            () => undefined,
          ),
        );
      };
      const off = transport.listen((m) => {
        if (m.event === "os_app_action") take();
      });
      take();
      return () => {
        live = false;
        off();
      };
    },
  };
}
