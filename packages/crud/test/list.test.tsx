// @vitest-environment jsdom
// SPDX-License-Identifier: MPL-2.0
// The list: queryRecords (pure), the fs watch against the SDK's local backend, and TableView in a DOM.
import { localTransport } from "@battalionos/app-api";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  CollectionProvider, columnsOf, fsStore, loadCollection, memoryStore, queryRecords, TableView, useRecordList,
  type CrudRecord, type OsCall, type RecordStore,
} from "../src/index";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const c = loadCollection({ format: 1, slug: "notes", label: "Notes", labelSingular: "Note", titleField: "title", fields: [
  { name: "body", type: "text", label: "Body" },
  { name: "title", type: "text", label: "Title", required: true },
] });

const rec = (n: number, title: string, body?: string): CrudRecord => ({
  id: `id${String(n).padStart(3, "0")}`, createdAt: new Date(Date.UTC(2026, 10, 1, 0, n)).toISOString(),
  updatedAt: new Date(Date.UTC(2026, 10, 1, 0, n)).toISOString(), title, ...(body ? { body } : {}),
});
const recs = [rec(1, "banana", "yellow"), rec(2, "Apple"), rec(3, "cherry", "red apple"), rec(4, "item 10"), rec(5, "item 9")];

describe("queryRecords", () => {
  it("sorts newest first by default", () => {
    expect(queryRecords(c, recs).rows.map((r) => r.title)).toEqual(["item 9", "item 10", "cherry", "Apple", "banana"]);
  });
  it("sorts by any field, case-insensitive and numeric, missing values last both ways", () => {
    expect(queryRecords(c, recs, { sort: "title", dir: "asc" }).rows.map((r) => r.title)).toEqual(["Apple", "banana", "cherry", "item 9", "item 10"]);
    expect(queryRecords(c, recs, { sort: "body", dir: "asc" }).rows.map((r) => r.id)).toEqual(["id003", "id001", "id002", "id004", "id005"]);
    expect(queryRecords(c, recs, { sort: "body", dir: "desc" }).rows.map((r) => r.id).slice(0, 2)).toEqual(["id001", "id003"]);
  });
  it("filters on every field, or the named ones", () => {
    const p = queryRecords(c, recs, { filter: " APPLE " });
    expect(p.rows.map((r) => r.id).sort()).toEqual(["id002", "id003"]);
    expect([p.matched, p.total]).toEqual([2, 5]);
    expect(queryRecords(c, recs, { filter: "apple", filterFields: ["title"] }).matched).toBe(1);
  });
  it("pages and clamps the page", () => {
    const p = queryRecords(c, recs, { sort: "id", dir: "asc", pageSize: 2, page: 1 });
    expect([p.rows.map((r) => r.id), p.page, p.pages]).toEqual([["id003", "id004"], 1, 3]);
    expect(queryRecords(c, recs, { pageSize: 2, page: 99 }).page).toBe(2);
    expect(queryRecords(c, [], { pageSize: 2 })).toMatchObject({ rows: [], page: 0, pages: 1 });
    expect(queryRecords(c, recs, { pageSize: 0 }).rows).toHaveLength(5);
  });
  it("derives columns from the schema, the title first", () => {
    expect(columnsOf(c).map((x) => x.key)).toEqual(["title", "body", "createdAt"]);
  });
});

