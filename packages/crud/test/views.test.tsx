// @vitest-environment jsdom
// SPDX-License-Identifier: MPL-2.0
// The views in a DOM: create a record and read it back, per-field errors, a refusing store, overrides, two embeds.
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  CollectionProvider, CollectionView, CreateView, loadCollection, memoryStore, mount, ReadView, StoreError, textKind,
  type FieldInputProps, type RecordStore,
} from "../src/index";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const def = { format: 1, slug: "notes", label: "Notes", labelSingular: "Note", fields: [
  { name: "title", type: "text", label: "Title", required: true },
  { name: "body", type: "text", label: "Body", multiline: true },
] };
const c = loadCollection(def);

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

async function render(node: ReactNode) {
  await act(async () => root.render(node));
}
function type(input: Element, value: string) {
  const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}
async function submit(scope: ParentNode = el) {
  await act(async () => {
    scope.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  });
}
const q = (s: string, scope: ParentNode = el) => scope.querySelector(s);
const texts = (s: string, scope: ParentNode = el) => [...scope.querySelectorAll(s)].map((n) => n.textContent);

describe("CollectionView", () => {
  it("creates a record and reads it back", async () => {
    const store = memoryStore(c);
    await render(<CollectionProvider collection={c} store={store}><CollectionView /></CollectionProvider>);
    expect(el.textContent).toContain("No notes yet.");
    expect(texts("label")).toEqual(["Title *", "Body"]);
    act(() => type(q('[name="title"]')!, "Shopping"));
    act(() => type(q('[name="body"]')!, "milk\neggs"));
    await submit();
    expect(texts(".bcrud-row-title")).toEqual(["Shopping"]);
    expect(texts(".bcrud-dl dd").slice(0, 2)).toEqual(["Shopping", "milk\neggs"]);
    expect((q('[name="title"]') as HTMLInputElement).value).toBe(""); // the form is cleared
    expect((await store.list()).records).toHaveLength(1);
    expect(q(".bcrud-count")!.textContent).toBe("1");
  });

  it("shows the field error and saves nothing", async () => {
    const store = memoryStore(c);
    await render(<CollectionProvider collection={c} store={store}><CollectionView /></CollectionProvider>);
    await submit();
    expect(q(".bcrud-error-line")!.textContent).toBe("Title is required");
    expect(q('[name="title"]')!.getAttribute("aria-invalid")).toBe("true");
    expect((await store.list()).records).toHaveLength(0);
  });

  it("shows a refusing store as one line, and a failing list as a banner", async () => {
    const refusing: RecordStore = {
      where: "test",
      list: async () => { throw new StoreError("cannot list Collections/notes/records: needs files.read [permission]", "permission"); },
      get: async () => undefined,
      create: async () => { throw new StoreError("the record was not saved: disk full [io]", "io"); },
    };
    await render(<CollectionProvider collection={c} store={refusing}><CollectionView /></CollectionProvider>);
    expect(texts(".bcrud-banner")).toEqual(["cannot list Collections/notes/records: needs files.read [permission]"]);
    act(() => type(q('[name="title"]')!, "x"));
    await submit();
    expect(texts(".bcrud-banner")).toContain("the record was not saved: disk full [io]");
  });

  it("selects another record on click", async () => {
    const at = "2026-11-29T10:00:00.000Z";
    const store = memoryStore(c, { records: [
      { id: "a", createdAt: at, updatedAt: at, title: "Old" },
      { id: "b", createdAt: at, updatedAt: at, title: "New" },
    ] });
    await render(<CollectionProvider collection={c} store={store}><ReadView /></CollectionProvider>);
    expect(texts(".bcrud-row-title")).toEqual(["New", "Old"]); // newest first
    expect(q(".bcrud-dl dd")!.textContent).toBe("New");
    await act(async () => (el.querySelectorAll(".bcrud-row")[1] as HTMLElement).click());
    expect(q(".bcrud-dl dd")!.textContent).toBe("Old");
  });
});

describe("overrides", () => {
  it("replaces one field's input, and a field type everywhere", async () => {
    function Shout({ id, value, onChange }: FieldInputProps) {
      return <input id={id} className="shout" value={String(value ?? "")} onChange={(e) => onChange(e.target.value.toUpperCase())} />;
    }
    const kinds = { text: { ...textKind, Display: ({ value }: { value: unknown }) => <b className="mine">{String(value ?? "")}</b> } };
    const store = memoryStore(c);
    await render(
      <CollectionProvider collection={c} store={store} kinds={kinds} inputs={{ title: Shout }}>
        <CollectionView />
      </CollectionProvider>,
    );
    act(() => type(q(".shout")!, "quiet"));
    await submit();
    expect(texts(".mine")[0]).toBe("QUIET");
  });

  it("renders the detail with the app's own function", async () => {
    const at = "2026-11-29T10:00:00.000Z";
    const store = memoryStore(c, { records: [{ id: "a", createdAt: at, updatedAt: at, title: "T" }] });
    await render(<CollectionProvider collection={c} store={store}><ReadView renderDetail={(r) => <p className="own">{String(r.title)}!</p>} /></CollectionProvider>);
    expect(q(".own")!.textContent).toBe("T!");
  });
});

describe("embedded in a bigger page", () => {
  it("two collections side by side keep their own ids and records", async () => {
    const tasks = loadCollection({ format: 1, slug: "tasks", fields: [{ name: "title", type: "text" }] });
    const a = memoryStore(c);
    const b = memoryStore(tasks);
    await render(
      <main>
        <aside id="side">the app's own panel</aside>
        <div id="one"><CollectionProvider collection={c} store={a}><CreateView /><ReadView /></CollectionProvider></div>
        <div id="two"><CollectionProvider collection={tasks} store={b}><CreateView heading={false} /></CollectionProvider></div>
      </main>,
    );
    const ids = [...el.querySelectorAll("input, textarea")].map((n) => n.id);
    expect(new Set(ids).size).toBe(ids.length);
    const one = q("#one")!;
    act(() => type(q('[name="title"]', one)!, "in one"));
    await submit(one);
    expect((await a.list()).records).toHaveLength(1);
    expect((await b.list()).records).toHaveLength(0);
    expect(texts(".bcrud-row-title", one)).toEqual(["in one"]);
  });
});

describe("mount (the no-Node entry)", () => {
  it("draws the page from a definition and keeps records in memory without the OS", async () => {
    const box = document.createElement("div");
    let m: Awaited<ReturnType<typeof mount>> | undefined;
    await act(async () => {
      m = await mount(box, { collection: JSON.stringify(def) });
    });
    expect(m!.store.where).toBe("memory (not saved)");
    expect(box.querySelector("form")).not.toBeNull();
    act(() => m!.unmount());
  });

  it("shows a bad definition instead of mounting", async () => {
    const box = document.createElement("div");
    await expect(mount(box, { collection: { format: 1, slug: "x", fields: [] } })).rejects.toThrow(/Bad collection definition/);
    expect(box.querySelector(".bcrud-banner")!.textContent).toMatch(/^Bad collection definition: fields:/);
  });
});
