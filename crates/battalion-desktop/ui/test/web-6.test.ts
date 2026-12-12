// SPDX-License-Identifier: MPL-2.0
// WEB-6: the in-app picker replaces the native file dialogs on a browser host: the pickers of an app's page ask the page's picker
// host; the Files api lists, uploads (CSRF, octet-stream) and names the download URL; a new request cancels the old.
import { describe, expect, it } from "vitest";
import { createWebOs } from "../src/os";
import { createFilesApi, createPickerHost, encodePath, joinPath, parentOf, pickable, sortEntries, type FileEntry } from "../src/webFiles";
import type { SocketLike, WebAuth } from "../src/webTransport";

const loc = { protocol: "http:", host: "127.0.0.1:9", assign: () => {} };
const auth: WebAuth = { session: async () => ({ signedIn: true, login: true, csrf: "tok" }), login: async () => ({ signedIn: true }), setup: async () => {}, logout: async () => {}, csrf: () => undefined };
const socket = (): SocketLike => ({ send() {}, close() {}, onopen: null, onmessage: null, onclose: null, onerror: null });
const ok = (value: unknown, status = 200) => new Response(JSON.stringify({ ok: true, value }), { status });

describe("the in-app picker", () => {
  it("a web Os answers the page's pickers from the picker host, not from a native dialog", async () => {
    const picker = createPickerHost();
    const os = createWebOs({ location: loc, auth, socket, picker });
    const p = os.framePickFile("app", "Open a photo");
    expect(picker.current()).toMatchObject({ kind: "file", title: "Open a photo" });
    picker.current()!.done("pics/cat.png");
    expect(await p).toBe("pics/cat.png");
    expect(picker.current()).toBeNull();
    const q = os.framePickFolder("app");
    expect(picker.current()).toMatchObject({ kind: "folder", title: "Choose a folder" });
    picker.current()!.done(null);
    expect(await q).toBeNull();
  });

  it("a new request cancels the one on screen", async () => {
    const picker = createPickerHost();
    const first = picker.request("file");
    const second = picker.request("folder", "Where?");
    expect(await first).toBeNull();
    expect(picker.current()?.title).toBe("Where?");
    picker.current()!.done("docs");
    expect(await second).toBe("docs");
  });

  it("lists a folder, pages with the cursor, uploads with the CSRF token, and names the download", async () => {
    const seen: { url: string; init?: RequestInit }[] = [];
    const fetch = (async (url: string, init?: RequestInit) => {
      seen.push({ url, init });
      return url.startsWith("/v1/upload") ? ok({ size: 3 }) : ok({ entries: [{ name: "a b.txt", kind: "file", size: 3 }], cursor: "7" });
    }) as unknown as typeof globalThis.fetch;
    const api = createFilesApi({ fetch, csrf: async () => "tok" });
    expect(await api.list("my docs/é", "5")).toEqual({ entries: [{ name: "a b.txt", kind: "file", size: 3 }], cursor: "7" });
    expect(seen[0]!.url).toBe("/v1/files/my%20docs/%C3%A9?cursor=5");
    await api.upload("my docs/a b.txt", new Blob(["abc"]), true);
    expect(seen[1]!.url).toBe("/v1/upload?path=my%20docs%2Fa%20b.txt&overwrite=1");
    expect(seen[1]!.init).toMatchObject({ method: "POST", credentials: "same-origin" });
    expect(seen[1]!.init!.headers).toMatchObject({ "content-type": "application/octet-stream", "x-bos-csrf": "tok" });
    expect(api.downloadUrl("my docs/a b.txt")).toBe("/v1/files/my%20docs/a%20b.txt");
  });

  it("a refusal of the server reaches the sheet as its code and text", async () => {
    const fetch = (async () => new Response(JSON.stringify({ ok: false, code: "too_large", error: "too large: more than 1 MB (fs.maxUploadMb)" }), { status: 413 })) as unknown as typeof globalThis.fetch;
    const api = createFilesApi({ fetch, csrf: async () => "tok" });
    await expect(api.upload("big.bin", new Blob(["x"]))).rejects.toMatchObject({ code: "too_large", message: expect.stringContaining("fs.maxUploadMb") });
  });

  it("paths, order and what may be chosen", () => {
    expect(joinPath("", "a")).toBe("a");
    expect(joinPath("a/b", "c")).toBe("a/b/c");
    expect(parentOf("a/b/c")).toBe("a/b");
    expect(parentOf("a")).toBe("");
    expect(encodePath("a b/ü")).toBe("a%20b/%C3%BC");
    const e: FileEntry[] = [{ name: "z.txt", kind: "file", size: 1 }, { name: "b", kind: "dir", size: 0 }, { name: "a.txt", kind: "file", size: 1 }];
    expect(sortEntries(e).map((x) => x.name)).toEqual(["b", "a.txt", "z.txt"]);
    expect(pickable(e[0]!, "file")).toBe(true);
    expect(pickable(e[0]!, "folder")).toBe(false);
    expect(pickable(e[1]!, "folder")).toBe(true);
  });
});