describe("store watch", () => {
  it("fsStore watches the records folder: another writer's create calls onChange", async () => {
    const t = localTransport();
    const call: OsCall = (cmd, args) => t.send(cmd, args);
    const mine = fsStore(call, c, { onEvent: (fn) => t.listen(fn) });
    const other = fsStore(call, c); // another app: no watch
    expect(other.watch).toBeUndefined();
    const onChange = vi.fn();
    const stop = await mine.watch!(onChange);
    await other.create({ title: "from elsewhere" });
    expect(onChange).toHaveBeenCalled();
    stop();
    onChange.mockClear();
    await other.create({ title: "after stop" });
    expect(onChange).not.toHaveBeenCalled();
  });
  it("memoryStore watch fires on create", async () => {
    const s = memoryStore(c);
    const f = vi.fn();
    await s.watch!(f);
    await s.create({ title: "x" });
    expect(f).toHaveBeenCalledTimes(1);
  });
});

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
  vi.useRealTimers();
});
async function render(node: ReactNode) {
  await act(async () => root.render(node));
}
const texts = (s: string) => [...el.querySelectorAll(s)].map((n) => n.textContent);
const titles = () => [...el.querySelectorAll("tbody tr")].map((tr) => tr.querySelector("td")!.textContent);
async function click(node: Element) {
  await act(async () => void node.dispatchEvent(new MouseEvent("click", { bubbles: true })));
}
function type(input: Element, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("TableView", () => {
  it("shows records, sorts, filters, pages", async () => {
    await render(<CollectionProvider collection={c} store={memoryStore(c, { records: recs })}><TableView pageSize={2} /></CollectionProvider>);
    expect(texts("th")).toEqual(["Title", "Body", "Created ▼"]);
    expect(titles()).toEqual(["item 9", "item 10"]);
    expect(el.textContent).toContain("Page 1 of 3");
    await click(el.querySelector("th button")!); // Title, ascending
    expect(titles()).toEqual(["Apple", "banana"]);
    await click(el.querySelector("th button")!); // descending
    expect(titles()).toEqual(["item 10", "item 9"]);
    await click([...el.querySelectorAll("button")].find((b) => b.textContent === "Next")!);
    expect(el.textContent).toContain("Page 2 of 3");
    await act(async () => type(el.querySelector('input[type="search"]')!, "apple"));
    expect(titles().sort()).toEqual(["Apple", "cherry"]);
    expect(el.querySelector(".bcrud-count")!.textContent).toBe("2 of 5");
    expect(el.querySelector(".bcrud-pager")).toBeNull();
    await act(async () => type(el.querySelector('input[type="search"]')!, "zzz"));
    expect(el.textContent).toContain("No notes match “zzz”.");
  });

  it("shows the empty state", async () => {
    await render(<CollectionProvider collection={c} store={memoryStore(c)}><TableView /></CollectionProvider>);
    expect(el.textContent).toContain("No notes yet.");
    expect(el.querySelector("table")).toBeNull();
  });

  it("overrides cells and columns", async () => {
    await render(
      <CollectionProvider collection={c} store={memoryStore(c, { records: recs.slice(0, 1) })}>
        <TableView columns={[...columnsOf(c).slice(0, 1), { key: "len", label: "Length", render: (r) => String((r.title as string).length) }]}
          cells={{ title: (r) => <b>{(r.title as string).toUpperCase()}</b> }} />
      </CollectionProvider>,
    );
    expect(texts("th")).toEqual(["Title", "Length"]);
    expect(texts("tbody td")).toEqual(["BANANA", "6"]);
  });

  it("shows a record another writer adds, without reload (watch)", async () => {
    const t = localTransport();
    const call: OsCall = (cmd, args) => t.send(cmd, args);
    const store = fsStore(call, c, { onEvent: (fn) => t.listen(fn) });
    await render(<CollectionProvider collection={c} store={store}><TableView debounceMs={0} /></CollectionProvider>);
    await act(async () => void (await new Promise((r) => setTimeout(r, 20))));
    await act(async () => void (await fsStore(call, c).create({ title: "live one" })));
    await act(async () => void (await new Promise((r) => setTimeout(r, 50))));
    expect(titles()).toEqual(["live one"]);
  });

  it("polls a store without watch", async () => {
    const inner = memoryStore(c);
    const store: RecordStore = { where: "x", list: () => inner.list(), get: (id) => inner.get(id), create: (v) => inner.create(v) };
    let mode = "";
    function Probe() {
      mode = useRecordList({ pollMs: 20 }).live;
      return null;
    }
    await render(<CollectionProvider collection={c} store={store}><TableView pollMs={20} /><Probe /></CollectionProvider>);
    expect(mode).toBe("poll");
    await act(async () => void (await inner.create({ title: "polled" })));
    await act(async () => void (await new Promise((r) => setTimeout(r, 80))));
    expect(titles()).toEqual(["polled"]);
  });

  it("selects a row", async () => {
    const seen: string[] = [];
    await render(<CollectionProvider collection={c} store={memoryStore(c, { records: recs })}><TableView onSelect={(r) => seen.push(r.id)} /></CollectionProvider>);
    await click(el.querySelector("tbody tr")!);
    expect(seen).toEqual(["id005"]);
  });
});
