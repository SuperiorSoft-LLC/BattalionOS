// SPDX-License-Identifier: MPL-2.0
// CAL-AGENT-1: the words of an app action's approval prompt: the exact arguments, many items = one prompt.
import { describe, expect, it } from "vitest";
import { actionLine, actionTitle, allowLabel, argRows, itemCount } from "../src/actions";
import type { ActionOffer } from "../src/os";

const offer = (args: unknown): ActionOffer => ({ rid: "r1", id: "notes", name: "Notes", action: "items.add", title: "Add items", write: true, agent: "Backend", args });

describe("action prompt", () => {
  it("names the app, the agent and the app's own title", () => {
    expect(actionTitle(offer({}))).toBe("Add items in Notes?");
    expect(actionLine(offer({}))).toContain("Backend asks Notes to: Add items");
  });
  it("counts the items of the longest list: three items are one prompt that says so", () => {
    const o = offer({ items: [{ t: "a" }, { t: "b" }, { t: "c" }] });
    expect(itemCount(o.args)).toBe(3);
    expect(allowLabel(o)).toBe("Allow all 3");
    expect(allowLabel(offer({ id: "x" }))).toBe("Allow");
    expect(itemCount([1, 2])).toBe(2);
    expect(itemCount(null)).toBe(1);
  });
  it("shows every argument exactly: plain fields first, then one row per list item", () => {
    expect(argRows({ calendar: "work", items: [{ title: "Shift", start: "2026-12-02T09:00" }, { title: "Shift 2", n: 3 }] })).toEqual([
      { label: "", fields: [["calendar", "work"]] },
      { label: "items #1", fields: [["title", "Shift"], ["start", "2026-12-02T09:00"]] },
      { label: "items #2", fields: [["title", "Shift 2"], ["n", "3"]] },
    ]);
    expect(argRows([{ a: 1 }])).toEqual([{ label: "#1", fields: [["a", "1"]] }]);
    expect(argRows(null)).toEqual([]);
    expect(argRows("x")).toEqual([{ label: "", fields: [["value", "x"]] }]);
  });
});
