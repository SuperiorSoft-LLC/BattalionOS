// SPDX-License-Identifier: MPL-2.0
// APP-API-1: the client against a fake bridge (the frame protocol), typed errors, chunked reads, and the local backend.
import { describe, expect, it } from "vitest";
import {
  BadArgsError,
  BadPathError,
  BosError,
  createBos,
  ExistsError,
  frameTransport,
  LeavesRootError,
  localTransport,
  NotAvailableError,
  NotFoundError,
  PermissionError,
  TimeoutError,
  TooLargeError,
  toError,
  type Transport,
} from "../src/index";

/** A fake OS shell: answers each bridge message with `answer(cmd, args)` (a throw becomes `{ok: false, error}`). */
function fakeShell(answer: (cmd: string, args: Record<string, unknown>) => unknown) {
  const seen: { cmd: string; args: Record<string, unknown> }[] = [];
  let onMsg: ((e: { source?: unknown; data: unknown }) => void) | undefined;
  const parent = {
    postMessage(m: unknown) {
      const d = m as { bos: number; id: string; cmd: string; args: Record<string, unknown> };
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
  const self = {
    addEventListener: (_t: "message", fn: (e: { source?: unknown; data: unknown }) => void) => void (onMsg = fn),
    removeEventListener: () => undefined,
  };
  const emit = (data: unknown, source: unknown = parent) => onMsg?.({ source, data });
  return { parent, self, seen, emit };
}

describe("the frame bridge", () => {
  it("sends {bos: 1, id, cmd, args} and resolves with the result", async () => {
    const s = fakeShell((cmd, a) => (cmd === "os_store_get" ? `v:${a.key}` : null));
    const bos = createBos(frameTransport(s.parent, s.self));
    expect(await bos.store.get("k")).toBe("v:k");
    await bos.notify("Hi", "there", { tag: "t" });
    expect(s.seen).toEqual([
      { cmd: "os_store_get", args: { key: "k" } },
      { cmd: "os_notify", args: { title: "Hi", text: "there", tag: "t" } },
    ]);
  });
  it("PHONE-1: phoneCall sends os_phone_call with number, label and onBehalfOf; a desktop refusal is not_available", async () => {
    const s = fakeShell((cmd) => (cmd === "os_phone_call" ? { placed: true, how: "call" } : null));
    const bos = createBos(frameTransport(s.parent, s.self));
    expect(await bos.phoneCall("555-0100", { label: "Cota" })).toEqual({ placed: true, how: "call" });
    expect(s.seen).toEqual([{ cmd: "os_phone_call", args: { number: "555-0100", label: "Cota" } }]);
    const local = createBos(localTransport());
    await expect(local.phoneCall("5550100")).rejects.toMatchObject({ code: "not_available" });
  });
  it("PHONE-1: os_phone_call waits for the person (no timeout); other calls still time out", async () => {
    const parent = { postMessage: () => undefined };
    const self = { addEventListener: () => undefined, removeEventListener: () => undefined };
    const t = frameTransport(parent, self, { timeoutMs: 5 });
    let settled = false;
    void t.send("os_phone_call", { number: "5550100" }).then(() => (settled = true), () => (settled = true));
    await expect(t.send("os_store_get", { key: "k" })).rejects.toThrow(/no answer from the OS/);
    await new Promise((r) => setTimeout(r, 20));
    expect(settled).toBe(false);
  });
  it("OS-LOCAL-CHANNEL-2: a folder or file pick waits as long as its dialog is open, and a late pick still answers", async () => {
    let onMessage: ((e: { source?: unknown; data: unknown }) => void) | null = null;
    const sent: { id: string; cmd: string }[] = [];
    const parent = { postMessage: (m: unknown) => void sent.push(m as { id: string; cmd: string }) };
    const self = { addEventListener: (_: "message", fn: (e: { source?: unknown; data: unknown }) => void) => void (onMessage = fn), removeEventListener: () => undefined };
    const t = frameTransport(parent, self, { timeoutMs: 5 });
    const folder = t.send("os_pick_folder", { title: "Choose a local repo folder" });
    const file = t.send("os_pick_file", {});
    let settled = false;
    void Promise.allSettled([folder, file]).then(() => (settled = true));
    // Well past the timeout, the dialogs are still open: no "no answer from the OS".
    await new Promise((r) => setTimeout(r, 30));
    expect(settled).toBe(false);
    // The person picks late: the answers still arrive.
    onMessage!({ source: parent, data: { bos: 1, id: sent[0]!.id, ok: true, result: "C:\repos\local" } });
    onMessage!({ source: parent, data: { bos: 1, id: sent[1]!.id, ok: true, result: null } });
    await expect(folder).resolves.toBe("C:\repos\local");
    await expect(file).resolves.toBeNull();
  });
  it("ignores messages from any window but the parent, and times out", async () => {
    const s = fakeShell(() => {
      throw new Error("never");
    });
    const parent = { postMessage: () => undefined };
    const t = frameTransport(parent, s.self, { timeoutMs: 10 });
    const got: unknown[] = [];
    t.listen((m) => got.push(m));
    s.emit({ bos: 1, event: "os_fs_changed", watch: "w" }, {});
    expect(got).toEqual([]);
    await expect(createBos(t).store.list()).rejects.toBeInstanceOf(TimeoutError);
  });
  it("maps refusals to typed errors", async () => {
    const s = fakeShell((cmd) => {
      if (cmd === "os_fs_read") throw new Error("path refused: '..' [leaves_root]");
      if (cmd === "os_fs_stat") throw new Error("app 'x' has no 'files.read' permission in its manifest, so 'os_fs_stat' is refused");
      if (cmd === "os_store_set") throw new Error("the store would be more than 10 bytes (store.maxBytes) [too_large]");
      throw new Error("'os_frob' is not available to an app's page");
    });
    const bos = createBos(frameTransport(s.parent, s.self));
    const e1 = await bos.fs.read("../x").catch((e) => e);
    expect(e1).toBeInstanceOf(LeavesRootError);
    expect(e1).toBeInstanceOf(BosError);
    expect(e1.code).toBe("leaves_root");
    expect(e1.message).toBe("path refused: '..'");
    const e2 = await bos.fs.stat().catch((e) => e);
    expect(e2).toBeInstanceOf(PermissionError);
    expect(e2.permission).toBe("files.read");
    await expect(bos.store.set("k", "x")).rejects.toBeInstanceOf(TooLargeError);
    await expect(bos.call("os_frob")).rejects.toBeInstanceOf(NotAvailableError);
  });
  it("toError keeps an unknown code and the call", () => {
    const e = toError("os_fs_list", "nope [not_a_folder]");
    expect(e.code).toBe("not_a_folder");
    expect(e.call).toBe("os_fs_list");
    expect(toError("c", "plain").code).toBe("unknown");
  });
  it("REF-ERR-5: toError prefers the code over the English text", () => {
    const p = toError("os_fs_stat", "app 'x' has no 'files.read' permission in its manifest, so 'os_fs_stat' is refused [permission]");
    expect(p).toBeInstanceOf(PermissionError);
    expect((p as PermissionError).permission).toBe("files.read");
    expect(p.message).toBe("app 'x' has no 'files.read' permission in its manifest, so 'os_fs_stat' is refused");
    // A reworded text keeps its type through the code.
    expect(toError("c", "this call is refused [permission]")).toBeInstanceOf(PermissionError);
    expect(toError("c", "cannot do that here [not_available]")).toBeInstanceOf(NotAvailableError);
    expect(toError("c", "took too long [timeout]")).toBeInstanceOf(TimeoutError);
    // The code wins over a text that reads like another class.
    expect(toError("c", "the root is not available: x [no_root]").code).toBe("no_root");
  });
  it("readText follows the chunks to eof; listAll follows the cursor", async () => {
    const text = "héllo wörld";
    const s = fakeShell((cmd, a) => {
      if (cmd === "os_fs_read") {
        const off = (a.offset as number) ?? 0;
        const part = text.slice(off, off + 3);
        return { data: part, size: text.length, offset: off, length: part.length, eof: off + part.length >= text.length };
      }
      if (cmd === "os_fs_list") {
        return a.cursor ? { entries: [{ name: "b", kind: "file", size: 1, modified: 1 }], cursor: null } : { entries: [{ name: "a", kind: "dir", size: 0, modified: 1 }], cursor: "1" };
      }
      return null;
    });
    const bos = createBos(frameTransport(s.parent, s.self));
    expect(await bos.fs.readText("f.txt")).toBe(text);
    expect((await bos.fs.listAll()).map((e) => e.name)).toEqual(["a", "b"]);
  });
  it("watch delivers only its own changes and unwatches", async () => {
    const s = fakeShell((cmd) => (cmd === "os_fs_watch" ? { watch: "w1" } : null));
    const bos = createBos(frameTransport(s.parent, s.self));
    const got: unknown[] = [];
    const stop = await bos.fs.watch("docs", (e) => got.push(e.path));
    s.emit({ bos: 1, event: "os_fs_changed", watch: "w2", path: "x", change: "created" });
    s.emit({ bos: 1, event: "os_fs_changed", watch: "w1", path: "docs/a", change: "created" });
    await stop();
    expect(got).toEqual(["docs/a"]);
    expect(s.seen.at(-1)).toEqual({ cmd: "os_fs_unwatch", args: { watch: "w1" } });
  });
  it("window calls and events", async () => {
    const s = fakeShell((cmd) => (cmd === "os_win_list" ? [] : null));
    const bos = createBos(frameTransport(s.parent, s.self));
    await bos.windows.set("w1", { title: "T" });
    await bos.windows.snap("w1", "left");
    expect(await bos.windows.list()).toEqual([]);
    const ev: unknown[] = [];
    bos.windows.onEvent((e) => ev.push(e));
    s.emit({ bos: 1, event: "os_win", id: "app", wid: "w1", change: "closed" });
    expect(ev).toEqual([{ wid: "w1", change: "closed" }]);
    expect(s.seen.slice(0, 2)).toEqual([
      { cmd: "os_win_set", args: { wid: "w1", title: "T" } },
      { cmd: "os_win_snap", args: { wid: "w1", zone: "left" } },
    ]);
  });
});

describe("the local backend", () => {
  const local = (o = {}) => createBos(localTransport({ files: { "notes/a.txt": "alpha", "b.md": "# b" }, ...o }), "local");

  it("lists, reads, writes, renames, copies and deletes under its root", async () => {
    const bos = local();
    expect((await bos.fs.listAll()).map((e) => [e.name, e.kind])).toEqual([["b.md", "file"], ["notes", "dir"]]);
    expect(await bos.fs.readText("notes/a.txt")).toBe("alpha");
    await bos.fs.writeText("notes/c.txt", "gamma");
    await expect(bos.fs.writeText("notes/c.txt", "x", { overwrite: false })).rejects.toBeInstanceOf(ExistsError);
    await bos.fs.rename("notes/c.txt", "c.txt");
    expect((await bos.fs.copy("notes", "notes2")).entries).toBe(2);
    await expect(bos.fs.delete("notes")).rejects.toMatchObject({ code: "not_empty" });
    await bos.fs.delete("notes", { recursive: true });
    await expect(bos.fs.stat("notes")).rejects.toBeInstanceOf(NotFoundError);
    expect((await bos.fs.listAll()).map((e) => e.name)).toEqual(["b.md", "c.txt", "notes2"]);
  });
  it("refuses paths out of the root like the OS", async () => {
    const bos = local();
    // REF-PATH-2: the OS (check_rel) answers these with bad_path, as remote.test.ts "typed errors as under the OS" expects.
    for (const p of ["../x", "a/../../x", "/etc/passwd", "C:\\Windows"]) await expect(bos.fs.readText(p)).rejects.toBeInstanceOf(BadPathError);
  });
  it("reads in chunks on character boundaries, and bytes round-trip", async () => {
    const bos = createBos(localTransport({ files: { "u.txt": "ééééé" }, readMaxBytes: 3 }));
    expect(await bos.fs.readText("u.txt")).toBe("ééééé");
    const bytes = new Uint8Array([0, 255, 1, 128, 7]);
    await bos.fs.writeBytes("bin", bytes);
    expect(await bos.fs.readBytes("bin")).toEqual(bytes);
    await expect(bos.fs.readText("bin")).rejects.toMatchObject({ code: "not_text" });
  });
  it("store: get/set/delete/list, null deletes, size limit, kept in a Storage", async () => {
    const mem = new Map<string, string>();
    const storage = { getItem: (k: string) => mem.get(k) ?? null, setItem: (k: string, v: string) => void mem.set(k, v) };
    const bos = local({ storage, storageKey: "app-a", storeMaxBytes: 64 });
    expect(await bos.store.get("x")).toBeUndefined();
    await bos.store.set("x", { n: 1 });
    await bos.store.set("y", [1, 2]);
    expect(await bos.store.get<{ n: number }>("x")).toEqual({ n: 1 });
    expect(await bos.store.list()).toEqual(["x", "y"]);
    await bos.store.set("y", null);
    expect(await bos.store.list()).toEqual(["x"]);
    await expect(bos.store.set("z", "q".repeat(100))).rejects.toBeInstanceOf(TooLargeError);
    await expect(bos.store.get("")).rejects.toBeInstanceOf(BadArgsError);
    expect(await bos.store.delete("x")).toBe(true);
    expect(await bos.store.delete("x")).toBe(false);
    // A reload reads it back from the Storage.
    await bos.store.set("kept", 1);
    expect(await local({ storage, storageKey: "app-a" }).store.get("kept")).toBe(1);
  });
  it("two apps (two storage keys) never see each other's store", async () => {
    const mem = new Map<string, string>();
    const storage = { getItem: (k: string) => mem.get(k) ?? null, setItem: (k: string, v: string) => void mem.set(k, v) };
    const a = local({ storage, storageKey: "app-a" });
    const b = local({ storage, storageKey: "app-b" });
    await a.store.set("k", "a");
    expect(await b.store.get("k")).toBeUndefined();
    expect(await b.store.list()).toEqual([]);
  });
  it("watch events in the local tree", async () => {
    const bos = local();
    const got: unknown[] = [];
    const stop = await bos.fs.watch("notes", (e) => got.push([e.path, e.change]));
    await bos.fs.writeText("notes/n.txt", "x");
    await stop();
    await bos.fs.writeText("notes/m.txt", "x");
    expect(got).toEqual([["notes/n.txt", "created"]]);
  });
  it("calls it does not serve are NotAvailable", async () => {
    await expect(local().pickFolder()).rejects.toBeInstanceOf(NotAvailableError);
  });
});

describe("a custom transport", () => {
  it("is all a client needs (another runtime can plug in)", async () => {
    const t: Transport = { send: async (cmd) => (cmd === "os_store_list" ? ["a"] : null), listen: () => () => undefined };
    expect(await createBos(t).store.list()).toEqual(["a"]);
  });
});

describe("OPEN-WITH-1: open with", () => {
  const tick = () => new Promise((r) => setTimeout(r, 0));
  it("openWith sends the path and the app, when named", async () => {
    const s = fakeShell((cmd, a) => (cmd === "os_open_with" ? { opened: a.appId ?? "notes", path: a.path } : null));
    const bos = createBos(frameTransport(s.parent, s.self));
    expect(await bos.openWith("docs/a.md")).toEqual({ opened: "notes", path: "docs/a.md" });
    expect(await bos.openWith("docs/a.md", "viewer")).toEqual({ opened: "viewer", path: "docs/a.md" });
    expect(s.seen).toEqual([
      { cmd: "os_open_with", args: { path: "docs/a.md" } },
      { cmd: "os_open_with", args: { path: "docs/a.md", appId: "viewer" } },
    ]);
  });
  it("onOpenFile hands over the files waiting at start, then each new one once", async () => {
    let waiting = ["docs/a.md"];
    const s = fakeShell((cmd) => (cmd === "os_open_file_take" ? waiting.splice(0) : null));
    const bos = createBos(frameTransport(s.parent, s.self));
    const got: string[] = [];
    const off = bos.onOpenFile((p) => got.push(p));
    await tick();
    expect(got).toEqual(["docs/a.md"]);
    waiting = ["b.txt"];
    s.emit({ bos: 1, event: "os_open_file", path: "b.txt" });
    await tick();
    expect(got).toEqual(["docs/a.md", "b.txt"]);
    off();
    waiting = ["c.txt"];
    s.emit({ bos: 1, event: "os_open_file", path: "c.txt" });
    await tick();
    expect(got).toEqual(["docs/a.md", "b.txt"]);
  });
  it("the local backend hands the file to the same page; a missing file is refused", async () => {
    const bos = createBos(localTransport({ files: { "notes/a.md": "# hi" } }), "local");
    const got: string[] = [];
    bos.onOpenFile((p) => got.push(p));
    expect(await bos.openWith("notes/a.md")).toEqual({ opened: "local", path: "notes/a.md" });
    await tick();
    expect(got).toEqual(["notes/a.md"]);
    await expect(bos.openWith("gone.md")).rejects.toBeInstanceOf(NotFoundError);
    await expect(bos.openWith("../x.md")).rejects.toBeInstanceOf(BadPathError);
  });
});

describe("CAL-AGENT-1: app actions", () => {
  const tick = () => new Promise((r) => setTimeout(r, 0));
  it("onAction runs each call taken, oldest first, and answers it once; an unknown action answers an error", async () => {
    let waiting: unknown[] = [{ rid: "r1", action: "items.add", args: { n: 2 } }];
    const done: unknown[] = [];
    const s = fakeShell((cmd, args) => {
      if (cmd === "os_app_action_take") return waiting.splice(0);
      if (cmd === "os_app_action_done") done.push(args);
      return null;
    });
    const bos = createBos(frameTransport(s.parent, s.self));
    const off = bos.onAction({ "items.add": async (a) => ({ added: (a as { n: number }).n }), "items.fail": () => { throw new Error("no room"); } });
    await tick();
    await tick();
    expect(done).toEqual([{ rid: "r1", ok: true, result: { added: 2 } }]);
    waiting = [{ rid: "r2", action: "items.fail", args: null }, { rid: "r3", action: "nope", args: null }];
    s.emit({ bos: 1, event: "os_app_action" });
    for (let i = 0; i < 6; i++) await tick();
    expect(done.slice(1)).toEqual([{ rid: "r2", ok: false, error: "no room" }, { rid: "r3", ok: false, error: "this app has no handler for 'nope'" }]);
    off();
    waiting = [{ rid: "r4", action: "items.add", args: { n: 1 } }];
    s.emit({ bos: 1, event: "os_app_action" });
    await tick();
    expect(done).toHaveLength(3);
  });
  it("the local backend hands out the queued calls and reports each answer", async () => {
    const answers: unknown[] = [];
    const bos = createBos(localTransport({ actions: [{ rid: "a", action: "list", args: {} }], onActionDone: (d) => answers.push(d) }), "local");
    bos.onAction({ list: () => [1, 2] });
    for (let i = 0; i < 6; i++) await tick();
    expect(answers).toEqual([{ rid: "a", ok: true, result: [1, 2] }]);
  });
});

describe("FS-REMOTE-5: roots", () => {
  it("roots() lists the local root on the local backend; root(id) names the root on every call", async () => {
    const { createBos } = await import("../src/client");
    const { localTransport } = await import("../src/local");
    const bos = createBos(localTransport({ files: { "a.txt": "hi" } }), "local");
    expect(await bos.fs.roots()).toEqual([{ id: "local", label: "This device", kind: "local", writable: true, trash: true }]);
    expect(bos.fs.rootId).toBeUndefined();
    expect(bos.fs.root("local").rootId).toBeUndefined();
    expect(await bos.fs.root("local").readText("a.txt")).toBe("hi");
    await expect(bos.fs.root("nas").list("")).rejects.toMatchObject({ code: "no_root" });
  });

  it("sends `root` with each fs call of a scoped api and leaves it out for local", async () => {
    const { createBos } = await import("../src/client");
    const sent: [string, Record<string, unknown>][] = [];
    const t = { send: async (cmd: string, args: Record<string, unknown>) => { sent.push([cmd, args]); return cmd === "os_fs_watch" ? { watch: "w1" } : { entries: [], cursor: null }; }, listen: () => () => undefined };
    const bos = createBos(t);
    const nas = bos.fs.root("nas");
    await nas.list("x");
    await nas.mkdir("d");
    await nas.rename("a", "b");
    await nas.copy("a", "c");
    await nas.trash("a");
    await nas.delete("a", { recursive: true });
    const stop = await nas.watch("x", () => undefined);
    await stop();
    await bos.fs.list("y");
    expect(sent.slice(0, -1).every(([, a]) => a.root === "nas")).toBe(true);
    expect(sent.at(-1)).toEqual(["os_fs_list", { path: "y" }]);
  });
});

describe("FS-REMOTE-3: copy and move between roots, append", () => {
  it("sends toRoot and a job, hands that job's progress to onProgress only, and stops listening after", async () => {
    const { createBos } = await import("../src/client");
    const sent: [string, Record<string, unknown>][] = [];
    const listeners = new Set<(m: Record<string, unknown>) => void>();
    const emit = (m: Record<string, unknown>) => listeners.forEach((l) => l(m));
    const t = {
      send: async (cmd: string, args: Record<string, unknown>) => {
        sent.push([cmd, args]);
        emit({ bos: 1, event: "os_fs_progress", job: args.job, entries: 1, totalEntries: 2, bytes: 5, totalBytes: 10 });
        emit({ bos: 1, event: "os_fs_progress", job: "someone-else", entries: 9, totalEntries: 9, bytes: 9, totalBytes: 9 });
        return cmd === "os_fs_copy" ? { entries: 2, bytes: 10 } : null;
      },
      listen: (fn: (m: Record<string, unknown>) => void) => (listeners.add(fn), () => listeners.delete(fn)),
    };
    const bos = createBos(t);
    const seen: unknown[] = [];
    expect(await bos.fs.root("nas").copy("a", "b", { toRoot: "local", job: "j1", onProgress: (p) => seen.push(p) })).toEqual({ entries: 2, bytes: 10 });
    expect(sent[0]).toEqual(["os_fs_copy", { root: "nas", from: "a", to: "b", toRoot: "local", job: "j1" }]);
    expect(seen).toEqual([{ bos: 1, event: "os_fs_progress", job: "j1", entries: 1, totalEntries: 2, bytes: 5, totalBytes: 10 }]);
    expect(listeners.size).toBe(0);
    await bos.fs.rename("a", "b", { toRoot: "nas", onProgress: () => undefined });
    expect(sent[1]![0]).toBe("os_fs_rename");
    expect(sent[1]![1]).toMatchObject({ from: "a", to: "b", toRoot: "nas" });
    expect(typeof sent[1]![1].job).toBe("string");
    await bos.fs.rename("a", "b");
    expect(sent[2]).toEqual(["os_fs_rename", { from: "a", to: "b" }]);
    await bos.fs.cancel("j1");
    expect(sent[3]).toEqual(["os_fs_cancel", { job: "j1" }]);
  });

  it("the local backend appends, and refuses another toRoot", async () => {
    const { createBos } = await import("../src/client");
    const { localTransport } = await import("../src/local");
    const bos = createBos(localTransport({ files: { "log.txt": "one\n" } }), "local");
    expect(await bos.fs.appendText("log.txt", "two\n")).toEqual({ size: 4, total: 8 });
    expect(await bos.fs.readText("log.txt")).toBe("one\ntwo\n");
    expect(await bos.fs.write("new.txt", "x", { append: true })).toEqual({ size: 1, total: 1 });
    await bos.fs.mkdir("d");
    await expect(bos.fs.appendText("d", "x")).rejects.toMatchObject({ code: "not_a_file" });
    await expect(bos.fs.copy("log.txt", "c.txt", { toRoot: "nas" })).rejects.toMatchObject({ code: "no_root" });
    expect((await bos.fs.copy("log.txt", "c.txt", { toRoot: "local" })).entries).toBe(1);
    await expect(bos.fs.cancel("j")).rejects.toMatchObject({ code: "bad_args" });
  });
});
