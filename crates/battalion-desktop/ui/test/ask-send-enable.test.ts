// @vitest-environment jsdom
// SPDX-License-Identifier: MPL-2.0
// OS-ASK-FIX-1: Send enables as soon as every REQUIRED field is answered, by click, for every kind (owner: "I selected yes but the
// send never enabled til i typed").
import { createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { act } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { AskWindow } from "../src/AskWindow";
import type { AskField, AskRequest } from "../src/os";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const field = (over: Partial<AskField>): AskField => ({ name: "f", label: "F", kind: "text", help: "", required: true, options: [], multi: false, multiline: false, keep: "", store: "", fallback: "", ...over });
const yesNo = [{ label: "Yes", description: "" }, { label: "No", description: "" }];
const req = (fields: AskField[]): AskRequest => ({ id: "1", poster: { kind: "app", id: "a", name: "A" }, title: "T", body: "", fields, deliverTo: null, state: "open" });

async function open(r: AskRequest) {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  await act(async () => root.render(h(AskWindow, { req: r, waiting: 0, reply: async () => undefined })));
  return root;
}
const send = () => document.querySelector("[data-ask-send]") as HTMLButtonElement;
const click = async (el: Element) => act(async () => { (el as HTMLElement).click(); });
const option = (label: string) => [...document.querySelectorAll("button")].find((b) => b.textContent === label)!;

afterEach(() => { document.body.innerHTML = ""; });

describe("ask window: Send enables on a click", () => {
  it("a required choose (Yes/No) with an optional text field", async () => {
    await open(req([field({ name: "c", kind: "choose", options: yesNo }), field({ name: "t", required: false })]));
    expect(send().disabled).toBe(true);
    await click(option("Yes"));
    expect(send().disabled).toBe(false);
  });
  it("a required approve", async () => {
    await open(req([field({ name: "a", kind: "approve", options: yesNo })]));
    await click(option("Yes"));
    expect(send().disabled).toBe(false);
  });
  it("a required multi choose", async () => {
    await open(req([field({ name: "m", kind: "choose", multi: true, options: yesNo })]));
    await click(option("No"));
    expect(send().disabled).toBe(false);
  });
});

const typeInto = async (el: HTMLInputElement, v: string) =>
  act(async () => {
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    set.call(el, v);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });

describe("ask window: hidden values and a locked keystore", () => {
  it("a required hidden value the asker lets either keep enables Send once typed (starts at use-once)", async () => {
    await open(req([field({ name: "h", kind: "hidden", keep: "either" })]));
    expect(send().disabled).toBe(true);
    await typeInto(document.querySelector("[data-ask-hidden]") as HTMLInputElement, "secret");
    expect(send().disabled).toBe(false);
  });
  it("a locked keystore shows an unlock field with the stay-open box, and unlocking answers in place", async () => {
    const calls: unknown[][] = [];
    const ks = { available: true, status: { unlocked: false, exists: true }, unlock: async (...a: unknown[]) => { calls.push(a); } } as never;
    const host = document.createElement("div");
    document.body.appendChild(host);
    const root = createRoot(host);
    const reply = async () => { throw new Error("locked: the keystore is locked: unlock it, or use the value once"); };
    await act(async () => root.render(h(AskWindow, { req: req([field({ name: "h", kind: "hidden", keep: "save" })]), waiting: 0, reply, ks })));
    await typeInto(document.querySelector("[data-ask-hidden]") as HTMLInputElement, "secret");
    expect(document.querySelector("[data-ask-unlock]")).not.toBeNull();
    expect(document.querySelector("[data-keystore-stay-open]")).not.toBeNull();
    await typeInto(document.querySelector("#ks-pass") as HTMLInputElement, "pass phrase");
    await click(document.querySelector("#ks-stay-open")!);
    await click(document.querySelector("[data-ask-unlock-submit]")!);
    expect(calls).toEqual([["pass phrase", true]]);
  });
});
