// SPDX-License-Identifier: MPL-2.0
// REF-CH-1 (ticket 18c69682): the Android host's message channels (`bosSlots`, `bosUpdate`, `bosBoot`) share one shape: a
// postMessage and one onmessage. One lookup and one request-with-timeout here, so no channel waits forever.

/** A channel the Android host gives the shell page (absent everywhere else). */
export interface HostChannel {
  postMessage(message: string): void;
  onmessage: ((e: { data: string }) => void) | null;
}

/** The channel `name` on `w`, or null when the host gives none. */
export function hostChannel(name: string, w: unknown = typeof window === "undefined" ? undefined : window): HostChannel | null {
  const c = (w as Record<string, HostChannel | undefined> | undefined)?.[name];
  return c && typeof c.postMessage === "function" ? c : null;
}

/** What `match` answers to keep waiting and start the timeout again (the host says it is still working, e.g. a confirm shown). */
export const WAIT = Symbol("wait");

export interface RequestOptions<T> {
  /** How long to wait for the answer; on expiry the request resolves with `onTimeout()`. */
  timeoutMs: number;
  /** The answer from one parsed message: a value ends the request, `undefined` ignores the message, `WAIT` restarts the timeout. */
  match: (msg: unknown) => T | undefined | typeof WAIT;
  onTimeout: () => T;
  /** What a message that is not JSON means; default: ignored. */
  onBadMessage?: () => T | undefined;
}

/** Send `msg` on `c` and wait for its answer. The channel's onmessage is the request's until it ends; then it is cleared. */
export function request<T>(c: HostChannel, msg: unknown, o: RequestOptions<T>): Promise<T> {
  return new Promise((resolve) => {
    let timer: ReturnType<typeof setTimeout>;
    const end = (v: T) => {
      clearTimeout(timer);
      c.onmessage = null;
      resolve(v);
    };
    const arm = () => {
      clearTimeout(timer);
      timer = setTimeout(() => end(o.onTimeout()), o.timeoutMs);
    };
    arm();
    c.onmessage = (e) => {
      let parsed: unknown;
      try {
        parsed = JSON.parse(e.data);
      } catch {
        const v = o.onBadMessage?.();
        if (v !== undefined) end(v);
        return;
      }
      const v = o.match(parsed);
      if (v === WAIT) arm();
      else if (v !== undefined) end(v);
    };
    c.postMessage(JSON.stringify(msg));
  });
}
