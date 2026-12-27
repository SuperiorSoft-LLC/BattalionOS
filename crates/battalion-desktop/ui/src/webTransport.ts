// SPDX-License-Identifier: MPL-2.0
// WEB-4: the browser's transport to `bos-server`: one WebSocket (`/v1/ws`) carrying calls `{id, cmd, args}` -> `{id, ok, value}` or
// `{id, ok: false, code, error}` and pushed events `{event, seq, payload}`, with a reconnect that resumes by `?since=<seq>`; plus the
// small HTTP helpers of sign-in (`/v1/session`, `/v1/login`, `/v1/setup`, `/v1/logout`). It knows nothing of Tauri: `os.ts` wraps
// it in the same `Os` the desktop has.

/** The part of a WebSocket this client uses (a test hands in a fake). */
export interface SocketLike {
  send(data: string): void;
  close(): void;
  onopen: (() => void) | null;
  onmessage: ((e: { data: unknown }) => void) | null;
  onclose: (() => void) | null;
  onerror: (() => void) | null;
}

/** A refused call: the host's code (`denied`, `locked`, `not_found`, ...) and its message. */
export class CallError extends Error {
  constructor(readonly code: string, message: string) {
    super(message);
    this.name = "CallError";
  }
}

export interface WebTransportOptions {
  /** The socket URL for a start (`since` = the last seq heard, or null on the first connect). */
  url(since: number | null): string;
  socket?(url: string): SocketLike;
  /** Milliseconds to wait before reconnect attempt `n` (1 = the first). */
  retryMs?(attempt: number): number;
  /** Asked before a reconnect: `false` = stop (the session ended; the page goes to sign-in). */
  beforeReconnect?(): Promise<boolean>;
  onStopped?(): void;
  setTimer?(fn: () => void, ms: number): unknown;
  /** Calls this client keeps in flight on the socket; the rest wait their turn (default 6, under the server's `web.maxCallsPerConnection` of 8). */
  maxInflight?: number;
  /** Milliseconds to wait before retry `n` (1 = the first) of a call the server refused as `busy`. */
  busyRetryMs?(attempt: number): number;
  /** How many times a `busy` call is retried before the refusal reaches the caller (default 8). */
  busyRetries?: number;
}

export interface WebTransport {
  invoke(cmd: string, args?: Record<string, unknown>): Promise<unknown>;
  listen(name: string, cb: (payload: unknown) => void): () => void;
  /** The connection is back after it was lost (the server may be a new run of it). Never called for the first connect. */
  onReconnect(cb: () => void): () => void;
  /** The connection was lost and is being tried again (once per loss, not per try). Never called for [`close`]. */
  onLost(cb: () => void): () => void;
  /** The last event seq this client has handled. */
  seq(): number | null;
  close(): void;
}

export const defaultRetryMs = (n: number): number => Math.min(10_000, 250 * 2 ** Math.min(n - 1, 6));

export const defaultBusyRetryMs = (n: number): number => Math.min(1_000, 50 * 2 ** Math.min(n - 1, 5));

