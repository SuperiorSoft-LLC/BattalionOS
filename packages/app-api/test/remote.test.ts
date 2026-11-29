// SPDX-License-Identifier: Apache-2.0
// FS-REMOTE-4: the remote backend. Against the real bos-fs-service (tools/fs-service, run by cargo on 127.0.0.1:0 with a
// temp root): list/read/write/watch, typed errors, a bad token, CORS. Plus the parts that need no service.
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  connect,
  createBos,
  BadArgsError,
  BadPathError,
  ExistsError,
  forgetRemote,
  loadRemote,
  NotAvailableError,
  NotFoundError,
  remoteTransport,
  saveRemote,
  UnauthorizedError,
  UnreachableError,
  type Bos,
  type FsChangedEvent,
} from "../src/index";

const REPO = resolve(fileURLToPath(new URL(".", import.meta.url)), "../../..");
const TOKEN = "t".repeat(40);
const ORIGIN = "http://127.0.0.1:5173";
const hasCargo = spawnSync("cargo", ["--version"]).status === 0;

function memStorage() {
  const m = new Map<string, string>();
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k), m };
}

describe("remote backend without a service", () => {
  it("connect picks remote outside a frame when given a service, and local without one", () => {
    expect(connect({ remote: { url: "http://127.0.0.1:1", token: TOKEN } }).backend).toBe("remote");
    expect(connect().backend).toBe("local");
    expect(() => connect({ backend: "remote" })).toThrow(/remote/);
  });
  it("roots() is the one remote root; the store is the page's; notify is a no-op; the rest is not in the OS", async () => {
    const storage = memStorage();
    const bos = createBos(remoteTransport({ url: "http://127.0.0.1:1/", token: TOKEN, storage, label: "Docker" }), "remote");
    expect(await bos.fs.roots()).toEqual([{ id: "remote", label: "Docker", kind: "remote", writable: true, trash: false }]);
    await bos.store.set("a", { x: 1 });
    expect(await bos.store.get("a")).toEqual({ x: 1 });
    expect(storage.m.get("bos-app-store")).toContain('"a"');
    await bos.notify("hi");
    await bos.badge(2);
    await expect(bos.windows.list()).rejects.toBeInstanceOf(NotAvailableError);
    await expect(bos.pickFile()).rejects.toThrow(/not in the OS/);
    await expect(bos.fs.root("other").list()).rejects.toMatchObject({ code: "no_root" });
  });
  it("an unreachable service is a typed error", async () => {
    const fetch = (async () => {
      throw new TypeError("Failed to fetch");
    }) as typeof globalThis.fetch;
    const bos = createBos(remoteTransport({ url: "http://127.0.0.1:1", token: TOKEN, fetch }), "remote");
    await expect(bos.fs.list()).rejects.toBeInstanceOf(UnreachableError);
  });
  it("REF-RC-1: a non-JSON 403 is origin on a call and on a watch alike", async () => {
    const fake = (async () => new Response("forbidden", { status: 403 })) as typeof fetch;
    const t = remoteTransport({ url: "http://127.0.0.1:1", token: TOKEN, fetch: fake });
    await expect(t.send("os_fs_list", {})).rejects.toThrow(/\[origin\]$/);
    await expect(t.send("os_fs_watch", {})).rejects.toThrow(/\[origin\]$/);
  });
  it("REF-RC-2: os_fs_cancel with no job is bad_args, as under the OS", async () => {
    const bos = createBos(remoteTransport({ url: "http://127.0.0.1:1", token: TOKEN }));
    await expect(bos.call("os_fs_cancel", { job: "j1" })).rejects.toBeInstanceOf(BadArgsError);
  });
  it("REF-RC-3: the shared answers give the browser codes (fixtures/fs-remote-answers.json)", async () => {
    const table = JSON.parse(readFileSync(new URL("../../../fixtures/fs-remote-answers.json", import.meta.url), "utf8")) as {
      cases: { status: number; body: string; host: string; browser: string }[];
    };
    expect(table.cases.length).toBeGreaterThanOrEqual(5);
    for (const c of table.cases) {
      const fake = (async () => new Response(c.body, { status: c.status })) as typeof fetch;
      const bos = createBos(remoteTransport({ url: "http://127.0.0.1:1", token: TOKEN, fetch: fake }));
      const e = await bos.call("os_fs_read", { path: "a.txt" }).then(() => null, (x: unknown) => x as { code: string });
      expect(e?.code, `${c.status} ${c.body}`).toBe(c.browser);
    }
  });
  it("a bad url is refused", () => {
    expect(() => remoteTransport({ url: "file:///x", token: TOKEN })).toThrow(/bad_args/);
  });
  it("the token is saved only when remembered", () => {
    const s = memStorage();
    saveRemote({ url: "http://127.0.0.1:2", token: TOKEN }, { remember: false, storage: s });
    expect(loadRemote(s)).toBeNull();
    saveRemote({ url: "http://127.0.0.1:2", token: TOKEN }, { remember: true, storage: s });
    expect(loadRemote(s)).toEqual({ url: "http://127.0.0.1:2", token: TOKEN });
    saveRemote({ url: "http://127.0.0.1:2", token: TOKEN }, { remember: false, storage: s });
    expect(loadRemote(s)).toBeNull();
    saveRemote({ url: "u", token: "t" }, { remember: true, storage: s });
    forgetRemote(s);
    expect(s.m.size).toBe(0);
  });
});

