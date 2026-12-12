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
}

export interface WebTransport {
  invoke(cmd: string, args?: Record<string, unknown>): Promise<unknown>;
  listen(name: string, cb: (payload: unknown) => void): () => void;
  /** The last event seq this client has handled. */
  seq(): number | null;
  close(): void;
}

export const defaultRetryMs = (n: number): number => Math.min(10_000, 250 * 2 ** Math.min(n - 1, 6));

export function createWebTransport(opts: WebTransportOptions): WebTransport {
  const make = opts.socket ?? ((u: string) => new WebSocket(u) as unknown as SocketLike);
  const retry = opts.retryMs ?? defaultRetryMs;
  const timer = opts.setTimer ?? ((fn: () => void, ms: number) => setTimeout(fn, ms));
  const listeners = new Map<string, Set<(p: unknown) => void>>();
  const pending = new Map<number, { resolve(v: unknown): void; reject(e: unknown): void }>();
  let waiting: (() => void)[] = [];
  let sock: SocketLike | null = null;
  let open = false;
  let lastSeq: number | null = null;
  let nextId = 1;
  let attempt = 0;
  let closed = false;

  const failAll = (code: string, msg: string) => {
    for (const p of pending.values()) p.reject(new CallError(code, msg));
    pending.clear();
  };

  const connect = () => {
    if (closed) return;
    const s = make(opts.url(lastSeq));
    sock = s;
    s.onopen = () => {
      open = true;
      attempt = 0;
      const w = waiting;
      waiting = [];
      w.forEach((f) => f());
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
      else p.reject(new CallError(m.code ?? "error", m.error ?? "the call failed"));
    };
    s.onclose = () => {
      if (sock !== s) return;
      open = false;
      sock = null;
      // A call in flight may or may not have run: say so; never repeat it for the caller.
      failAll("disconnected", "the connection to the server was lost");
      if (closed) return;
      attempt += 1;
      void timer(async () => {
        if (closed) return;
        if (opts.beforeReconnect && !(await opts.beforeReconnect())) {
          closed = true;
          waiting = [];
          opts.onStopped?.();
          return;
        }
        connect();
      }, retry(attempt));
    };
    s.onerror = () => {};
  };

  return {
    invoke(cmd, args) {
      if (closed) return Promise.reject(new CallError("closed", "the connection is closed"));
      if (!sock) connect();
      return new Promise((resolve, reject) => {
        const go = () => {
          const id = nextId++;
          pending.set(id, { resolve, reject });
          try {
            sock!.send(JSON.stringify({ id, cmd, args: args ?? {} }));
          } catch (e) {
            pending.delete(id);
            reject(new CallError("disconnected", String(e)));
          }
        };
        if (open) go();
        else waiting.push(go);
      });
    },
    listen(name, cb) {
      if (!sock && !closed) connect();
      let set = listeners.get(name);
      if (!set) listeners.set(name, (set = new Set()));
      set.add(cb);
      return () => void set.delete(cb);
    },
    seq: () => lastSeq,
    close() {
      closed = true;
      waiting = [];
      sock?.close();
      failAll("closed", "the connection is closed");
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
