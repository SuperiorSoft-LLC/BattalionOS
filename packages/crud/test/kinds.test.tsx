// @vitest-environment jsdom
// SPDX-License-Identifier: MPL-2.0
// CRUD-5: the field kinds after text. Per kind: the option rules, the value check, the input and the display; then the
// registry overrides (a kind replaced, a kind added, one field overridden) and the relation picker.
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  BUILTIN_CHECKS, BUILTIN_KINDS, checkValues, CollectionProvider, CollectionView, CreateView, loadCollection, memoryRelationSource,
  memoryStore, parseCollection, RecordDetail, RelationSourceProvider, rulesOf, textKind, type FieldDisplayProps, type FieldKind,
} from "../src/index";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const sink = loadCollection({
  format: 1, slug: "sink", label: "Sink", labelSingular: "Item", fields: [
    { name: "title", type: "text", label: "Title", required: true },
    { name: "qty", type: "number", label: "Qty", min: 1, max: 10, integer: true },
    { name: "done", type: "boolean", label: "Done" },
    { name: "due", type: "date", label: "Due", min: "2026-01-01", max: "2026-12-31" },
    { name: "size", type: "select", label: "Size", options: ["s", { value: "m", label: "Medium" }] },
    { name: "notes", type: "multiline", label: "Notes", maxLength: 20 },
    { name: "owner", type: "relation", label: "Owner", collection: "people" },
  ],
});
const people = loadCollection({ format: 1, slug: "people", fields: [{ name: "name", type: "text" }] });
const ann = { id: "p1", createdAt: "2026-01-01T00:00:00Z", updatedAt: "2026-01-01T00:00:00Z", name: "Ann" };

const problems = (fields: unknown[]) => {
  const r = parseCollection({ format: 1, slug: "x", fields });
  return r.ok ? [] : r.problems.map((p) => `${p.path}: ${p.message}`);
};
const one = (field: Record<string, unknown>, raw: unknown) => {
  const c = loadCollection({ format: 1, slug: "x", fields: [{ name: "v", ...field }] });
  const r = checkValues(c, { v: raw });
  return r.ok ? { value: r.values.v } : { error: r.errors.v };
};

describe("option rules", () => {
  it("number", () => {
    expect(problems([{ name: "a", type: "number", min: 5, max: 1, step: 0, integer: "y" }])).toEqual([
      "fields[0].min: min is more than max", "fields[0].integer: integer must be true or false", "fields[0].step: step must be more than 0",
    ]);
  });
  it("date", () => {
    expect(problems([{ name: "a", type: "date", min: "2026-02-30" }])).toEqual(["fields[0].min: min must be a date (YYYY-MM-DD)"]);
    expect(problems([{ name: "a", type: "date", min: "2026-05-01", max: "2026-01-01" }])).toEqual(["fields[0].min: min is after max"]);
  });
  it("select", () => {
    expect(problems([{ name: "a", type: "select" }])).toEqual(["fields[0].options: options must be a list of at least one choice"]);
    expect(problems([{ name: "a", type: "select", options: ["x", "x", 3] }])).toEqual([
      'fields[0].options[1]: "x" is an earlier choice', "fields[0].options[2]: a choice is a non-empty string or {value, label}",
    ]);
  });
  it("multiline", () => {
    expect(problems([{ name: "a", type: "multiline", minLength: 9, maxLength: 2, rows: 0 }])).toEqual([
      "fields[0].minLength: minLength is more than maxLength", "fields[0].rows: rows must be 1 or more",
    ]);
  });
  it("relation", () => {
    expect(problems([{ name: "a", type: "relation" }])).toEqual(["fields[0].collection: collection must be the slug of another collection"]);
  });
  it("a kind's options come from the registry (rulesOf)", () => {
    const rating: FieldKind = { ...textKind, options: (f, p, out) => void (typeof f.stars !== "number" && out.push({ path: `${p}.stars`, message: "stars!" })) };
    const kinds = { ...BUILTIN_KINDS, rating };
    const r = parseCollection({ format: 1, slug: "x", fields: [{ name: "a", type: "rating" }] }, Object.keys(kinds), rulesOf(kinds));
    expect(r.ok ? [] : r.problems).toEqual([{ path: "fields[0].stars", message: "stars!" }]);
  });
});

