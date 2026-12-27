// SPDX-License-Identifier: MPL-2.0
// OS-ASK-QUEUE-5: the ask window's rules (what it draws, when Send is ready) and the queue's order.
import { describe, expect, it } from "vitest";
import { drawnKind, keepChoices, ready } from "../src/AskWindow";
import { addAsk, dropAsk } from "../src/useAsks";
import type { AskField, AskRequest } from "../src/os";

const field = (over: Partial<AskField>): AskField => ({ name: "f", label: "F", kind: "text", help: "", required: true, options: [], multi: false, multiline: false, keep: "", store: "", fallback: "", ...over });
const req = (id: string, fields: AskField[]): AskRequest => ({ id, poster: { kind: "app", id: "a", name: "A" }, title: "T", body: "", fields, deliverTo: null, state: "open" });

describe("ask window", () => {
  it("draws a custom kind as its fallback, and text when the fallback is unknown", () => {
    expect(drawnKind(field({ kind: "custom:a/color", fallback: "choose" }))).toBe("choose");
    expect(drawnKind(field({ kind: "custom:a/color", fallback: "nonsense" }))).toBe("text");
    expect(drawnKind(field({ kind: "hidden" }))).toBe("hidden");
  });
  it("offers what the asker allows for a hidden value", () => {
    expect(keepChoices(field({ keep: "once" }))).toEqual(["once"]);
    expect(keepChoices(field({ keep: "save" }))).toEqual(["save"]);
    expect(keepChoices(field({ keep: "either" }))).toEqual(["once", "save"]);
  });
  it("is ready only when required fields are answered and a typed hidden value has its keep choice", () => {
    const r = req("1", [field({ name: "t" }), field({ name: "h", kind: "hidden", keep: "either" }), field({ name: "o", required: false })]);
    expect(ready(r, {}, {})).toBe(false);
    expect(ready(r, { t: "x", h: "v" }, {})).toBe(false);
    expect(ready(r, { t: "x", h: "v" }, { h: "once" })).toBe(true);
  });
  it("keeps requests oldest first, once each, and drops a closed one", () => {
    const a = req("a", []);
    const b = req("b", []);
    expect(addAsk(addAsk([], a), b).map((x) => x.id)).toEqual(["a", "b"]);
    expect(addAsk([a], a)).toHaveLength(1);
    expect(dropAsk([a, b], "a").map((x) => x.id)).toEqual(["b"]);
  });
});
