// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// FS-REMOTE-4: the remote backend. A page in a plain browser (no OS frame) talks straight to a bos-fs-service
// (tools/fs-service): POST /v1/call for each os_fs_* call and an SSE stream from POST /v1/watch per watch. The service
// answers in the OS's own `... [code]` form, so the client's typed errors are the same as under the OS.
// roots() is that one remote root. The store is kept in the page (localStorage when given, else memory); a notice or a
// badge does nothing; any other OS call is refused with "not available: the page is not in the OS".
// The token stays in this object (memory) unless the caller saves it with `saveRemote(..., {remember: true})`.
import { localTransport } from "./local";
import type { Transport } from "./transport";
import { Refusal } from "./errors";

export interface RemoteOptions {
  /** The service's base url, e.g. `http://127.0.0.1:47310`. */
  url: string;
  /** The service's bearer token. */
  token: string;
  /** The root's name in roots() (default "Remote"). */
  label?: string;
  /** Where the store is kept between reloads (e.g. `localStorage`); in memory without one. */
  storage?: Pick<Storage, "getItem" | "setItem">;
  /** The store key; one per app when several share an origin. */
  storageKey?: string;
  /** Fail a call with no answer after this many ms (0 = wait). Default 30000. */
  timeoutMs?: number;
  /** The fetch to use (tests). Default: the global fetch. */
  fetch?: typeof fetch;
}

/** The id of the one root a remote backend has. */
export const REMOTE_ROOT_ID = "remote";

const NOT_IN_OS = "is not available: the page is not in the OS (remote file service backend)";

/** REF-RC-1: the code of a non-2xx answer that carries no `... [code]` text, one table for calls and watches. */
export function codeOfStatus(status: number): string {
  return status === 401 ? "unauthorized" : status === 403 ? "origin" : "io";
}

/** The service url without a trailing slash; only http(s). */
export function normalizeServiceUrl(url: string): string {
  const u = url.trim().replace(/\/+$/, "");
  if (!/^https?:\/\/[^/\s]+/i.test(u)) throw new Refusal("the file service url is http:// or https:// and a host", "bad_args");
  return u;
}