describe("checks", () => {
  it("number", () => {
    expect(one({ type: "number" }, "4.5")).toEqual({ value: 4.5 });
    expect(one({ type: "number" }, "")).toEqual({});
    expect(one({ type: "number" }, "12abc")).toEqual({ error: "v must be a number" });
    expect(one({ type: "number", integer: true }, 1.5)).toEqual({ error: "v must be a whole number" });
    expect(one({ type: "number", min: 2 }, 1)).toEqual({ error: "v must be 2 or more" });
    expect(one({ type: "number", max: 2 }, 3)).toEqual({ error: "v must be 2 or less" });
    expect(one({ type: "number", required: true }, "")).toEqual({ error: "v is required" });
  });
  it("boolean: false is a value", () => {
    expect(one({ type: "boolean", required: true }, false)).toEqual({ value: false });
    expect(one({ type: "boolean", required: true }, undefined)).toEqual({ error: "v is required" });
    expect(one({ type: "boolean" }, "yes")).toEqual({ error: "v must be true or false" });
  });
  it("date", () => {
    expect(one({ type: "date" }, "2026-02-28")).toEqual({ value: "2026-02-28" });
    expect(one({ type: "date" }, "2026-02-30")).toEqual({ error: "v must be a date (YYYY-MM-DD)" });
    expect(one({ type: "date", min: "2026-03-01" }, "2026-02-28")).toEqual({ error: "v must be on or after 2026-03-01" });
    expect(one({ type: "date", max: "2026-03-01" }, "2026-04-01")).toEqual({ error: "v must be on or before 2026-03-01" });
  });
  it("select", () => {
    expect(one({ type: "select", options: ["a", { value: "b" }] }, "b")).toEqual({ value: "b" });
    expect(one({ type: "select", options: ["a"] }, "z")).toEqual({ error: "v must be one of the choices" });
    expect(one({ type: "select", options: ["a"], required: true }, "")).toEqual({ error: "v is required" });
  });
  it("multiline keeps line breaks", () => {
    expect(one({ type: "multiline" }, "  a\nb\u0000 ")).toEqual({ value: "a\nb" });
    expect(one({ type: "multiline", maxLength: 2 }, "abc")).toEqual({ error: "v takes at most 2 characters" });
    expect(one({ type: "multiline", minLength: 4 }, "abc")).toEqual({ error: "v needs at least 4 characters" });
  });
  it("relation", () => {
    expect(one({ type: "relation", collection: "people" }, "p1")).toEqual({ value: "p1" });
    expect(one({ type: "relation", collection: "people" }, "../x")).toEqual({ error: "v must be the id of a record" });
  });
  it("text is unchanged", () => {
    expect(one({ type: "text" }, " a\nb ")).toEqual({ value: "a b" });
    expect(BUILTIN_CHECKS.text).toBe(textKind.check);
  });
});

