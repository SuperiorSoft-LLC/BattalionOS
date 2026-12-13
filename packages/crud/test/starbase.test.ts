// SPDX-License-Identifier: MPL-2.0
// CRUD-SB-1: the StarBase store against a fake fetch that answers as starbase 0.3.0-dev.1 was measured to
// (docs/crud/STARBASE.md): paging by cursor, ETag versions, If-Match, Idempotency-Key, partial PATCH, error bodies.
import { describe, expect, it } from "vitest";
import {
  loadCollection, starbaseCollection, starbaseCollections, starbaseDocToRecord, starbaseError, starbaseOsFetch, starbaseStore, StoreError,
  type StarbaseFetch, type StarbaseResponse,
} from "../src/index";

const pages = loadCollection({ format: 1, slug: "pages", label: "Pages", titleField: "title", fields: [
  { name: "title", type: "text", required: true, maxLength: 200 },
  { name: "slug", type: "text", unique: true, maxLength: 64, pattern: "[a-z][a-z0-9-]{0,63}", slugFrom: "title" },
  { name: "body", type: "multiline" },
  { name: "in_nav", type: "boolean" },
  { name: "nav_order", type: "number", integer: true },
] });

interface Call { method: string; url: string; headers: Record<string, string>; body?: unknown }

function res(status: number, body?: unknown, etag?: string): StarbaseResponse {
  return {
    status,
    headers: { get: (n: string) => (n.toLowerCase() === "etag" ? etag ?? null : null) },
    text: async () => (body === undefined ? "" : JSON.stringify(body)),
  };
}

/** A small StarBase: one collection `pages`, uuid-like ids in creation order, versions in the ETag. */
function fakeStarbase(opts: { token?: string; pageMax?: number } = {}) {
  const docs = new Map<string, { doc: Record<string, unknown>; v: number }>();
  const keys = new Map<string, Record<string, unknown>>();
  const calls: Call[] = [];
  let n = 0;
  let clock = 0;
  const now = () => `2026-12-13T20:00:${String(Math.floor(clock++ / 2)).padStart(2, "0")}Z`; // second precision, two writes per second
  const fetch: StarbaseFetch = async (url, init) => {
    const body = init.body === undefined ? undefined : JSON.parse(init.body);
    calls.push({ method: init.method, url, headers: init.headers, body });
    const u = new URL(url);
    const m = /^\/api\/v1\/c\/pages(?:\/([^/]+))?$/.exec(u.pathname);
    if (!m) return res(404, { error: "not_found", message: "no such route" });
    const id = m[1];
    const write = init.method !== "GET";
    if (write && opts.token && init.headers.Authorization !== `Bearer ${opts.token}`)
      return res(401, { error: "unauthorized", message: "sign in required" });
    if (!id && init.method === "GET") {
      const limit = Math.min(Number(u.searchParams.get("limit") ?? 20), opts.pageMax ?? 100);
      const all = [...docs.keys()].sort();
      const cursor = u.searchParams.get("cursor");
      const start = cursor ? all.indexOf(cursor) + 1 : 0;
      const items = all.slice(start, start + limit).map((k) => docs.get(k)!.doc);
      const next = start + limit < all.length ? all[start + limit - 1]! : null;
      return res(200, { items, nextCursor: next });
    }
    if (!id && init.method === "POST") {
      const key = init.headers["Idempotency-Key"];
      if (!key) return res(400, { error: "idempotency_key_required", message: "Idempotency-Key is required" });
      if (keys.has(key)) return res(201, keys.get(key));
      if (!body.title) return res(400, { error: "required", message: "title is required", field: "title" });
      for (const d of docs.values()) if (body.slug && d.doc.slug === body.slug) return res(409, { error: "conflict", message: "slug is already taken", field: "slug" });
      const at = now();
      const doc = { id: `0190000${String(++n).padStart(4, "0")}-aaaa-7aaa-8aaa-aaaaaaaaaaaa`, created_at: at, updated_at: at, ...body };
      docs.set(doc.id, { doc, v: 1 });
      keys.set(key, doc);
      return res(201, doc, '"1"');
    }
    const d = id ? docs.get(id) : undefined;
    if (!d) return res(404, { error: "not_found", message: "not found" });
    const ifMatch = init.headers["If-Match"];
    if (write && ifMatch && ifMatch !== `"${d.v}"`) return res(412, { error: "precondition_failed", message: "version mismatch" });
    if (init.method === "GET") return res(200, d.doc, `"${d.v}"`);
    if (init.method === "PATCH") {
      for (const [k, v] of Object.entries(body as Record<string, unknown>)) {
        if (v === null) d.doc[k] = null; else d.doc[k] = v;
      }
      d.doc.updated_at = now();
      d.v++;
      return res(200, d.doc, `"${d.v}"`);
    }
    if (init.method === "DELETE") {
      docs.delete(id!);
      return res(204);
    }
    return res(405, { error: "method_not_allowed", message: "no" });
  };
  return { fetch, calls, docs };
}