export function createWebTransport(opts: WebTransportOptions): WebTransport {
  const make = opts.socket ?? ((u: string) => new WebSocket(u) as unknown as SocketLike);
  const retry = opts.retryMs ?? defaultRetryMs;
  const timer = opts.setTimer ?? ((fn: () => void, ms: number) => setTimeout(fn, ms));
  const listeners = new Map<string, Set<(p: unknown) => void>>();
  const maxInflight = Math.max(1, opts.maxInflight ?? 6);
  const busyRetry = opts.busyRetryMs ?? defaultBusyRetryMs;
  const busyRetries = opts.busyRetries ?? 8;
  type Call = { cmd: string; args: Record<string, unknown>; tries: number; resolve(v: unknown): void; reject(e: unknown): void };
  const pending = new Map<number, Call>();
  // BOS-BUG (banner at load): the shell's startup burst must never pass the server's per-connection limit, so calls beyond
  // `maxInflight` queue here, and a `busy` refusal (another tab's or a slow call's share) is retried with a short backoff.
  let queue: Call[] = [];
  let sock: SocketLike | null = null;
  let open = false;
  let lastSeq: number | null = null;
  let nextId = 1;
  let attempt = 0;
  let closed = false;
  let wasOpen = false;
  // A reconnect is under way: calls wait for it. (One that opened a socket of its own left two, each delivering every event.)
  let waiting = false;
  const reconnects = new Set<() => void>();
  const losses = new Set<() => void>();

  const failAll = (code: string, msg: string) => {
    for (const p of pending.values()) p.reject(new CallError(code, msg));
    pending.clear();
  };
  // Calls still waiting their turn survive a reconnect (they never reached the server); a stop or close fails them.
  const failQueued = (code: string, msg: string) => {
    const q = queue;
    queue = [];
    for (const c of q) c.reject(new CallError(code, msg));
  };

  const send = (c: Call) => {
    const id = nextId++;
    pending.set(id, c);
    try {
      sock!.send(JSON.stringify({ id, cmd: c.cmd, args: c.args }));
    } catch (e) {
      pending.delete(id);
      c.reject(new CallError("disconnected", String(e)));
    }
  };
  const pump = () => {
    while (open && sock && pending.size < maxInflight && queue.length > 0) send(queue.shift()!);
  };

  const connect = () => {
    if (closed) return;
    const s = make(opts.url(lastSeq));
    let heard = false;
    sock = s;
    s.onopen = () => {
      open = true;
      attempt = 0;
      if (wasOpen) for (const cb of [...reconnects]) cb();
      wasOpen = true;
      pump();
    };
    s.onmessage = (e) => {
      let m: { id?: number; ok?: boolean; value?: unknown; code?: string; error?: string; event?: string; seq?: number; payload?: unknown };
      try {
        m = JSON.parse(String(e.data));
      } catch {
        return;
      }
      if (typeof m.event === "string") {
        // A resumed socket may repeat what was heard: an event is handled once.
        if (typeof m.seq === "number") {
          // RUNNING-TRUTH-1: the server sends what came after `since`, so a first event that is not after it is a new run of the server
          // counting from the start again: follow it, or every event (a window, the keystore unlocked) is dropped until it catches up.
          if (!heard && lastSeq !== null && m.seq <= lastSeq) lastSeq = null;
          heard = true;
          if (lastSeq !== null && m.seq <= lastSeq) return;
          lastSeq = m.seq;
        }
        listeners.get(m.event)?.forEach((cb) => {
          try {
            cb(m.payload);
          } catch {
            /* a listener's fault is its own */
          }
        });
        return;
      }
      const p = typeof m.id === "number" ? pending.get(m.id) : undefined;
      if (!p) return;
      pending.delete(m.id as number);
      if (m.ok) p.resolve(m.value);
      else if (m.code === "busy" && p.tries < busyRetries && !closed) {
        // Refused before it ran: safe to repeat. Back off, then go to the front of the line.
        p.tries += 1;
        void timer(() => {
          if (closed) return;
          queue.unshift(p);
          pump();
        }, busyRetry(p.tries));
      } else p.reject(new CallError(m.code ?? "error", m.error ?? "the call failed"));
      pump();
    };
    s.onclose = () => {
      if (sock !== s) return;
      open = false;
      sock = null;
      // A call in flight may or may not have run: say so; never repeat it for the caller.
      failAll("disconnected", "the connection to the server was lost");
      if (closed) return;
      attempt += 1;
      if (wasOpen && attempt === 1) for (const cb of [...losses]) cb();
      waiting = true;
      void timer(async () => {
        if (closed) return;
        if (opts.beforeReconnect && !(await opts.beforeReconnect())) {
          closed = true;
          failQueued("closed", "the session ended");
          opts.onStopped?.();
          return;
        }
        waiting = false;
        connect();
      }, retry(attempt));
    };
    s.onerror = () => {};
  };

  return {
    invoke(cmd, args) {
      if (closed) return Promise.reject(new CallError("closed", "the connection is closed"));
      if (!sock && !waiting) connect();
      return new Promise((resolve, reject) => {
        queue.push({ cmd, args: args ?? {}, tries: 0, resolve, reject });
        pump();
      });
    },
    listen(name, cb) {
      if (!sock && !closed && !waiting) connect();
      let set = listeners.get(name);
      if (!set) listeners.set(name, (set = new Set()));
      set.add(cb);
      return () => void set.delete(cb);
    },
    onReconnect(cb) {
      reconnects.add(cb);
      return () => void reconnects.delete(cb);
    },
    onLost(cb) {
      losses.add(cb);
      return () => void losses.delete(cb);
    },
    seq: () => lastSeq,
    close() {
      closed = true;
      sock?.close();
      failAll("closed", "the connection is closed");
      failQueued("closed", "the connection is closed");
    },
  };
}

