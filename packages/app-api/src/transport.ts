// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
// APP-API-1: how a call reaches the OS. A page in an OS frame sends `{bos: 1, id, cmd, args}` to its parent and gets
// `{bos: 1, id, ok, result | error}`; events (`os_fs_changed`, `os_win`, `os_notify_click`, ...) come as `{bos: 1, event, ...}`
// (docs/commands.md, "The page in a frame"). REF-BOS-T1: this is the one frame transport; the kit's window client (WM-5,
// `ui/kit/lib/windows/os-backend.ts`) imports it with `idPrefix: "win"` and `forwardAll`.

export interface Transport {
  /** One call; resolves with the result, rejects with the OS's refusal text. */
  send(cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** Every event message the OS sends this page. Returns the unsubscribe. */
  listen(fn: (message: Record<string, unknown>) => void): () => void;
}

export interface MessageTarget {
  postMessage(message: unknown, targetOrigin: string): void;
}
export interface MessageSource {
  addEventListener(type: "message", fn: (e: { source?: unknown; data: unknown }) => void): void;
  removeEventListener(type: "message", fn: (e: { source?: unknown; data: unknown }) => void): void;
}

/** The frame bridge: `parent` is the OS shell, `self` the page's own window. Only messages from `parent` count. */
export interface FrameTransportOptions {
  /** Reject a call the OS has not answered in this many ms (`... [timeout]`). Unset: wait for the answer. */
  timeoutMs?: number;
  /** The request id prefix (`<prefix>-N`). Default `app-api`. */
  idPrefix?: string;
  /** Pass every `bos` message that is not the answer to a pending call to the listeners (the kit's window client),
   *  not only the ones with a string `event`. */
  forwardAll?: boolean;
}

/** PHONE-1: calls that wait for the person's answer on an OS sheet, so `timeoutMs` does not apply to them (a person may
 *  take longer than any timeout to tap Call or Cancel). OS-LOCAL-CHANNEL-2: the OS's folder and file pickers too: the call
 *  waits as long as its dialog is open, and a pick made after any timeout still answers. */
export const WAITS_FOR_PERSON: ReadonlySet<string> = new Set(["os_phone_call", "os_pick_folder", "os_pick_file"]);
/** OS-GAP-NET-1: the OS capability calls (`os_cap_call` `{cmd}`) that wait for the person on an OS sheet. */
export const CAPS_WAITING_FOR_PERSON: ReadonlySet<string> = new Set(["net.request_origin"]);
const waitsForPerson = (cmd: string, args: Record<string, unknown>) => WAITS_FOR_PERSON.has(cmd) || (cmd === "os_cap_call" && typeof args.cmd === "string" && CAPS_WAITING_FOR_PERSON.has(args.cmd));

export function frameTransport(parent: MessageTarget, self: MessageSource, opts: FrameTransportOptions = {}): Transport {
  let n = 0;
  const prefix = opts.idPrefix ?? "app-api";
  const pending = new Map<string, { ok: (v: unknown) => void; fail: (e: Error) => void }>();
  const listeners = new Set<(m: Record<string, unknown>) => void>();
  self.addEventListener("message", (e) => {
    if (e.source !== undefined && e.source !== parent) return;
    const d = e.data as Record<string, unknown> | null;
    if (!d || typeof d !== "object" || d.bos !== 1) return;
    if (d.event === undefined && typeof d.id === "string" && (pending.has(d.id) || !opts.forwardAll)) {
      const p = pending.get(d.id);
      if (!p) return;
      pending.delete(d.id);
      if (d.ok === true) p.ok(d.result);
      else p.fail(new Error(typeof d.error === "string" ? d.error : "the OS refused the call"));
      return;
    }
    if (opts.forwardAll || typeof d.event === "string") for (const l of listeners) l(d);
  });
  return {
    send(cmd, args) {
      const id = `${prefix}-${++n}`;
      return new Promise((ok, fail) => {
        pending.set(id, { ok, fail });
        if (opts.timeoutMs && !waitsForPerson(cmd, args ?? {}))
          setTimeout(() => {
            if (pending.delete(id)) fail(new Error(`${cmd}: no answer from the OS [timeout]`));
          }, opts.timeoutMs);
        parent.postMessage({ bos: 1, id, cmd, args }, "*");
      });
    },
    listen(fn) {
      listeners.add(fn);
      return () => void listeners.delete(fn);
    },
  };
}