const base = "http://sb.test/api";

describe("starbaseStore", () => {
  it("creates, lists, reads, edits and deletes over the REST API", async () => {
    const sb = fakeStarbase({ token: "sbt_x_y" });
    let k = 0;
    const s = starbaseStore({ baseUrl: base + "/", collection: pages, token: "sbt_x_y", fetch: sb.fetch, idempotencyKey: () => `key-${++k}` });
    expect(s.where).toBe("starbase: http://sb.test/api/v1/c/pages");
    expect(await s.list()).toEqual({ records: [], invalid: [] });

    const a = await s.create({ title: "Hello World", body: "x", id: "forged", createdAt: "x" });
    expect(a).toMatchObject({ title: "Hello World", slug: "hello-world", body: "x" });
    expect(a.createdAt).toBe("2026-12-13T20:00:00Z");
    const post = sb.calls.at(-1)!;
    expect(post.method).toBe("POST");
    expect(post.url).toBe("http://sb.test/api/v1/c/pages");
    expect(post.headers["Idempotency-Key"]).toBe("key-1");
    expect(post.headers.Authorization).toBe("Bearer sbt_x_y");
    expect(post.headers["Content-Type"]).toBe("application/json");
    expect(post.body).toEqual({ title: "Hello World", slug: "hello-world", body: "x" }); // field keys only

    expect((await s.get(a.id))!.title).toBe("Hello World");
    expect(await s.get("no-such")).toBeUndefined();
    expect(await s.get("../x")).toBeUndefined();

    const b = await s.update!(a.id, { title: "Hello again", in_nav: true });
    const patch = sb.calls.at(-1)!;
    expect(patch.method).toBe("PATCH");
    expect(patch.headers["If-Match"]).toBe('"1"');
    // Every field is sent: a value left out is cleared with null (CRUD's update replaces the values).
    expect(patch.body).toEqual({ title: "Hello again", slug: "hello-again", body: null, in_nav: true, nav_order: null });
    expect(b).toMatchObject({ id: a.id, title: "Hello again", in_nav: true });
    expect(b).not.toHaveProperty("body"); // null comes back and is dropped
    expect(b.createdAt).toBe(a.createdAt);

    await s.remove!(a.id);
    expect(sb.calls.at(-1)!.method).toBe("DELETE");
    expect((await s.list()).records).toEqual([]);
    await expect(s.remove!(a.id)).rejects.toMatchObject({ code: "not_found" });
    await expect(s.update!(a.id, { title: "x" })).rejects.toMatchObject({ code: "not_found" });
  });

  it("follows nextCursor through every page, oldest first", async () => {
    const sb = fakeStarbase({ pageMax: 2 });
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: sb.fetch, pageSize: 2 });
    for (let i = 1; i <= 5; i++) await s.create({ title: `P${i}` });
    sb.calls.length = 0;
    const l = await s.list();
    expect(l.records.map((r) => r.title)).toEqual(["P1", "P2", "P3", "P4", "P5"]);
    expect(sb.calls.map((c) => new URL(c.url).search)).toEqual([
      "?limit=2",
      `?limit=2&cursor=${encodeURIComponent(l.records[1]!.id)}`,
      `?limit=2&cursor=${encodeURIComponent(l.records[3]!.id)}`,
    ]);
    expect(sb.calls.every((c) => !c.headers.Authorization)).toBe(true); // anonymous read
  });

  it("stops on a cursor the server repeats", async () => {
    const doc = { id: "a1", created_at: "t", updated_at: "t", title: "Only" };
    let calls = 0;
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: async () => (calls++, res(200, { items: [doc], nextCursor: "same" })) });
    expect((await s.list()).records).toHaveLength(2);
    expect(calls).toBe(2);
  });

  it("lists a document that fails the collection's checks as invalid, with the reason", async () => {
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: async () => res(200, { items: [
      { id: "a1", created_at: "t", updated_at: "t", title: "Good", slug: "good", body: null },
      { id: "a2", created_at: "t", updated_at: "t", title: null },
    ], nextCursor: null }) });
    const l = await s.list();
    expect(l.records).toEqual([{ id: "a1", createdAt: "t", updatedAt: "t", title: "Good", slug: "good" }]);
    expect(l.invalid).toEqual([{ key: "a2", reason: "title is required" }]);
  });

  it("refuses bad values before any call", async () => {
    const sb = fakeStarbase();
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: sb.fetch });
    await expect(s.create({ body: "no title" })).rejects.toMatchObject({ code: "invalid", fields: { title: "title is required" } });
    await expect(s.create({ title: "x", nav_order: 1.5 })).rejects.toMatchObject({ code: "invalid", fields: { nav_order: expect.any(String) } });
    expect(sb.calls).toHaveLength(0);
  });

  it("runs beforeWrite on create and update (current record on update)", async () => {
    const sb = fakeStarbase();
    const seen: unknown[] = [];
    const s = starbaseStore({
      baseUrl: base, collection: pages, fetch: sb.fetch,
      beforeWrite: (v, cur) => (seen.push(cur?.title), { ...v, nav_order: 7 }),
    });
    const a = await s.create({ title: "A" });
    expect(a.nav_order).toBe(7);
    await s.update!(a.id, { title: "B" });
    expect(seen).toEqual([undefined, "A"]);
  });

  it("a stale If-Match is a conflict (another writer between the GET and the PATCH)", async () => {
    const sb = fakeStarbase();
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: sb.fetch });
    const a = await s.create({ title: "A" });
    const real = sb.fetch;
    const racing: StarbaseFetch = async (url, init) => {
      if (init.method === "PATCH") sb.docs.get(a.id)!.v++; // someone else saved meanwhile
      return real(url, init);
    };
    const s2 = starbaseStore({ baseUrl: base, collection: pages, fetch: racing });
    await expect(s2.update!(a.id, { title: "B" })).rejects.toMatchObject({ code: "conflict" });
    expect(sb.docs.get(a.id)!.doc.title).toBe("A");
    void s;
  });

  it("expectUpdatedAt: a later updatedAt, or the same second with another version, is a conflict", async () => {
    const sb = fakeStarbase();
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: sb.fetch });
    const other = starbaseStore({ baseUrl: base, collection: pages, fetch: sb.fetch });
    const a = await s.create({ title: "A" }); // 20:00:00
    const opened = (await s.get(a.id))!; // version 1 seen
    // The other writer saves within the same second (the fake clock gives two writes per second).
    const b = await other.update!(a.id, { title: "B" });
    expect(b.updatedAt).toBe(opened.updatedAt);
    await expect(s.update!(a.id, { title: "C" }, { expectUpdatedAt: opened.updatedAt })).rejects.toMatchObject({ code: "conflict" });
    // A plainly older updatedAt is a conflict too.
    await other.update!(a.id, { title: "D" });
    await expect(s.update!(a.id, { title: "E" }, { expectUpdatedAt: "2000-01-01T00:00:00Z" })).rejects.toMatchObject({ code: "conflict" });
    // Fresh read: the edit goes through.
    const fresh = (await s.get(a.id))!;
    expect((await s.update!(a.id, { title: "F" }, { expectUpdatedAt: fresh.updatedAt })).title).toBe("F");
  });

  it("a create that got no answer is sent again with the same Idempotency-Key: one record", async () => {
    const sb = fakeStarbase();
    let drop = true;
    const flaky: StarbaseFetch = async (url, init) => {
      const r = await sb.fetch(url, init); // the server did it...
      if (init.method === "POST" && drop) {
        drop = false;
        throw new TypeError("Failed to fetch"); // ...but the answer was lost
      }
      return r;
    };
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: flaky });
    const rec = await s.create({ title: "Once" });
    const posts = sb.calls.filter((c) => c.method === "POST");
    expect(posts).toHaveLength(2);
    expect(posts[0]!.headers["Idempotency-Key"]).toBe(posts[1]!.headers["Idempotency-Key"]);
    expect(sb.docs.size).toBe(1);
    expect(rec.title).toBe("Once");
  });

  it("gives up after createRetries with code io", async () => {
    let n = 0;
    const s = starbaseStore({ baseUrl: base, collection: pages, createRetries: 2, fetch: async () => { n++; throw new TypeError("offline"); } });
    await expect(s.create({ title: "x" })).rejects.toMatchObject({ code: "io", message: expect.stringContaining("StarBase did not answer (offline)") });
    expect(n).toBe(3);
  });

  it("maps StarBase's field errors onto the field", async () => {
    const sb = fakeStarbase();
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: sb.fetch });
    await s.create({ title: "Taken", slug: "taken" });
    await expect(s.create({ title: "Other", slug: "taken" })).rejects.toMatchObject({ code: "invalid", fields: { slug: "slug is already taken" } });
  });

  it("a token function is asked before each call; no token on a write is permission", async () => {
    const sb = fakeStarbase({ token: "t2" });
    let asked = 0;
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: sb.fetch, token: async () => (asked++, "t2") });
    await s.create({ title: "A" });
    expect(asked).toBe(1);
    const anon = starbaseStore({ baseUrl: base, collection: pages, fetch: sb.fetch });
    await expect(anon.create({ title: "B" })).rejects.toMatchObject({ code: "permission" });
  });

  it("uses the StarBase name when it differs from the slug; accepts a base ending in /v1", async () => {
    const urls: string[] = [];
    const s = starbaseStore({ baseUrl: "http://h/api/v1", collection: pages, name: "site_pages", fetch: async (u) => (urls.push(u), res(200, { items: [], nextCursor: null })) });
    await s.list();
    expect(urls).toEqual(["http://h/api/v1/c/site_pages?limit=100"]);
  });

  it("an answer that is not a page or not a record is io", async () => {
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: async () => res(200, "<html>") });
    await expect(s.list()).rejects.toMatchObject({ code: "io" });
    const s2 = starbaseStore({ baseUrl: base, collection: pages, fetch: async () => res(201, { nope: 1 }) });
    await expect(s2.create({ title: "x" })).rejects.toMatchObject({ code: "io" });
  });

  it("server errors on get are thrown, not read as missing", async () => {
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: async () => res(500, { error: "internal", message: "boom" }) });
    await expect(s.get("a1")).rejects.toMatchObject({ code: "io", message: "cannot read pages/a1: boom" });
  });
});

