// @vitest-environment jsdom
// SPDX-License-Identifier: MPL-2.0
// Edit and Delete in a DOM: the default skins, the headless hooks alone, refusals, overrides, the ManageView page, mount.
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  CollectionProvider, DeleteView, EditView, loadCollection, ManageView, memoryStore, mount, StoreError, useDeleteRecord,
  useEditRecord, type CrudRecord, type DeleteViewProps, type FieldInputProps, type RecordStore,
} from "../src/index";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const def = { format: 1, slug: "notes", label: "Notes", labelSingular: "Note", fields: [
  { name: "title", type: "text", label: "Title", required: true },
  { name: "body", type: "text", label: "Body", multiline: true },
] };
const c = loadCollection(def);
const at = "2026-11-29T10:00:00.000Z";
const seed = (): CrudRecord[] => [
  { id: "a", createdAt: at, updatedAt: at, title: "Old", body: "first" },
  { id: "b", createdAt: at, updatedAt: at, title: "New" },
];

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
async function submit(form: Element = q("form")!) {
  await act(async () => {
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  });
}
async function click(b: Element | null) {
  await act(async () => (b as HTMLElement).click());
}
const q = (s: string, scope: ParentNode = el) => scope.querySelector(s);
const button = (text: string, scope: ParentNode = el) => [...scope.querySelectorAll("button")].find((b) => b.textContent === text) ?? null;
const texts = (s: string) => [...el.querySelectorAll(s)].map((n) => n.textContent);
const P = ({ store, children }: { store: RecordStore; children: ReactNode }) => (
  <CollectionProvider collection={c} store={store}>{children}</CollectionProvider>
);

describe("EditView", () => {
  it("starts with the record's values, saves, and the shared list follows", async () => {
    const store = memoryStore(c, { records: seed() });
    let saved: CrudRecord | undefined;
    await render(<P store={store}><EditView record="a" onSaved={(r) => (saved = r)} /></P>);
    expect((q('[name="title"]') as HTMLInputElement).value).toBe("Old");
    expect((q('[name="body"]') as HTMLTextAreaElement).value).toBe("first");
    act(() => type(q('[name="title"]')!, "Renamed"));
    await submit();
    expect(saved).toMatchObject({ id: "a", title: "Renamed", body: "first" });
    expect((await store.get("a"))!.title).toBe("Renamed");
    expect((q('[name="title"]') as HTMLInputElement).value).toBe("Renamed");
  });

  it("shows the field error from the check and does not call the store", async () => {
    const store = memoryStore(c, { records: seed() });
    let calls = 0;
    const counting: RecordStore = { ...store, update: async (...a) => (calls++, store.update!(...a)) };
    await render(<P store={counting}><EditView record="a" /></P>);
    act(() => type(q('[name="title"]')!, "  "));
    await submit();
    expect(q(".bcrud-error-line")!.textContent).toBe("Title is required");
    expect(calls).toBe(0);
  });

  it("shows a conflict as one line with a Reload, keeping the typed values", async () => {
    const store = memoryStore(c, { records: seed() });
    await render(<P store={store}><EditView record="a" /></P>);
    await store.update!("a", { title: "Elsewhere" }); // another app saved; this page has not reloaded
    act(() => type(q('[name="title"]')!, "Mine"));
    await submit();
    expect(q('.bcrud-banner[data-code="conflict"]')).not.toBeNull();
    expect((q('[name="title"]') as HTMLInputElement).value).toBe("Mine");
    await click(button("Reload"));
    expect((q('[name="title"]') as HTMLInputElement).value).toBe("Elsewhere");
  });

  it("refuses a store without update with code unsupported", async () => {
    const { update: _u, remove: _r, ...readOnly } = memoryStore(c, { records: seed() });
    await render(<P store={readOnly}><EditView record="a" /><DeleteView record="b" /></P>);
    await submit();
    await click(button("Delete"));
    expect([...el.querySelectorAll(".bcrud-banner")].map((b) => b.getAttribute("data-code"))).toEqual(["unsupported", "unsupported"]);
  });

  it("takes a per-field input override, and Cancel", async () => {
    function Shout({ id, value, onChange }: FieldInputProps) {
      return <input id={id} className="shout" value={String(value ?? "")} onChange={(e) => onChange(e.target.value.toUpperCase())} />;
    }
    const store = memoryStore(c, { records: seed() });
    let cancelled = false;
    await render(
      <CollectionProvider collection={c} store={store} inputs={{ title: Shout }}>
        <EditView record="a" onCancel={() => (cancelled = true)} submitLabel="Keep" />
      </CollectionProvider>,
    );
    act(() => type(q(".shout")!, "loud"));
    await submit();
    expect((await store.get("a"))!.title).toBe("LOUD");
    await click(button("Cancel"));
    expect(cancelled).toBe(true);
    expect(button("Keep")).not.toBeNull();
  });
});

