// @vitest-environment jsdom
// SPDX-License-Identifier: MPL-2.0
// BLOG-1 gaps: access control (guardStore, provider `can`), unique + slugFrom, the opt-in markdown and tags kinds,
// `where` lists, `beforeWrite`, the url format. Each is additive: the old behaviour is covered by the other test files.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  BUILTIN_FIELD_TYPES, BUILTIN_KINDS, checksOf, checkValues, CollectionProvider, EXTRA_KINDS, guardStore, loadCollection, ManageView,
  markdownText, memoryStore, parseCollection, queryRecords, renderMarkdown, slugify, StoreError, tagsCheck, TableView,
  type Can, type CrudRecord,
} from "../src/index";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const kinds = { ...BUILTIN_KINDS, ...EXTRA_KINDS };
const types = Object.keys(kinds);
const def = {
  format: 1, slug: "items", label: "Items", labelSingular: "Item", fields: [
    { name: "title", type: "text", required: true },
    { name: "slug", type: "text", unique: true, slugFrom: "title", pattern: "[a-z0-9-]+" },
    { name: "owner", type: "text" },
    { name: "state", type: "select", options: ["draft", "live"] },
    { name: "body", type: "markdown" },
    { name: "labels", type: "tags", maxItems: 3 },
    { name: "site", type: "text", format: "url" },
  ],
};
const c = loadCollection(def, types);
const checks = checksOf(kinds);
const at = "2026-11-29T10:00:00.000Z";

describe("schema", () => {
  it("keeps the built-in types as they were; markdown and tags are opt-in", () => {
    expect(BUILTIN_FIELD_TYPES).not.toContain("markdown");
    expect(parseCollection(def).ok).toBe(false);
    expect(parseCollection(def, types).ok).toBe(true);
  });
  it("checks unique, slugFrom and the tags options", () => {
    const bad = parseCollection({ format: 1, slug: "x", fields: [
      { name: "a", type: "text", unique: "yes" },
      { name: "b", type: "text", slugFrom: "nope" },
      { name: "c", type: "tags", maxItems: 0 },
    ] }, types);
    expect(bad.ok ? [] : bad.problems.map((p) => p.path)).toEqual(["fields[0].unique", "fields[1].slugFrom", "fields[2].maxItems"]);
  });
});

describe("values", () => {
  it("slugify", () => expect(slugify("  Héllo, World! 2026 ")).toBe("hello-world-2026"));
  it("slugFrom fills an empty slug and keeps a given one", () => {
    expect(checkValues(c, { title: "My First Post" }, checks)).toEqual({ ok: true, values: { title: "My First Post", slug: "my-first-post" } });
    const r = checkValues(c, { title: "T", slug: "own-slug" }, checks);
    expect(r.ok && r.values.slug).toBe("own-slug");
  });
  it("tags: a comma string or a list, trimmed, duplicates folded, limits", () => {
    expect(tagsCheck.check(c.fields[5]!, " a, b ,A,, c")).toEqual({ value: ["a", "b", "c"] });
    expect(tagsCheck.check(c.fields[5]!, ["x"])).toEqual({ value: ["x"] });
    expect(tagsCheck.check(c.fields[5]!, "a,b,c,d").error).toMatch(/at most 3/);
    expect(tagsCheck.check(c.fields[5]!, [1]).error).toMatch(/list of labels/);
  });
  it("url format", () => {
    expect(checkValues(c, { title: "t", site: "https://example.com/a" }, checks).ok).toBe(true);
    expect(checkValues(c, { title: "t", site: "javascript:alert(1)" }, checks).ok).toBe(false);
  });
});

describe("markdown", () => {
  it("renders the subset", () => {
    const h = renderMarkdown("# Title\n\nSome **bold** and *em* and `code`.\n\n- one\n- two\n\n[link](https://x.dev)");
    expect(h).toContain("<h1>Title</h1>");
    expect(h).toContain("<strong>bold</strong>");
    expect(h).toContain("<em>em</em>");
    expect(h).toContain("<code>code</code>");
    expect(h).toContain("<ul><li>one</li><li>two</li></ul>");
    expect(h).toContain('<a href="https://x.dev" rel="noopener noreferrer">link</a>');
  });
  it("never lets raw HTML or a script url through", () => {
    const h = renderMarkdown('<script>alert(1)</script> [x](javascript:alert(1)) ![i](data:image/png;base64,AA) <img src=x onerror=alert(1)>');
    expect(h).not.toMatch(/<script|<img src=x|href="javascript|src="data/);
    expect(h).toContain("&lt;script&gt;");
  });
  it("markdownText strips the marks", () => expect(markdownText("## Hi\n**a** [b](https://c)")).toBe("Hi a b"));
});

describe("stores", () => {
  it("unique refuses a repeat on create and update, case-insensitively, and allows the record itself", async () => {
    let n = 0;
    const s = memoryStore(c, { checks, makeId: () => `id${++n}` });
    await s.create({ title: "Hello" });
    const e = await s.create({ title: "HELLO" }).catch((x) => x);
    expect(e).toBeInstanceOf(StoreError);
    expect((e as StoreError).fields?.slug).toMatch(/already used/);
    const two = await s.create({ title: "Other" });
    await expect(s.update!(two.id, { title: "x", slug: "hello" })).rejects.toThrow(/already used/);
    await expect(s.update!("id1", { title: "Hello again", slug: "hello" })).resolves.toMatchObject({ slug: "hello" });
  });
  it("beforeWrite changes values on create and update, seeing the stored record", async () => {
    const s = memoryStore(c, {
      checks,
      beforeWrite: (v, cur) => ({ ...v, owner: cur ? `was ${String(cur.state)}` : "new" }),
    });
    const r = await s.create({ title: "a", state: "draft" });
    expect(r.owner).toBe("new");
    expect((await s.update!(r.id, { title: "a", state: "live" })).owner).toBe("was draft");
  });
});

