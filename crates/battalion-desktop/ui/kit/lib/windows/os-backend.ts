// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// WM-5: `osBackend`, the window calls under BattalionOS. A page in an OS frame sends the bridge message
// `{bos: 1, id, cmd, args}` to its parent and gets `{bos: 1, id, ok, result | error}`; `os_win` events come the same way
// (WM-2). A page in its own `app-<id>`/`win-*` window passes its `invoke`/`listen` instead (tauriTransport).
import { parseWinEvent, type WinCall, type WindowsBackend } from "./backend";
import type { WinEvent } from "./types.gen";
import { frameTransport as sharedFrameTransport, type MessageSource, type MessageTarget } from "../../../../../../packages/app-api/src/transport";

export interface WinTransport {
  send(cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** Every message the OS sends this page. Returns the unsubscribe. */
  listen(fn: (message: unknown) => void): () => void;
}

/** The frame bridge: `parent` is the OS shell, `self` the page's own window. Only messages from `parent` count.
 *  REF-BOS-T1: app-api's one frame transport (ids `win-N`; every `bos` message that is not a pending call's answer reaches
 *  the listeners). */
export function frameTransport(parent: MessageTarget, self: MessageSource, opts: { timeoutMs?: number } = {}): WinTransport {
  return sharedFrameTransport(parent, self, { ...opts, idPrefix: "win", forwardAll: true });
}

/** A page in its own OS window: Tauri's `invoke` and `listen("os://win")`, passed in so the kit imports no platform API. */
export function tauriTransport(
  invoke: (cmd: string, args: Record<string, unknown>) => Promise<unknown>,
  listen: (event: string, fn: (e: { payload: unknown }) => void) => () => void,
): WinTransport {
  return { send: invoke, listen: (fn) => listen("os://win", (e) => fn(e.payload)) };
}

export function osBackend(t: WinTransport): WindowsBackend {
  return {
    name: "os",
    call: (cmd: WinCall, args = {}) => t.send(cmd, args),
    onEvent(fn: (e: WinEvent) => void) {
      return t.listen((m) => {
        const e = parseWinEvent(m);
        if (e) fn(e);
      });
    },
  };
}
