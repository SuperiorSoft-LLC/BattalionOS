// SPDX-License-Identifier: MPL-2.0
// OS-GAP-NET-1: bos.keystore, bos.net and bos.schedule over the frame bridge (`os_cap_call`), their events, the fetch-shaped
// adapter, the codes the OS capabilities answer with, and the origin prompt that waits for the person.
import { describe, expect, it } from "vitest";
import { createBos, frameTransport, localTransport, NotAvailableError, NotFoundError, toBase64 } from "../src/index";

function shell(answer: (cmd: string, args: Record<string, unknown>) => unknown) {
  const seen: { cmd: string; args: Record<string, unknown> }[] = [];
  let onMsg: ((e: { source?: unknown; data: unknown }) => void) | undefined;
  const parent = {
    postMessage(m: unknown) {
      const d = m as { id: string; cmd: string; args: Record<string, unknown> };
      seen.push({ cmd: d.cmd, args: d.args });
      queueMicrotask(() => {
        try {
          onMsg?.({ source: parent, data: { bos: 1, id: d.id, ok: true, result: answer(d.cmd, d.args) } });
        } catch (e) {
          onMsg?.({ source: parent, data: { bos: 1, id: d.id, ok: false, error: (e as Error).message } });
        }
      });
    },
  };
  const self = { addEventListener: (_t: "message", fn: (e: { source?: unknown; data: unknown }) => void) => void (onMsg = fn), removeEventListener: () => undefined };
  return { bos: createBos(frameTransport(parent, self, { timeoutMs: 50 })), seen, emit: (data: unknown) => onMsg?.({ source: parent, data }) };
}

describe("bos.keystore", () => {
  it("keeps text values through keystore.value_* and reads a missing one as undefined", async () => {
    const vault = new Map<string, string>();
    const s = shell((cmd, a) => {
      expect(cmd).toBe("os_cap_call");
      const inner = a.args as Record<string, string>;
      if (a.cmd === "keystore.value_put") return vault.set(inner.name!, inner.value!), {};
      if (a.cmd === "keystore.value_get") {
        if (!vault.has(inner.name!)) throw new Error("no record 'x' [not-found]");
        return { value: vault.get(inner.name!) };
      }
      return null;
    });
    await s.bos.keystore.putText("server/token", "s3cr3t ✓");
    expect(s.seen[0]).toEqual({ cmd: "os_cap_call", args: { cmd: "keystore.value_put", args: { name: "server/token", value: toBase64(new TextEncoder().encode("s3cr3t ✓")) } } });
    expect(await s.bos.keystore.getText("server/token")).toBe("s3cr3t ✓");
    expect(await s.bos.keystore.getText("nope")).toBeUndefined();
  });
  it("maps the capabilities' dash codes to typed errors", async () => {
    const s = shell(() => {
      throw new Error("the keystore is locked [locked]");
    });
    await expect(s.bos.keystore.getText("a")).rejects.toMatchObject({ code: "locked" });
    const s2 = shell(() => {
      throw new Error("app 'x' has no 'keystore' permission in its manifest, so 'keystore.status' is refused [permission]");
    });
    await expect(s2.bos.keystore.status()).rejects.toMatchObject({ code: "permission", permission: "keystore" });
    const s3 = shell(() => {
      throw new Error("'name' (a string) is needed [bad-args]");
    });
    await expect(s3.bos.net.origins()).rejects.toMatchObject({ code: "bad_args" });
  });
  it("ensureUnlocked asks the OS sheet and resolves on the os_keystore event", async () => {
    let unlocked = false;
    const s = shell((_c, a) => (a.cmd === "keystore.status" ? { exists: true, unlocked } : a.cmd === "keystore.unlock_prompt" ? { asked: true, exists: true, unlocked: false } : null));
    const p = s.bos.keystore.ensureUnlocked("sync your posts");
    await new Promise((r) => setTimeout(r, 5));
    expect(s.seen.map((x) => x.args.cmd)).toEqual(["keystore.status", "keystore.unlock_prompt"]);
    expect(s.seen[1]!.args.args).toEqual({ reason: "sync your posts" });
    unlocked = true;
    s.emit({ bos: 1, event: "os_keystore", exists: true, unlocked: true });
    expect(await p).toBe(true);
  });
});