// ---- views ----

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
const render = async (node: ReactNode) => act(async () => root.render(node));
const q = <T extends Element = HTMLInputElement>(s: string) => el.querySelector(s) as T;
function set(input: Element, value: string) {
  const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : input instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event(input instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
}
const submit = () => act(async () => void q("form").dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
const field = (name: string) => q<HTMLElement>(`.bcrud-create [data-field="${name}"]`);
const relations = memoryRelationSource({ people: { collection: people, records: [ann] } });

describe("kinds in the views", () => {
  it("draws native inputs, saves every kind and reads each back", async () => {
    const store = memoryStore(sink);
    await render(
      <CollectionProvider collection={sink} store={store}>
        <RelationSourceProvider source={relations}>
          <CollectionView />
        </RelationSourceProvider>
      </CollectionProvider>,
    );
    expect(field("qty").querySelector("input")!.type).toBe("number");
    expect(field("done").querySelector("input")!.type).toBe("checkbox");
    expect(field("due").querySelector("input")!.type).toBe("date");
    expect(field("notes").querySelector("textarea")).not.toBeNull();
    set(field("title").querySelector("input")!, "Kettle");
    set(field("qty").querySelector("input")!, "3");
    await act(async () => field("done").querySelector("input")!.click());
    set(field("due").querySelector("input")!, "2026-06-01");
    set(field("size").querySelector("select")!, "m");
    set(field("notes").querySelector("textarea")!, "one\ntwo");
    const owner = field("owner").querySelector("select")!;
    expect([...owner.options].map((o) => o.text)).toEqual(["(none)", "Ann"]);
    set(owner, "p1");
    await submit();
    const [r] = (await store.list()).records;
    expect(r).toMatchObject({ title: "Kettle", qty: 3, done: true, due: "2026-06-01", size: "m", notes: "one\ntwo", owner: "p1" });
    const dd = [...el.querySelectorAll(".bcrud-detail dd")].map((d) => d.textContent);
    expect(dd.slice(0, 7)).toEqual(["Kettle", "3", "Yes", new Date("2026-06-01T00:00:00Z").toLocaleDateString(undefined, { timeZone: "UTC", dateStyle: "medium" }), "Medium", "one\ntwo", "Ann"]);
  });

  it("shows one error per field that fails its kind", async () => {
    await render(
      <CollectionProvider collection={sink} store={memoryStore(sink)}>
        <CreateView />
      </CollectionProvider>,
    );
    set(field("title").querySelector("input")!, "x");
    set(field("qty").querySelector("input")!, "11");
    set(field("due").querySelector("input")!, "2025-01-01");
    set(field("notes").querySelector("textarea")!, "x".repeat(25));
    set(field("owner").querySelector("input")!, "bad id!");
    await submit();
    const err = (n: string) => field(n).querySelector(".bcrud-error-line")?.textContent;
    expect(err("qty")).toBe("Qty must be 10 or less");
    expect(err("due")).toBe("Due must be on or after 2026-01-01");
    expect(err("notes")).toBe("Notes takes at most 20 characters");
    expect(err("owner")).toBe("Owner must be the id of a record");
    expect(field("qty").querySelector("input")!.getAttribute("aria-invalid")).toBe("true");
  });

  it("a relation without a source is an id box; an unknown id still shows", async () => {
    const c = loadCollection({ format: 1, slug: "t", fields: [{ name: "o", type: "relation", collection: "people" }] });
    const rec = { id: "r1", createdAt: "2026-01-01T00:00:00Z", updatedAt: "2026-01-01T00:00:00Z", o: "gone" };
    await render(
      <CollectionProvider collection={c} store={memoryStore(c)}>
        <RecordDetail record={rec} />
      </CollectionProvider>,
    );
    expect(q(".bcrud-id").textContent).toBe("gone");
  });

  it("overrides: a built-in kind replaced, one field overridden", async () => {
    const Stars = ({ value }: FieldDisplayProps) => <b className="stars">{"*".repeat(Number(value))}</b>;
    const rec = { id: "r1", createdAt: "2026-01-01T00:00:00Z", updatedAt: "2026-01-01T00:00:00Z", title: "t", qty: 3, done: false };
    const yes = { ...BUILTIN_KINDS.boolean!, Display: ({ value }: FieldDisplayProps) => <i className="tick">{value ? "on" : "off"}</i> };
    await render(
      <CollectionProvider collection={sink} store={memoryStore(sink)} kinds={{ boolean: yes }} displays={{ qty: Stars }}>
        <RecordDetail record={rec} />
      </CollectionProvider>,
    );
    expect(q(".stars").textContent).toBe("***");
    expect(q(".tick").textContent).toBe("off");
  });
});