// ---- HTTP: sign-in -------------------------------------------------------------------------------------------------------

/** `GET /v1/session`: who this browser is, or what it may do (`login`, `setup`, `providers`). */
export interface WebSession {
  signedIn: boolean;
  user?: string;
  /** SETUP-1: what the person is called (their chosen user name). */
  name?: string;
  role?: string;
  locked?: boolean;
  csrf?: string;
  /** The server wants a sign-in (false: login is off, loopback). */
  login?: boolean;
  /** A first-run setup waits for the account to be created (SETUP-2: no token). */
  setup?: boolean;
  providers?: string[];
  /** PAIR-FIX-1: signed in, but the server refuses pages of this address: the address it accepts. */
  openAt?: string;
}

type Fetch = typeof fetch;

async function httpCall<T>(f: Fetch, method: "GET" | "POST", path: string, body?: unknown, csrf?: string): Promise<T> {
  const r = await f(path, {
    method,
    credentials: "same-origin",
    headers: { ...(body === undefined ? {} : { "content-type": "application/json" }), ...(csrf ? { "x-bos-csrf": csrf } : {}) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const j = (await r.json().catch(() => null)) as { ok?: boolean; value?: T; code?: string; error?: string } | null;
  if (!j || j.ok !== true) throw new CallError(j?.code ?? `http_${r.status}`, j?.error ?? `the server answered ${r.status}`);
  return j.value as T;
}

export interface WebAuth {
  session(): Promise<WebSession>;
  login(user: string, password: string): Promise<WebSession>;
  /** SETUP-1: the first-run setup with the person's own user name; it signs them straight in (the session's cookie). */
  setup(user: string, password: string): Promise<void>;
  logout(): Promise<void>;
  /** The CSRF token of the last session read, for state-changing calls. */
  csrf(): string | undefined;
}

export function createWebAuth(f: Fetch = (...a) => fetch(...a)): WebAuth {
  let csrf: string | undefined;
  const keep = (s: WebSession) => ((csrf = s.csrf ?? csrf), s);
  return {
    session: async () => keep(await httpCall<WebSession>(f, "GET", "/v1/session")),
    login: async (user, password) => keep({ signedIn: true, ...(await httpCall<Partial<WebSession>>(f, "POST", "/v1/login", { user, password })) }),
    setup: async (user, password) => void keep({ signedIn: true, ...(await httpCall<Partial<WebSession>>(f, "POST", "/v1/setup", { user, password })) }),
    // WEB-FIX-10: a WebAuth that has not read the session yet (the shell's own, made after pickOs read it with another) has no
    // CSRF token: read it first, or the server refuses the sign-out (403 csrf) and the person stays signed in.
    logout: async () => {
      const token = csrf ?? keep(await httpCall<WebSession>(f, "GET", "/v1/session")).csrf;
      await httpCall(f, "POST", "/v1/logout", {}, token);
      csrf = undefined;
    },
    csrf: () => csrf,
  };
}