export function remoteTransport(opts: RemoteOptions): Transport {
  const base = normalizeServiceUrl(opts.url);
  const token = opts.token;
  const doFetch = opts.fetch ?? ((...a: Parameters<typeof fetch>) => fetch(...a));
  const timeoutMs = opts.timeoutMs ?? 30000;
  const label = opts.label ?? "Remote";
  const store = localTransport({ storage: opts.storage, storageKey: opts.storageKey });
  const listeners = new Set<(m: Record<string, unknown>) => void>();
  const watches = new Map<string, AbortController>();
  let watchN = 0;
  const emit = (m: Record<string, unknown>) => {
    for (const l of listeners) l(m);
  };

  const post = async (route: string, body: unknown, signal?: AbortSignal): Promise<Response> => {
    const ctl = new AbortController();
    const onAbort = () => ctl.abort();
    signal?.addEventListener("abort", onAbort);
    const timer = timeoutMs ? setTimeout(() => ctl.abort(new Error("timeout")), timeoutMs) : undefined;
    try {
      return await doFetch(`${base}${route}`, {
        method: "POST",
        headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
        body: JSON.stringify(body),
        signal: ctl.signal,
      });
    } catch (e) {
      if (timer !== undefined && ctl.signal.aborted && !signal?.aborted) throw new Error(`${route}: no answer from the OS (file service, ${timeoutMs} ms) [timeout]`);
      // A network failure, or a browser that hid a CORS refusal: both mean the page cannot reach the service.
      throw new Refusal(`the file service at ${base} cannot be reached (${(e as Error).message || "network error"}; is it running, and is this page's origin in FS_SERVICE_ORIGINS?)`, "unreachable");
    } finally {
      if (timer !== undefined) clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
    }
  };

  /** The refusal of a non-2xx answer: the service's own `... [code]` text when it sent one. */
  const refusalOf = async (r: Response): Promise<Error> => {
    try {
      const j = (await r.json()) as { error?: unknown };
      if (typeof j.error === "string") return new Error(j.error);
    } catch {
      /* not JSON */
    }
    return new Refusal(`the file service answered ${r.status}`, codeOfStatus(r.status));
  };

  const startWatch = async (path: unknown): Promise<{ watch: string }> => {
    const ctl = new AbortController();
    const r = await post("/v1/watch", { path: path ?? null }, ctl.signal);
    if (!r.ok) throw await refusalOf(r);
    if (!r.body) throw new Refusal("the watch stream has no body", "io");
    const watch = `rw${++watchN}`;
    watches.set(watch, ctl);
    const reader = r.body.getReader();
    const dec = new TextDecoder();
    let buf = "";
    let ready: ((ok: boolean) => void) | undefined;
    const isReady = new Promise<boolean>((res) => (ready = res));
    void (async () => {
      try {
        for (;;) {
          const { value, done } = await reader.read();
          if (done) break;
          buf += dec.decode(value, { stream: true });
          let at: number;
          while ((at = buf.indexOf("\n\n")) >= 0) {
            const block = buf.slice(0, at);
            buf = buf.slice(at + 2);
            let event = "message";
            let data = "";
            for (const line of block.split("\n")) {
              if (line.startsWith("event:")) event = line.slice(6).trim();
              else if (line.startsWith("data:")) data += line.slice(5).trim();
            }
            if (event === "ready") ready?.(true);
            else if (data) {
              const ev = JSON.parse(data) as { path?: string | null; change?: string | null };
              emit({ bos: 1, event: "os_fs_changed", watch, root: REMOTE_ROOT_ID, path: ev.path ?? null, change: ev.change ?? null });
            }
          }
        }
      } catch {
        /* aborted (unwatch) or the stream broke */
      } finally {
        ready?.(false);
        watches.delete(watch);
      }
    })();
    if (!(await isReady)) throw new Refusal("the watch stream closed before it was ready", "unreachable");
    return { watch };
  };

  const fsCall = async (cmd: string, a: Record<string, unknown>): Promise<unknown> => {
    const { root, toRoot, job: _job, ...args } = a;
    if (root !== undefined && root !== null && root !== REMOTE_ROOT_ID) throw new Refusal(`no such root: ${String(root)}`, "no_root");
    if (toRoot !== undefined && toRoot !== null && toRoot !== REMOTE_ROOT_ID) throw new Refusal(`no such root: ${String(toRoot)} (a copy between roots needs the OS)`, "no_root");
    switch (cmd) {
      case "os_fs_roots":
        return [{ id: REMOTE_ROOT_ID, label, kind: "remote", writable: true, trash: false }];
      case "os_fs_watch":
        return startWatch(args.path);
      case "os_fs_unwatch": {
        const ctl = typeof args.watch === "string" ? watches.get(args.watch) : undefined;
        if (!ctl) throw new Refusal("no such watch", "no_such_watch");
        watches.delete(args.watch as string);
        ctl.abort();
        return null;
      }
      case "os_fs_cancel":
        throw new Refusal("no job runs here: a copy between roots needs the OS", "not_found");
    }
    const r = await post("/v1/call", { cmd, args });
    let j: { ok?: boolean; result?: unknown; error?: unknown };
    try {
      j = (await r.json()) as typeof j;
    } catch {
      throw new Refusal(`the file service answered ${r.status} without JSON`, codeOfStatus(r.status));
    }
    if (r.ok && j.ok === true) return j.result ?? null;
    if (typeof j.error === "string") throw new Error(j.error);
    throw new Refusal(`the file service answered ${r.status}`, codeOfStatus(r.status));
  };

  return {
    async send(cmd, args) {
      const a = args ?? {};
      if (cmd.startsWith("os_fs_")) return fsCall(cmd, a);
      if (cmd.startsWith("os_store_")) return store.send(cmd, a);
      if (cmd === "os_notify" || cmd === "os_badge") return null;
      throw new Refusal(`'${cmd}' ${NOT_IN_OS}`, "not_available");
    },
    listen(fn) {
      listeners.add(fn);
      return () => void listeners.delete(fn);
    },
  };
}

/** A saved file-service connection. */
export interface RemoteConnection {
  url: string;
  token: string;
}

const SAVED_KEY = "bos-remote-fs";

/** The connection saved with "remember on this device", or null. */
export function loadRemote(storage: Pick<Storage, "getItem"> | undefined = globalThis.localStorage, key = SAVED_KEY): RemoteConnection | null {
  try {
    const j = JSON.parse(storage?.getItem(key) ?? "null") as RemoteConnection | null;
    return j && typeof j.url === "string" && typeof j.token === "string" ? { url: j.url, token: j.token } : null;
  } catch {
    return null;
  }
}

/** Keep the connection (token included) in `storage` only when `remember` is set; otherwise forget any saved one. */
export function saveRemote(
  conn: RemoteConnection,
  opts: { remember: boolean; storage?: Pick<Storage, "setItem" | "removeItem">; key?: string },
): void {
  const storage = opts.storage ?? globalThis.localStorage;
  const key = opts.key ?? SAVED_KEY;
  if (!storage) return;
  if (opts.remember) storage.setItem(key, JSON.stringify({ url: conn.url, token: conn.token }));
  else storage.removeItem(key);
}

/** Forget a saved connection. */
export function forgetRemote(storage: Pick<Storage, "removeItem"> | undefined = globalThis.localStorage, key = SAVED_KEY): void {
  storage?.removeItem(key);
}
