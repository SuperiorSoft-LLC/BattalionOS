// @vitest-environment jsdom
// SPDX-License-Identifier: MPL-2.0
// CRUD-8: text pattern / email format, the relation picker following its collection, one shared watch per store.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  checkValues, CollectionProvider, CreateView, loadCollection, memoryStore, parseCollection, RelationSourceProvider, sharedWatch,
  storesRelationSource, TableView, type RecordStore,
} from "../src/index";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const users = loadCollection({ format: 1, slug: "users", labelSingular: "User", fields: [
  { name: "name", type: "text", required: true },
  { name: "email", type: "text", format: "email", label: "Email" },
  { name: "code", type: "text", pattern: "[A-Z]{3}", patternMessage: "Code is three capitals" },
] });

describe("text pattern and format", () => {
  it("email format refuses a bad address and keeps a good one", () => {
    expect(checkValues(users, { name: "a", email: "not-an-address" })).toEqual({ ok: false, errors: { email: "Email must be an email address" } });
    expect(checkValues(users, { name: "a", email: " ann@example.com " })).toEqual({ ok: true, values: { name: "a", email: "ann@example.com" } });
  });
  it("pattern matches the whole value, with its own message", () => {
    expect(checkValues(users, { name: "a", code: "ABCD" })).toEqual({ ok: false, errors: { code: "Code is three capitals" } });
    expect(checkValues(users, { name: "a", code: "ABC" }).ok).toBe(true);
  });
  it("a definition with a bad pattern or format is refused with a path", () => {
    const r = parseCollection({ format: 1, slug: "a", fields: [{ name: "t", type: "text", pattern: "([", format: "phone" }] });
    expect(r.ok ? [] : r.problems.map((p) => p.path)).toEqual(["fields[0].pattern", "fields[0].format"]);
  });
});

describe("sharedWatch", () => {
  it("starts one store watch for many subscribers and stops it after the last", async () => {
    const base = memoryStore(users);
    const stop = vi.fn();
    const watch = vi.fn(async (fn: () => void) => (base.watch!(fn).then((s) => () => (s(), stop()))));
    const store: RecordStore = { ...base, watch };
    const a = vi.fn(), b = vi.fn();
    const sa = await sharedWatch(store)!(a);
    const sb = await sharedWatch(store)!(b);
    expect(watch).toHaveBeenCalledTimes(1);
    await base.create({ name: "x" });
    expect([a.mock.calls.length, b.mock.calls.length]).toEqual([1, 1]);
    sa();
    await Promise.resolve();
    expect(stop).not.toHaveBeenCalled();
    sb();
    await new Promise((r) => setTimeout(r, 0));
    expect(stop).toHaveBeenCalledTimes(1);
    await sharedWatch(store)!(a); // a new subscriber starts a new watch
    expect(watch).toHaveBeenCalledTimes(2);
  });
  it("is undefined for a store without watch", () => {
    const { watch: _w, ...plain } = memoryStore(users);
    expect(sharedWatch(plain)).toBeUndefined();
  });
});

let el: HTMLDivElement;
let root: Root;
beforeEach(() => {
  el = document.createElement("div");
  document.body.appendChild(el);
  root = createRoot(el);
});
afterEach(() => {
  act(() => root.unmount());
  el.remove();
});
const wait = (ms = 250) => act(() => new Promise((r) => setTimeout(r, ms)));

describe("in the views", () => {
  it("the relation picker shows a person added on the same page without a reopen", async () => {
    const people = loadCollection({ format: 1, slug: "people", labelSingular: "Person", fields: [{ name: "name", type: "text", required: true }] });
    const tasks = loadCollection({ format: 1, slug: "tasks", labelSingular: "Task", fields: [
      { name: "title", type: "text" }, { name: "owner", type: "relation", collection: "people" },
    ] });
    const peopleStore = memoryStore(people);
    const source = storesRelationSource({ people: { collection: people, store: peopleStore } });
    await act(async () =>
      root.render(
        <RelationSourceProvider source={source}>
          <CollectionProvider collection={tasks} store={memoryStore(tasks)}>
            <CreateView />
          </CollectionProvider>
        </RelationSourceProvider>,
      ),
    );
    await wait(10);
    const owner = () => [...el.querySelectorAll<HTMLOptionElement>('[data-field="owner"] option')].map((o) => o.text);
    expect(owner()).toEqual(["(no records in people)"]);
    await act(async () => void (await peopleStore.create({ name: "Bea" })));
    await wait(10);
    expect(owner()).toEqual(["(none)", "Bea"]);
  });

  it("two tables over one collection share one watch and both update live", async () => {
    const base = memoryStore(users);
    const watch = vi.fn(base.watch!);
    const store: RecordStore = { ...base, watch };
    await act(async () =>
      root.render(
        <CollectionProvider collection={users} store={store}>
          <TableView />
          <TableView />
        </CollectionProvider>,
      ),
    );
    await wait(10);
    expect(watch).toHaveBeenCalledTimes(1);
    await act(async () => void (await base.create({ name: "Cy" }))); // another writer: not through the provider
    await wait();
    const tables = el.querySelectorAll("table");
    expect(tables).toHaveLength(2);
    for (const t of tables) expect(t.textContent).toContain("Cy");
  });
});
