// SPDX-License-Identifier: MPL-2.0
// UNIFY-4: `os_frame_open_external` is a shell table command. A server checks the link and the app's `network` permission and answers
// `{client_opens: url}` (it has no browser of its own): the browser shell opens it. A refusal is the server's, and nothing opens.
import { afterEach, describe, expect, it, vi } from "vitest";
import { createWebOs } from "../src/os";
import type { SocketLike, WebAuth } from "../src/webTransport";

class FakeSocket implements SocketLike {
  static all: FakeSocket[] = [];
  sent: { id: number; cmd: string; args: unknown }[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(readonly url: string) { FakeSocket.all.push(this); }
  send(d: string) { this.sent.push(JSON.parse(d)); }
  close() { this.onclose?.(); }
  open() { this.onopen?.(); }
  push(m: unknown) { this.onmessage?.({ data: JSON.stringify(m) }); }
}
const loc = { protocol: "http:", host: "127.0.0.1:9", assign: () => {} };
const auth: WebAuth = { session: async () => ({ signedIn: true, login: false }), login: async () => ({ signedIn: true }), setup: async () => {}, logout: async () => {}, csrf: () => undefined };
const tick = () => new Promise((r) => setTimeout(r, 0));

afterEach(() => vi.unstubAllGlobals());

describe("open external on a browser host", () => {
  it("the server's client_opens answer is opened by the browser, with no opener", async () => {
    FakeSocket.all = [];
    const open = vi.fn();
    vi.stubGlobal("open", open);
    const os = createWebOs({ location: loc, auth, socket: (u) => new FakeSocket(u) });
    const p = os.frameOpenExternal("notes", "https://example.org/a");
    const s = FakeSocket.all[0]!;
    s.open();
    await tick();
    expect(s.sent[0]).toMatchObject({ cmd: "os_frame_open_external", args: { id: "notes", url: "https://example.org/a" } });
    s.push({ id: s.sent[0]!.id, ok: true, value: { client_opens: "https://example.org/a" } });
    await p;
    expect(open).toHaveBeenCalledWith("https://example.org/a", "_blank", "noopener,noreferrer");
  });

  it("a refusal rejects and opens nothing; a null answer (the host opened it) opens nothing", async () => {
    FakeSocket.all = [];
    const open = vi.fn();
    vi.stubGlobal("open", open);
    const os = createWebOs({ location: loc, auth, socket: (u) => new FakeSocket(u) });
    const p = os.frameOpenExternal("notes", "javascript:alert(1)");
    const s = FakeSocket.all[0]!;
    s.open();
    await tick();
    s.push({ id: s.sent[0]!.id, ok: false, code: "failed", error: "only http, https and mailto links open outside" });
    await expect(p).rejects.toBeTruthy();
    const q = os.frameOpenExternal("notes", "https://example.org/b");
    await tick();
    s.push({ id: s.sent[1]!.id, ok: true, value: null });
    await q;
    expect(open).not.toHaveBeenCalled();
  });
});
