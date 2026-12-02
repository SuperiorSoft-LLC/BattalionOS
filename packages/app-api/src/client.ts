// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// APP-API-1: the promise client. Every method is one documented OS call (docs/commands.md); errors are typed (errors.ts).
import { toError } from "./errors";
import type { FsChangedEvent, FsCopy, FsEncoding, FsProgressEvent, FsEntry, FsList, FsRead, FsRoot, FsRootId, FsStat, FsWatch, FsWrite } from "./fs.gen";
import type { ActionCall } from "./actions.gen";
import type { OpenWithResult } from "./open.gen";
import type { Transport } from "./transport";
import type { Opened, SnapZone, WinEvent, WindowInfo, WindowPatch, WindowSpec } from "./window.gen";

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
  /** CM-A9: services this app reaches by name through the OS (`services.connect:<name>`). The OS adds the credential and
   *  makes the call; the page never holds the key or the server's address. */
  services: ServicesApi;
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
}

/** CM-A9: where `bos.services.resolve` found a service. No credential, no internal address. */
export interface ServiceInfo {
  /** The target the call goes to (`this-pc`, a server's id). */
  target: string;
  /** The service's public address (to show or link; calls go through {@link ServicesApi.fetch}). */
  url: string;
  kind?: string;
  healthy: boolean;
}

/** CM-A9: one call through the OS proxy. Credential, cookie, host and framing headers the page sets are dropped. */
export interface ServiceRequest {
  method?: "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE";
  headers?: Record<string, string>;
  body?: string;
}

/** CM-A9: the service's answer: status, headers (no Set-Cookie) and the body as text. */
export interface ServiceResponse {
  status: number;
  headers: Record<string, string>;
  body: string;
}

/** CM-A9 (CLOUD-MANAGER 8.3): `bos.services`. Each call needs `services.connect:<name>` in app.json. A service on more than
 *  one target with none picked fails with `choose_target`. */
export interface ServicesApi {
  resolve(name: string): Promise<ServiceInfo>;
  /** `path` is a path on the service (`/api/posts?limit=5`), never a host. */
  fetch(name: string, path: string, req?: ServiceRequest): Promise<ServiceResponse>;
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
   *  url and token stay with the OS. */
  roots(): Promise<FsRoot[]>;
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
      roots: () => call<FsRoot[]>("os_fs_roots", {}),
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
    list: () => call<WindowInfo[]>("os_win_list", {}),
    main: async () => (await call<WindowInfo[]>("os_win_list", {})).find((w) => w.main === true),
    onEvent: (fn) =>
      transport.listen((m) => {
        if (m.event !== "os_win" || typeof m.wid !== "string") return;
        const { bos: _b, event: _e, id: _i, ...rest } = m;
        fn(rest as unknown as WinEvent);
      }),
  };

  const services: ServicesApi = {
    resolve: (name) => call<ServiceInfo>("os_services_resolve", { name }),
    fetch: (name, path, r = {}) => call<ServiceResponse>("os_services_fetch", opt({ name, path, method: r.method, headers: r.headers, body: r.body })),
  };

  return {
    backend,
    call,
    onEvent: (fn) => transport.listen(fn),
    fs,
    store,
    windows,
    services,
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