describe("bos.net", () => {
  it("asks for an origin and fetches through the OS with headers both ways", async () => {
    const s = shell((_c, a) => {
      if (a.cmd === "net.request_origin") return { origin: "https://cms.example", granted: true, localNet: false, insecure: false, asked: true };
      if (a.cmd === "net.fetch") return { status: 412, statusText: "Precondition Failed", headers: { etag: '"r2"' }, body: "{}", url: (a.args as { url: string }).url };
      return null;
    });
    expect((await s.bos.net.requestOrigin("https://cms.example/api", "sync")).granted).toBe(true);
    const r = await s.bos.net.fetch({ url: "https://cms.example/api/posts/1", method: "PATCH", headers: { "If-Match": '"r1"' }, body: "{}" });
    expect(r.headers.etag).toBe('"r2"');
    expect(s.seen[1]!.args).toEqual({ cmd: "net.fetch", args: { url: "https://cms.example/api/posts/1", method: "PATCH", headers: { "If-Match": '"r1"' }, body: "{}" } });
  });
  it("fetcher() answers a real Response, empty for a 204", async () => {
    const s = shell((_c, a) => {
      const args = a.args as { url: string; method?: string; headers: Record<string, string>; body?: string };
      if (args.url.endsWith("/none")) return { status: 204, statusText: "No Content", headers: {}, body: "", url: args.url };
      return { status: 200, statusText: "OK", headers: { "content-type": "application/json", etag: '"e"' }, body: JSON.stringify({ m: args.method, h: args.headers, b: args.body }), url: args.url };
    });
    const f = s.bos.net.fetcher();
    const r = await f("https://cms.example/x", { method: "POST", headers: { "Content-Type": "application/json", "If-Match": '"a"' }, body: "{}" });
    expect(r.status).toBe(200);
    expect(r.headers.get("ETag")).toBe('"e"');
    expect(await r.json()).toEqual({ m: "POST", h: { "content-type": "application/json", "if-match": '"a"' }, b: "{}" });
    expect((await f("https://cms.example/none")).status).toBe(204);
  });
  it("the origin prompt waits for the person; other capability calls time out", async () => {
    const parent = { postMessage: () => undefined };
    const self = { addEventListener: () => undefined, removeEventListener: () => undefined };
    const bos = createBos(frameTransport(parent, self, { timeoutMs: 5 }));
    let settled = false;
    void bos.net.requestOrigin("https://x.example").then(() => (settled = true), () => (settled = true));
    await expect(bos.net.origins()).rejects.toMatchObject({ code: "timeout" });
    await new Promise((r) => setTimeout(r, 20));
    expect(settled).toBe(false);
  });
  it("hears the network change", () => {
    const s = shell(() => null);
    let n = 0;
    const off = s.bos.net.onNetworkChange(() => n++);
    s.emit({ bos: 1, event: "os_network", changed: true });
    off();
    s.emit({ bos: 1, event: "os_network", changed: true });
    expect(n).toBe(1);
  });
});

describe("bos.schedule", () => {
  it("sets, lists and cancels, and hears its wakes", async () => {
    const s = shell((_c, a) => (a.cmd === "schedule.list" ? { schedules: [{ name: "sync", minutes: 15, nextInMs: 1 }] } : a.cmd === "schedule.cancel" ? { cancelled: true } : {}));
    await s.bos.schedule.every(15, "sync");
    expect(s.seen[0]!.args).toEqual({ cmd: "schedule.every", args: { minutes: 15, name: "sync" } });
    expect((await s.bos.schedule.list())[0]!.minutes).toBe(15);
    expect(await s.bos.schedule.cancel("sync")).toBe(true);
    const woke: string[] = [];
    s.bos.schedule.onWake((n) => woke.push(n));
    s.emit({ bos: 1, event: "os_schedule", name: "sync" });
    s.emit({ bos: 1, event: "os_schedule" });
    expect(woke).toEqual(["sync"]);
  });
});

describe("the local backend", () => {
  it("has no OS capabilities: not_available, so an app falls back to its own way", async () => {
    const bos = createBos(localTransport());
    await expect(bos.keystore.status()).rejects.toBeInstanceOf(NotAvailableError);
    await expect(bos.net.requestOrigin("https://x.example")).rejects.toBeInstanceOf(NotAvailableError);
    expect(NotFoundError).toBeDefined();
  });
});

describe("bos.tools (OS-BIN-1)", () => {
  it("finds a tool by bare name, answers null when it is not on the Path, and lists the Path", async () => {
    const s = shell((_c, a) => {
      const inner = a.args as Record<string, string>;
      if (a.cmd === "tools.find") {
        if (inner.name !== "starbase") throw new Error("no command 'x' on the BattalionOS Path [not_found]");
        return { name: "starbase", path: "C:/h/bin/starbase.exe", dir: "C:/h/bin", app: "services", shadowed: false };
      }
      if (a.cmd === "tools.list") return { path: ["C:/h/bin"], tools: [] };
      return null;
    });
    expect((await s.bos.tools.find("starbase"))?.app).toBe("services");
    expect(s.seen[0]!.args).toEqual({ cmd: "tools.find", args: { name: "starbase" } });
    expect(await s.bos.tools.find("nope")).toBeNull();
    expect((await s.bos.tools.list()).path).toEqual(["C:/h/bin"]);
    await s.bos.tools.list({ kind: "mcp" });
    expect(s.seen.at(-1)!.args).toEqual({ cmd: "tools.list", args: { kind: "mcp" } });
  });
});
