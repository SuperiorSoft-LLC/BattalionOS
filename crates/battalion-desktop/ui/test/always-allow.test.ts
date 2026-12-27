// SPDX-License-Identifier: MPL-2.0
// ALWAYS-ALLOW-1: when "Always allow" is offered, and how a rule reads in Settings.
import { describe, expect, it } from "vitest";
import { alwaysOffered } from "../src/actions";
import { ruleText } from "../src/ActionRulesSettings";
import type { ActionOffer } from "../src/os";

const offer = (o: Partial<ActionOffer> = {}): ActionOffer => ({ rid: "r", id: "notes", name: "Notes", action: "items.add", title: "Add items", write: true, agent: "Backend", args: {}, alwaysOk: true, ...o });

describe("Always allow", () => {
  it("is offered only when the OS says a rule may cover the action", () => {
    expect(alwaysOffered(offer())).toBe(true);
    expect(alwaysOffered(offer({ alwaysOk: false }))).toBe(false);
    expect(alwaysOffered(offer({ alwaysOk: undefined }))).toBe(false);
  });
  it("is not offered while the plan is coming, when the app refuses it, or when it loses data", () => {
    expect(alwaysOffered(offer({ previewAction: "plan" }))).toBe(false);
    expect(alwaysOffered(offer({ previewAction: "plan", preview: { refused: "no" } }))).toBe(false);
    expect(alwaysOffered(offer({ previewAction: "plan", preview: { changes: [{ text: "erase", destructive: true }] } }))).toBe(false);
    expect(alwaysOffered(offer({ previewAction: "plan", preview: { changes: [{ text: "add" }] } }))).toBe(true);
  });
  it("reads a rule as a plain sentence", () => {
    expect(ruleText({ agent: "Backend", id: "notes", action: "items.add", name: "Notes", title: "Add items", at: 1 })).toBe("Backend may Add items in Notes without asking.");
  });
});
