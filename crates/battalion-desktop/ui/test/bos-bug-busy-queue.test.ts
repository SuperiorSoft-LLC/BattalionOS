// SPDX-License-Identifier: MPL-2.0
// BOS-BUG: the shell's startup burst stays under the server's per-connection limit (calls queue), and a `busy` refusal is retried.
import { describe, expect, it } from "vitest";
import { CallError, createWebTransport, type SocketLike } from "../src/webTransport";

class Sock implements SocketLike {
  sent: { id: number; cmd: string }[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  send(d: string) { this.sent.push(JSON.parse(d)); }
  close() {}
  push(m: unknown) { this.onmessage?.({ data: JSON.stringify(m) }); }
}
const tick = () => new Promise((r) => setTimeout(r, 0));
const mk = (extra = {}) => {
  const s = new Sock();
  const t = createWebTransport({ url: () => "ws://x/v1/ws", socket: () => s, busyRetryMs: () => 1, ...extra });
  return { s, t };
};

describe("web transport call limit", () => {
  it("never has more than maxInflight calls on the socket; the rest wait for an answer", async () => {
    const { s, t } = mk({ maxInflight: 3 });
    const ps = Array.from({ length: 10 }, (_, i) => t.invoke(`c${i}`));
    s.onopen!();
    await tick();
    expect(s.sent.length).toBe(3);
    let answered = 0;
    while (answered < 10) {
      const next = s.sent[answered]!;
      s.push({ id: next.id, ok: true, value: answered });
      answered++;
      await tick();
      expect(s.sent.length - answered).toBeLessThanOrEqual(3);
    }
    expect(await Promise.all(ps)).toEqual([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    expect(s.sent.map((m) => m.cmd)).toEqual(Array.from({ length: 10 }, (_, i) => `c${i}`));
  });

  it("a busy refusal is retried and the caller sees the later answer", async () => {
    const { s, t } = mk();
    const p = t.invoke("os_list_apps");
    s.onopen!();
    await tick();
    s.push({ id: s.sent[0]!.id, ok: false, code: "busy", error: "too many calls at once" });
    await new Promise((r) => setTimeout(r, 10));
    expect(s.sent.length).toBe(2);
    s.push({ id: s.sent[1]!.id, ok: true, value: "fine" });
    expect(await p).toBe("fine");
  });

  it("gives up on busy after busyRetries, with the server's code", async () => {
    const { s, t } = mk({ busyRetries: 2 });
    const p = t.invoke("x");
    p.catch(() => {});
    s.onopen!();
    for (let i = 0; i < 3; i++) {
      await new Promise((r) => setTimeout(r, 10));
      s.push({ id: s.sent[i]!.id, ok: false, code: "busy", error: "busy" });
    }
    await expect(p).rejects.toMatchObject({ code: "busy" });
    await expect(p).rejects.toBeInstanceOf(CallError);
    expect(s.sent.length).toBe(3);
  });

  it("another refusal is not retried", async () => {
    const { s, t } = mk();
    const p = t.invoke("x");
    s.onopen!();
    await tick();
    s.push({ id: s.sent[0]!.id, ok: false, code: "denied", error: "no" });
    await expect(p).rejects.toMatchObject({ code: "denied" });
    expect(s.sent.length).toBe(1);
  });
});