describe("DeleteView", () => {
  it("asks, then removes; the list no longer has it", async () => {
    const store = memoryStore(c, { records: seed() });
    let gone = "";
    await render(<P store={store}><DeleteView record="a" onDeleted={(id) => (gone = id)} /></P>);
    expect(q('[role="alertdialog"]')!.textContent).toContain("Delete “Old”?");
    await click(button("Delete"));
    expect(gone).toBe("a");
    expect((await store.list()).records.map((r) => r.id)).toEqual(["b"]);
    expect(q('[role="alertdialog"]')).toBeNull(); // the record is no longer in the shared list
  });

  it("shows a refusal and keeps the record", async () => {
    const store = memoryStore(c, { records: seed() });
    const refusing: RecordStore = { ...store, remove: async () => { throw new StoreError("the record was not deleted: needs files.write [permission]", "permission"); } };
    await render(<P store={refusing}><DeleteView record="a" /></P>);
    await click(button("Delete"));
    expect(q('.bcrud-banner[data-code="permission"]')!.textContent).toMatch(/needs files.write/);
    expect(await store.get("a")).toBeDefined();
  });
});

describe("the headless hooks alone", () => {
  it("drive an app's own markup", async () => {
    const store = memoryStore(c, { records: seed() });
    function Mine() {
      const e = useEditRecord("b");
      const d = useDeleteRecord("a");
      return (
        <div>
          <span className="dirty">{String(e.dirty)}</span>
          <button onClick={() => e.setValue("title", "Hooked")}>set</button>
          <button onClick={() => void e.save()}>save</button>
          <button onClick={() => void d.remove()}>drop</button>
        </div>
      );
    }
    await render(<P store={store}><Mine /></P>);
    expect(q(".dirty")!.textContent).toBe("false");
    await click(button("set"));
    expect(q(".dirty")!.textContent).toBe("true");
    await click(button("save"));
    await click(button("drop"));
    expect((await store.list()).records).toMatchObject([{ id: "b", title: "Hooked" }]);
    expect(q(".dirty")!.textContent).toBe("false");
  });
});

describe("ManageView", () => {
  it("edits and deletes the selected record", async () => {
    const store = memoryStore(c, { records: seed() });
    await render(<P store={store}><ManageView /></P>);
    expect(texts(".bcrud-row-title")).toEqual(["New", "Old"]);
    await click(button("Edit"));
    const form = q('form[aria-label="Edit Note"]')!;
    act(() => type(q('[name="title"]', form)!, "Newer"));
    await submit(form);
    expect(q('form[aria-label="Edit Note"]')).toBeNull(); // back to the read view, showing the saved values
    expect(texts(".bcrud-row-title")).toEqual(["Newer", "Old"]);
    await click(button("Delete"));
    await click(q('[role="alertdialog"] .bcrud-danger'));
    expect(texts(".bcrud-row-title")).toEqual(["Old"]);
  });

  it("takes another delete view", async () => {
    const store = memoryStore(c, { records: seed() });
    const Mine = ({ record, onCancel }: DeleteViewProps) => <p className="mine">sure? {String(typeof record)}<button onClick={onCancel}>no</button></p>;
    await render(<P store={store}><ManageView remove={Mine} create={false} /></P>);
    await click(button("Delete"));
    expect(q(".mine")).not.toBeNull();
    await click(button("no"));
    expect(q(".mine")).toBeNull();
  });
});

describe("mount", () => {
  it("draws the manage page", async () => {
    const box = document.createElement("div");
    let m: Awaited<ReturnType<typeof mount>> | undefined;
    await act(async () => {
      m = await mount(box, { collection: def, view: "manage" });
    });
    expect(box.querySelector('form[aria-label="New Note"]')).not.toBeNull();
    act(() => m!.unmount());
  });
});
