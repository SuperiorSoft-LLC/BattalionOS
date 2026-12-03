// SPDX-License-Identifier: MPL-2.0
// CM-UI2: the plan an app answers for a write, on the OS Allow prompt: read field by field, Allow waits for it, a refused plan
// offers only Decline, a red step makes Allow destructive. The prompt is rendered with a mock plan (static markup, no window).
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ActionButtons, ActionPromptBody } from "../src/ActionPrompt";
import { allowDestructive, allowOffered, allowReady, megabytes, memoryShare, planOf, planState } from "../src/actions";
import type { ActionOffer } from "../src/os";

const PLAN = {
  summary: "Install Postgres 17.2 on Home server",
  changes: [
    { kind: "pull", text: "Pull postgres:17.2", detail: "sha256:9f1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c" },
    { kind: "volume", text: "Create volume pgdata" },
    { kind: "replace", text: "Replace the old container", destructive: true },
    { text: "" },
    "not an item",
  ],
  images: [
    { ref: "docker.io/library/postgres:17.2", digest: "sha256:9f1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c", signedBy: "Docker Official Images" },
    { ref: "ghcr.io/x/sidecar:1" },
  ],
  memory: { needMb: 512, freeMb: 2048, fits: true },
  warnings: [{ level: "warn", text: "The service restarts once" }, { level: "loud", text: "Unknown level reads as info" }],
  extra: "dropped",
};

const offer = (more: Partial<ActionOffer> = {}): ActionOffer => ({
  rid: "r1", id: "services", name: "Services", action: "services_install", title: "Install a service", write: true, agent: "Backend",
  args: { service: "postgres", target: "home" }, previewAction: "services_plan_preview", ...more,
});

const render = (o: ActionOffer) =>
  renderToStaticMarkup(h("div", null, h(ActionPromptBody, { offer: o, error: null, clearError: () => {} }), h(ActionButtons, { offer: o, busy: false, click: () => {} })));

describe("the plan of a write", () => {
  it("is read field by field: bad items and unknown fields are dropped", () => {
    const p = planOf(PLAN)!;
    expect(p.changes.map((c) => c.text)).toEqual(["Pull postgres:17.2", "Create volume pgdata", "Replace the old container"]);
    expect(p.warnings.map((w) => w.level)).toEqual(["warn", "info"]);
    expect(p.images[1]).toEqual({ ref: "ghcr.io/x/sidecar:1", digest: undefined, signedBy: undefined });
    expect(p.memory).toEqual({ needMb: 512, freeMb: 2048, fits: true });
    expect("extra" in p).toBe(false);
    expect(planOf([1])).toBeNull();
    expect(planOf("x")).toBeNull();
  });
  it("Allow waits for the plan, a refused plan offers only Decline, a red step is destructive", () => {
    expect(planState(offer({ previewAction: null }))).toBe("none");
    const loading = offer();
    expect([planState(loading), allowOffered(loading), allowReady(loading)]).toEqual(["loading", true, false]);
    const ready = offer({ preview: PLAN });
    expect([planState(ready), allowReady(ready), allowDestructive(ready)]).toEqual(["ready", true, true]);
    const refused = offer({ preview: { refused: "Needs 512 MB; 120 MB free", changes: [] } });
    expect([planState(refused), allowOffered(refused)]).toEqual(["refused", false]);
    const failed = offer({ previewError: "engine offline" });
    expect([planState(failed), allowReady(failed)]).toEqual(["failed", true]);
  });
  it("sizes read as a person reads them", () => {
    expect([megabytes(512), megabytes(2048), megabytes(1536)]).toEqual(["512 MB", "2 GB", "1.5 GB"]);
    expect([memoryShare({ needMb: 512, freeMb: 2048 }), memoryShare({ needMb: 5, freeMb: 0 })]).toEqual([25, 100]);
  });
});

describe("the Allow prompt rendered with a mock plan", () => {
  it("shows the plan: steps (the red one marked), images and signers, memory, warnings; Allow is destructive", () => {
    const html = render(offer({ preview: PLAN }));
    expect(html).toContain('data-plan-state="ready"');
    expect(html).toContain("Install Postgres 17.2 on Home server");
    expect(html).toContain("What will change");
    expect(html.match(/data-plan-change=/g)).toHaveLength(3);
    expect(html).toContain('data-plan-change="destructive"');
    expect(html).toContain("Signed by Docker Official Images");
    expect(html).toContain("Not signed");
    expect(html).toContain('data-plan-memory="fits"');
    expect(html).toContain("needs 512 MB · 2 GB free");
    expect(html).toContain('data-plan-warning="warn"');
    expect(html).toContain("The exact arguments");
    expect(html).toMatch(/data-variant="destructive"[^>]*data-action-allow/);
    console.log("CM-UI2 DOM proof (ready):\n" + html.replace(/ class="[^"]*"/g, "").replace(/<svg.*?<\/svg>/g, ""));
  });
  it("a refused plan shows the refusal and no Allow button", () => {
    const html = render(offer({ preview: { refused: "Needs 512 MB; 120 MB free", memory: { needMb: 512, freeMb: 120, fits: false } } }));
    expect(html).toContain('data-plan-refused');
    expect(html).toContain("Needs 512 MB; 120 MB free");
    expect(html).toContain('data-plan-memory="short"');
    expect(html).toContain("data-action-decline");
    expect(html).not.toContain("data-action-allow");
  });
  it("while the plan is coming: a loader, the arguments, and a disabled Allow", () => {
    const html = render(offer());
    expect(html).toContain("data-plan-loading");
    expect(html).toContain("data-action-args");
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*data-action-allow[^>]*>Waiting for the plan…/);
  });
  it("an app that could not plan: says why, shows the arguments, Allow works; no preview = the old prompt", () => {
    const failed = render(offer({ previewError: "engine offline" }));
    expect(failed).toContain("Services could not work out the plan: engine offline");
    expect(failed).toMatch(/<button(?![^>]*disabled="")[^>]*data-action-allow/);
    const plain = render(offer({ previewAction: null }));
    expect(plain).toContain('data-plan-state="none"');
    expect(plain).not.toContain("data-plan-preview");
    expect(plain).toContain("data-action-args");
  });
});