const recs = (): CrudRecord[] => [
  { id: "1", createdAt: at, updatedAt: at, title: "Mine", owner: "u1", state: "draft", labels: ["a"] },
  { id: "2", createdAt: at, updatedAt: at, title: "Theirs", owner: "u2", state: "live", labels: ["b", "a"] },
  { id: "3", createdAt: at, updatedAt: at, title: "Hidden", owner: "u2", state: "draft" },
];
// u1: reads live or own, edits own, deletes nothing, creates only as themselves.
const can: Can = (action, r, v) => {
  if (action === "create") return v === undefined || v.owner === "u1";
  if (action === "read") return r?.state === "live" || r?.owner === "u1";
  if (action === "update") return r?.owner === "u1";
  return false;
};

describe("guardStore", () => {
  it("filters reads and refuses writes with forbidden", async () => {
    const g = guardStore(memoryStore(c, { checks, records: recs() }), can);
    expect((await g.list()).records.map((r) => r.id)).toEqual(["1", "2"]);
    expect(await g.get("3")).toBeUndefined();
    await expect(g.update!("2", { title: "x" })).rejects.toMatchObject({ code: "forbidden" });
    await expect(g.update!("3", { title: "x" })).rejects.toMatchObject({ code: "forbidden" });
    await expect(g.remove!("1")).rejects.toMatchObject({ code: "forbidden" });
    await expect(g.create({ title: "x", owner: "u2" })).rejects.toMatchObject({ code: "forbidden" });
    await expect(g.create({ title: "x", owner: "u1" })).resolves.toMatchObject({ owner: "u1" });
    await expect(g.update!("1", { title: "Mine 2", owner: "u1" })).resolves.toMatchObject({ title: "Mine 2" });
  });
});

describe("where", () => {
  it("keeps equal values, any of a list, and list fields that hold the value", () => {
    expect(queryRecords(c, recs(), { where: { state: "draft" } }).rows.map((r) => r.id).sort()).toEqual(["1", "3"]);
    expect(queryRecords(c, recs(), { where: { owner: ["u1", "u2"], state: "live" } }).rows.map((r) => r.id)).toEqual(["2"]);
    expect(queryRecords(c, recs(), { where: { labels: "a" } }).matched).toBe(2);
    expect(queryRecords(c, recs()).matched).toBe(3);
  });
});

describe("views with can", () => {
  let el: HTMLDivElement;
  let root: Root;
  beforeEach(() => {
    el = document.createElement("div");
    document.body.append(el);
    root = createRoot(el);
  });
  afterEach(() => {
    act(() => root.unmount());
    el.remove();
  });
  const store = memoryStore(c, { checks, records: recs() });
  const buttons = () => [...el.querySelectorAll("button")].map((b) => b.textContent);

  it("hide what the policy forbids and list only readable records", async () => {
    await act(async () =>
      root.render(
        <CollectionProvider collection={c} store={store} kinds={EXTRA_KINDS} can={can}>
          <ManageView />
          <TableView />
        </CollectionProvider>,
      ),
    );
    expect(el.querySelector("form.bcrud-create")).not.toBeNull(); // may create (as themselves)
    expect(el.querySelectorAll("tr[data-record]").length).toBe(2);
    // Newest first: the first row of the read list is "Mine"? Select each and look at the buttons.
    const opt = (t: string) => [...el.querySelectorAll('[role="option"]')].find((o) => o.textContent?.includes(t)) as HTMLElement;
    await act(async () => opt("Mine").click());
    expect(buttons()).toContain("Edit");
    expect(buttons()).not.toContain("Delete");
    await act(async () => opt("Theirs").click());
    expect(buttons()).not.toContain("Edit");
  });
  it("no create form when create is not allowed; no policy = everything as before", async () => {
    const readOnly: Can = (a) => a === "read";
    await act(async () =>
      root.render(
        <CollectionProvider collection={c} store={store} kinds={EXTRA_KINDS} can={readOnly}>
          <ManageView />
        </CollectionProvider>,
      ),
    );
    expect(el.querySelector("form.bcrud-create")).toBeNull();
    expect(buttons()).not.toContain("Edit");
    await act(async () =>
      root.render(
        <CollectionProvider collection={c} store={store} kinds={EXTRA_KINDS}>
          <ManageView />
        </CollectionProvider>,
      ),
    );
    expect(el.querySelector("form.bcrud-create")).not.toBeNull();
    expect(buttons()).toEqual(expect.arrayContaining(["Edit", "Delete"]));
  });
  it("draws markdown and tags", async () => {
    const s = memoryStore(c, { checks, records: [{ id: "m", createdAt: at, updatedAt: at, title: "M", body: "**b**", labels: ["x", "y"] }] });
    await act(async () =>
      root.render(
        <CollectionProvider collection={c} store={s} kinds={EXTRA_KINDS}>
          <ManageView create={false} />
        </CollectionProvider>,
      ),
    );
    expect(el.querySelector(".bcrud-markdown strong")?.textContent).toBe("b");
    expect([...el.querySelectorAll(".bcrud-tag")].map((t) => t.textContent)).toEqual(["x", "y"]);
  });
});