describe("starbaseError", () => {
  const cases: [number, unknown, string, Record<string, string>?][] = [
    [400, { error: "required", message: "title is required", field: "title" }, "invalid", { title: "title is required" }],
    [400, { error: "invalid", message: "must be an integer", field: "nav_order" }, "invalid", { nav_order: "must be an integer" }],
    [400, { error: "unknown_field", message: "no such field", field: "x" }, "invalid", { x: "no such field" }],
    [400, { error: "read_only", message: "read only", field: "id" }, "invalid", { id: "read only" }],
    [400, { error: "idempotency_key_required", message: "k" }, "io"],
    [400, { error: "bad_cursor", message: "c" }, "io"],
    [400, { error: "bad_id", message: "b" }, "not_found"],
    [401, { error: "invalid_token", message: "bad token" }, "permission"],
    [403, { error: "missing_scope", message: "this credential lacks the scope content:write:pages" }, "forbidden"],
    [404, { error: "not_found", message: "not found" }, "not_found"],
    [409, { error: "conflict", message: "slug is already taken", field: "slug" }, "invalid", { slug: "slug is already taken" }],
    [409, { error: "conflict", message: "a, b clash", field: "a,b" }, "invalid", { a: "a, b clash", b: "a, b clash" }],
    [409, { error: "limit_reached", message: "quota" }, "io"],
    [412, { error: "precondition_failed", message: "v" }, "conflict"],
    [428, { error: "precondition_required", message: "v" }, "conflict"],
    [413, { error: "too_large", message: "too big" }, "too_large"],
    [429, { error: "rate_limited", message: "slow down" }, "io"],
    [502, undefined, "io"],
  ];
  it.each(cases)("%i %j -> %s", (status, body, code, fields) => {
    const e = starbaseError(status, body, "doing");
    expect(e).toBeInstanceOf(StoreError);
    expect(e.code).toBe(code);
    expect(e.fields).toEqual(fields);
  });
  it("a body without a message says the status", () => {
    expect(starbaseError(502, undefined, "cannot list").message).toBe("cannot list: HTTP 502");
  });
});

