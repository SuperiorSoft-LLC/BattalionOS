// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
// @battalionos/app-api: the typed client a BattalionOS app's page uses. `connect()` talks to the OS when the page runs in an
// OS frame, and to the local backend (an in-memory tree and store) in a plain browser, so an app is built without the OS.
// FS-REMOTE-4: in a plain browser it can instead use a bos-fs-service (`remote`), given its url and token.
// Docs: docs/apps/app-api.md. The calls: docs/commands.md. No framework dependency.
import { createBos, type Bos } from "./client";
import { localTransport, type LocalOptions } from "./local";
import { remoteTransport, type RemoteOptions } from "./remote";
import { frameTransport } from "./transport";

export * from "./client";
export * from "./errors";
export * from "./transport";
export * from "./focus";
export { localTransport, type LocalOptions } from "./local";
export * from "./remote";
export type * from "./fs.gen";
export type * from "./store.gen";
export type * from "./open.gen";
export type * from "./window.gen";
export type * from "./actions.gen";
export type * from "./catalog.gen";

export interface ConnectOptions {
  /** `auto` (default): the OS when the page is in a frame, else `remote` when `remote` is given, else local. */
  backend?: "auto" | "os" | "local" | "remote";
  /** Fail an OS call with no answer after this many ms (0 = wait). Default 30000. */
  timeoutMs?: number;
  /** Options of the local backend. */
  local?: LocalOptions;
  /** FS-REMOTE-4: the file service (url and token) of the remote backend. Used outside an OS frame only. */
  remote?: RemoteOptions;
}

/** The client for this page. */
export function connect(opts: ConnectOptions = {}): Bos {
  const w = globalThis as unknown as { window?: Window & typeof globalThis };
  const inFrame = !!w.window && w.window.parent !== w.window;
  const { backend: want = "auto", local, remote } = opts;
  if (want === "os" || (want === "auto" && inFrame)) {
    if (!w.window) throw new Error("the OS backend needs a page (window)");
    return createBos(frameTransport(w.window.parent, w.window, { timeoutMs: opts.timeoutMs ?? 30000 }), "os");
  }
  if (want === "remote" || (want === "auto" && remote)) {
    if (!remote) throw new Error("the remote backend needs `remote: {url, token}` (a bos-fs-service)");
    return createBos(remoteTransport({ timeoutMs: opts.timeoutMs, ...remote }), "remote");
  }
  return createBos(localTransport(local), "local");
}
