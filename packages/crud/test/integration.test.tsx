// @vitest-environment jsdom
// SPDX-License-Identifier: MPL-2.0
// CRUD-INT-1: the three slices together. The table (CRUD-4) and the edit form (CRUD-3) draw every field kind (CRUD-5)
// through the registry, not a text fallback; an edit or delete in a memory store reaches a live table; mount's
// "table" and "manage" views.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  CollectionProvider, EditView, loadCollection, memoryRelationSource, memoryStore, mount, RelationSourceProvider, TableView,
  type CrudRecord,
} from "../src/index";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const def = {
  format: 1, slug: "sink", label: "Sink", labelSingular: "Item", titleField: "title", fields: [
    { name: "title", type: "text", label: "Title", required: true },
    { name: "qty", type: "number", label: "Qty", integer: true },
    { name: "done", type: "boolean", label: "Done" },
    { name: "due", type: "date", label: "Due" },
    { name: "size", type: "select", label: "Size", options: ["s", { value: "m", label: "Medium" }] },
    { name: "notes", type: "multiline", label: "Notes" },
    { name: "owner", type: "relation", label: "Owner", collection: "people" },
  ],
};
const sink = loadCollection(def);
const people = loadCollection({ format: 1, slug: "people", fields: [{ name: "name", type: "text" }] });
const ann = { id: "p1", createdAt: "2026-01-01T00:00:00Z", updatedAt: "2026-01-01T00:00:00Z", name: "Ann" };
const item: CrudRecord = {
  id: "r1", createdAt: "2026-02-01T00:00:00Z", updatedAt: "2026-02-01T00:00:00Z",
  title: "Kettle", qty: 1234, done: true, due: "2026-03-04", size: "m", notes: "line one\nline two", owner: "p1",
};
const relations = memoryRelationSource({ people: { collection: people, records: [ann] } });

let el: HTMLElement;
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
const flush = () => act(async () => { await new Promise((r) => setTimeout(r, 0)); });

describe("every kind through the registry", () => {
  it("TableView cells use each kind's display", async () => {
    const store = memoryStore(sink, { records: [item] });
    await act(async () => {
      root.render(
        <CollectionProvider collection={sink} store={store}>
          <RelationSourceProvider source={relations}>
            <TableView live={false} />
          </RelationSourceProvider>
        </CollectionProvider>,
      );
    });
    await flush();
    const cells = [...el.querySelectorAll("tbody td")].map((td) => td.textContent);
    expect(cells).toContain((1234).toLocaleString()); // number display, not "1234"
    expect(cells).toContain("Yes"); // boolean
    expect(cells).toContain("Medium"); // select label, not the value
    expect(cells).toContain("Ann"); // relation title, not the id
    expect(el.querySelector("tbody time[datetime='2026-03-04']")).not.toBeNull(); // date
    expect(el.querySelector("tbody .bcrud-text-multi")?.textContent).toBe("line one\nline two"); // multiline
  });

  it("EditView draws each kind's input with the record's values", async () => {
    const store = memoryStore(sink, { records: [item] });
    await act(async () => {
      root.render(
        <CollectionProvider collection={sink} store={store}>
          <RelationSourceProvider source={relations}>
            <EditView record="r1" />
          </RelationSourceProvider>
        </CollectionProvider>,
      );
    });
    await flush();
    const q = (n: string) => el.querySelector(`[name="${n}"]`) as HTMLInputElement;
    expect(q("qty").type).toBe("number");
    expect(q("qty").value).toBe("1234");
    expect(q("done").type).toBe("checkbox");
    expect(q("done").checked).toBe(true);
    expect(q("due").type).toBe("date");
    expect(q("due").value).toBe("2026-03-04");
    expect(q("size").tagName).toBe("SELECT");
    expect(q("size").value).toBe("m");
    expect(q("notes").tagName).toBe("TEXTAREA");
    expect(q("owner").tagName).toBe("SELECT"); // the relation picker, since a source is given
    expect(q("owner").value).toBe("p1");
  });
});

describe("edit and delete reach a live table", () => {
  it("memoryStore update and remove notify the watch", async () => {
    const store = memoryStore(sink, { records: [item] });
    let n = 0;
    const stop = await store.watch!(() => n++);
    await store.update!("r1", { ...item, title: "Pot" });
    await store.remove!("r1");
    stop();
    expect(n).toBe(2);
  });
});

describe("mount views", () => {
  it("view table draws the table; view manage the page", async () => {
    let m: Awaited<ReturnType<typeof mount>> | undefined;
    await act(async () => {
      m = await mount(el, { collection: def, storage: "memory", view: "table" });
    });
    expect(el.querySelector(".bcrud-table-view")).not.toBeNull();
    act(() => m!.unmount());
    const el2 = document.createElement("div");
    document.body.append(el2);
    await act(async () => {
      m = await mount(el2, { collection: def, storage: "memory", view: "manage" });
    });
    expect(el2.querySelector(".bcrud-page")).not.toBeNull();
    act(() => m!.unmount());
    el2.remove();
  });
  it("a list of views draws each over the same records", async () => {
    let m: Awaited<ReturnType<typeof mount>> | undefined;
    await act(async () => {
      m = await mount(el, { collection: def, storage: "memory", view: ["manage", "table"] });
    });
    expect(el.querySelector(".bcrud-page")).not.toBeNull();
    expect(el.querySelector(".bcrud-table-view")).not.toBeNull();
    act(() => m!.unmount());
  });
});