describe.skipIf(!hasCargo)("remote backend against bos-fs-service", () => {
  let proc: ChildProcess;
  let url = "";
  let root = "";
  let bos: Bos;

  beforeAll(async () => {
    root = mkdtempSync(join(tmpdir(), "fs-remote-4-"));
    proc = spawn("cargo", ["run", "-q", "-p", "bos-fs-service"], {
      cwd: REPO,
      env: { ...process.env, FS_SERVICE_ROOT: root, FS_SERVICE_TOKEN: TOKEN, FS_SERVICE_BIND: "127.0.0.1:0", FS_SERVICE_ORIGINS: ORIGIN, FS_SERVICE_SETTINGS: '{"watchPollMs": 50}' },
      stdio: ["ignore", "ignore", "pipe"],
    });
    url = await new Promise<string>((ok, fail) => {
      let err = "";
      proc.stderr!.on("data", (d: Buffer) => {
        err += d.toString();
        const m = / on (127\.0\.0\.1:\d+)/.exec(err);
        if (m) ok(`http://${m[1]}`);
      });
      proc.on("exit", (c: number | null) => fail(new Error(`fs-service exited ${c}: ${err}`)));
    });
    bos = connect({ remote: { url, token: TOKEN } });
  }, 600_000);
  afterAll(() => {
    proc?.kill();
    if (root) rmSync(root, { recursive: true, force: true });
  });

  it("write, list, read, stat, mkdir, rename, delete", async () => {
    await bos.fs.mkdir("docs");
    await bos.fs.writeText("docs/a.txt", "hello remote");
    await bos.fs.appendText("docs/a.txt", "!");
    expect(await bos.fs.readText("docs/a.txt")).toBe("hello remote!");
    expect((await bos.fs.listAll("docs")).map((e) => e.name)).toEqual(["a.txt"]);
    const st = await bos.fs.stat("docs/a.txt");
    expect(st.display).toBe("remote/docs/a.txt");
    await bos.fs.writeBytes("docs/b.bin", new Uint8Array([0, 1, 255]));
    expect([...(await bos.fs.readBytes("docs/b.bin"))]).toEqual([0, 1, 255]);
    await bos.fs.rename("docs/b.bin", "docs/c.bin");
    await bos.fs.copy("docs/c.bin", "docs/d.bin");
    await bos.fs.delete("docs/c.bin");
    expect((await bos.fs.listAll("docs")).map((e) => e.name).sort()).toEqual(["a.txt", "d.bin"]);
    // The same calls through root("remote").
    expect(await bos.fs.root("remote").readText("docs/a.txt")).toBe("hello remote!");
  });

  it("typed errors as under the OS", async () => {
    await expect(bos.fs.stat("nope.txt")).rejects.toBeInstanceOf(NotFoundError);
    await expect(bos.fs.read("../x")).rejects.toMatchObject({ code: "bad_path" }); // battalion-fs, as under the OS
    await expect(bos.fs.read("../x")).rejects.toBeInstanceOf(BadPathError); // REF-PATH-1
    await bos.fs.writeText("e.txt", "1");
    await expect(bos.fs.writeText("e.txt", "2", { overwrite: false })).rejects.toBeInstanceOf(ExistsError);
    await expect(bos.fs.trash("e.txt")).rejects.toMatchObject({ code: "unsupported" });
  });

  it("a bad token is unauthorized", async () => {
    const bad = connect({ remote: { url, token: "x".repeat(40) } });
    await expect(bad.fs.list()).rejects.toBeInstanceOf(UnauthorizedError);
    await expect(bad.fs.watch("", () => undefined)).rejects.toBeInstanceOf(UnauthorizedError);
  });

  it("watch streams changes and unwatch ends it", async () => {
    await bos.fs.mkdir("w");
    const seen: FsChangedEvent[] = [];
    const stop = await bos.fs.watch("w", (e) => seen.push(e));
    await bos.fs.writeText("w/new.txt", "x");
    for (let i = 0; i < 100 && !seen.some((e) => e.path === "w/new.txt"); i++) await new Promise((r) => setTimeout(r, 50));
    expect(seen.find((e) => e.path === "w/new.txt")).toMatchObject({ event: "os_fs_changed", change: "created", root: "remote" });
    await stop();
    await expect(bos.call("os_fs_unwatch", { watch: "rw999" })).rejects.toMatchObject({ code: "no_such_watch" });
  });

  it("CORS: the browser dev origin is allowed, others are refused", async () => {
    const pre = await fetch(`${url}/v1/call`, { method: "OPTIONS", headers: { origin: ORIGIN, "access-control-request-method": "POST", "access-control-request-headers": "authorization, content-type" } });
    expect(pre.status).toBe(204);
    expect(pre.headers.get("access-control-allow-origin")).toBe(ORIGIN);
    expect(pre.headers.get("access-control-allow-headers")).toMatch(/authorization/);
    const ok = await fetch(`${url}/v1/call`, { method: "POST", headers: { origin: ORIGIN, authorization: `Bearer ${TOKEN}`, "content-type": "application/json" }, body: JSON.stringify({ cmd: "os_fs_list", args: {} }) });
    expect(ok.status).toBe(200);
    expect(ok.headers.get("access-control-allow-origin")).toBe(ORIGIN);
    for (const other of ["http://localhost:5173", "http://127.0.0.1:5174", "https://evil.example"]) {
      const r = await fetch(`${url}/v1/call`, { method: "POST", headers: { origin: other, authorization: `Bearer ${TOKEN}`, "content-type": "application/json" }, body: "{}" });
      expect(r.status).toBe(403);
      expect(r.headers.get("access-control-allow-origin")).toBeNull();
    }
  });
});