describe("starbaseDocToRecord", () => {
  it("renames the timestamps and drops nulls", () => {
    expect(starbaseDocToRecord({ id: "a", created_at: "c", updated_at: "u", title: "t", body: null })).toEqual({ id: "a", createdAt: "c", updatedAt: "u", title: "t" });
  });
});

describe("starbaseCollection", () => {
  // The starbase-basic-site pair (cms/collections/pages.json and its cms/crud twin).
  const pagesDef = {
    name: "pages",
    behaviors: ["timestamps"],
    fields: [
      { name: "title", type: "text", required: true, max_length: 200 },
      { name: "slug", type: "text", unique: true, max_length: 64, pattern: "[a-z][a-z0-9-]{0,63}" },
      { name: "body", type: "text" },
      { name: "in_nav", type: "boolean" },
      { name: "nav_order", type: "integer" },
    ],
    hooks: [{ on: "beforeCreate", use: "slugify:slug<-title" }],
  };

  it("maps the site's pages definition onto its CRUD twin", () => {
    const r = starbaseCollection(pagesDef);
    expect(r.name).toBe("pages");
    expect(r.skipped).toEqual([]);
    expect(r.collection).toMatchObject({ format: 1, slug: "pages", label: "Pages", labelSingular: "Page", titleField: "title" });
    expect(r.collection.fields).toEqual([
      { name: "title", label: "Title", required: true, type: "text", maxLength: 200 },
      { name: "slug", label: "Slug", type: "text", maxLength: 64, pattern: "[a-z][a-z0-9-]{0,63}", unique: true, slugFrom: "title" },
      { name: "body", label: "Body", type: "multiline" },
      { name: "in_nav", label: "In nav", type: "boolean" },
      { name: "nav_order", label: "Nav order", type: "number", integer: true },
    ]);
  });

  it("reads a /v1/schema entry: server-set fields and meta keys are left out", () => {
    const entry = { ...pagesDef, fields: [...pagesDef.fields,
      { name: "created_at", type: "text", read_only: true },
      { name: "updated_at", type: "text", read_only: true },
      { name: "published_at", type: "text", read_only: true },
    ] };
    const r = starbaseCollection(entry);
    expect(r.collection.fields.map((f) => f.name)).toEqual(["title", "slug", "body", "in_nav", "nav_order"]);
    expect(r.skipped).toEqual([{ field: "published_at", reason: "set by the server" }]);
  });

  it("maps every type it can and skips the rest with the reason", () => {
    const r = starbaseCollection({ name: "blog_posts", fields: [
      { name: "name", type: "text", max_length: 80 },
      { name: "price", type: "decimal", min: 0 },
      { name: "rank", type: "integer", min: 0, max: 10, unique: true },
      { name: "status", type: "enumeration", values: ["draft", "live"] },
      { name: "author", type: "relation", target: "site_people" },
      { name: "co_authors", type: "relation", target: "people", kind: "many" },
      { name: "labels", type: "array", items: "text", max_items: 5, max_length: 20 },
      { name: "scores", type: "array", items: "integer" },
      { name: "secret", type: "password" },
      { name: "token", type: "text", write_only: true },
      { name: "settings", type: "json" },
      { name: "_hidden", type: "text" },
    ] });
    expect(r.collection.slug).toBe("blog-posts");
    expect(r.collection.label).toBe("Blog posts");
    expect(r.collection.labelSingular).toBe("Blog post");
    expect(starbaseCollection({ name: "categories", fields: [{ name: "t", type: "text" }] }).collection.labelSingular).toBe("Category");
    expect(starbaseCollection({ name: "status", fields: [{ name: "t", type: "text" }] }).collection.labelSingular).toBe("Status");
    expect(r.collection.titleField).toBe("name");
    expect(r.collection.fields).toEqual([
      { name: "name", label: "Name", type: "text", maxLength: 80 },
      { name: "price", label: "Price", type: "number", min: 0 },
      { name: "rank", label: "Rank", type: "number", integer: true, min: 0, max: 10, unique: true },
      { name: "status", label: "Status", type: "select", options: ["draft", "live"] },
      { name: "author", label: "Author", type: "relation", collection: "site-people" },
      { name: "labels", label: "Labels", type: "tags", maxItems: 5, maxLength: 20 },
    ]);
    expect(r.skipped.map((s) => s.field)).toEqual(["co_authors", "scores", "secret", "token", "settings", "_hidden"]);
  });

  it("a definition with no usable field is bad_definition", () => {
    expect(() => starbaseCollection({ name: "x", fields: [{ name: "s", type: "json" }] })).toThrow(expect.objectContaining({ code: "bad_definition" }));
    expect(() => starbaseCollection({})).toThrow(expect.objectContaining({ code: "bad_definition" }));
  });
});

describe("starbaseCollections", () => {
  it("lists /v1/schema, each entry converted or with its problem", async () => {
    const urls: string[] = [];
    const list = await starbaseCollections({
      baseUrl: base,
      fetch: async (u) => (urls.push(u), res(200, { caller: { signed_in: false }, collections: [
        { name: "pages", description: "The pages", fields: [{ name: "title", type: "text", required: true }], ops: { list: { access: "all" } } },
        { name: "blobs", fields: [{ name: "data", type: "bytea" }] },
      ] })),
    });
    expect(urls).toEqual(["http://sb.test/api/v1/schema"]);
    expect(list[0]).toMatchObject({ name: "pages", description: "The pages", ops: { list: { access: "all" } } });
    expect(list[0]!.result!.collection.fields.map((f) => f.name)).toEqual(["title"]);
    expect(list[1]!.result).toBeUndefined();
    expect(list[1]!.problem).toContain("blobs");
  });
});

describe("starbaseOsFetch", () => {
  it("sends each call through the OS's net.fetch and reads its answer", async () => {
    const sent: unknown[] = [];
    const fetch = starbaseOsFetch(async (cmd, args) => {
      sent.push([cmd, args]);
      return { status: 201, statusText: "Created", headers: { etag: '"1"', "content-type": "application/json" }, body: JSON.stringify({ id: "a1", created_at: "t", updated_at: "t", title: "Hi" }), url: "x" };
    });
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch, token: "tok", idempotencyKey: () => "k1" });
    expect(await s.create({ title: "Hi" })).toMatchObject({ id: "a1", title: "Hi", slug: "hi" });
    expect(sent).toEqual([["os_cap_call", { cmd: "net.fetch", args: {
      url: "http://sb.test/api/v1/c/pages", method: "POST",
      headers: { Accept: "application/json", "Idempotency-Key": "k1", Authorization: "Bearer tok", "Content-Type": "application/json" },
      body: JSON.stringify({ title: "Hi", slug: "hi" }),
    } }]]);
  });
  it("an origin the OS refuses is io with the OS's text", async () => {
    const s = starbaseStore({ baseUrl: base, collection: pages, fetch: starbaseOsFetch(async () => { throw new Error("origin not granted [origin]"); }) });
    await expect(s.list()).rejects.toMatchObject({ code: "io", message: expect.stringContaining("origin not granted [origin]") });
  });
});
