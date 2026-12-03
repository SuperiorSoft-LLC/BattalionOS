// SPDX-License-Identifier: MPL-2.0
// CM-A7b: the Services app's own preview handler (apps/services, `services_plan_preview` = the app.json `preview` of its
// install / update / rollback / remove) answers the plan, and the OS Allow prompt draws it. The app runs on its mock engine
// here (no window); the plan's shape is the one the real engine's `os_services_plan` answers (`page_plan`).
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { serviceActions } from "../../../../apps/services/src/actions";
import { servicesOver } from "../../../../apps/services/src/api";
import { mockEngine } from "../../../../apps/services/src/mock/engine";
import { ActionButtons, ActionPromptBody } from "../src/ActionPrompt";
import { allowReady, planState } from "../src/actions";
import type { ActionOffer } from "../src/os";

const manifest = (await import("../../../../apps/services/app.json")).default as { actions: Record<string, { title: string; write?: boolean; preview?: string }> };

async function offerFor(action: string, args: Record<string, unknown>, empty = true): Promise<ActionOffer> {
  const api = servicesOver(mockEngine({ stepMs: 0, empty }), async () => null);
  const h2 = serviceActions(api);
  const decl = manifest.actions[action]!;
  // What the OS does (battalion-host armory/actions.rs): it hands the page the preview action with the same args.
  const preview = await h2.services_plan_preview(args, { previewOf: action });
  return { rid: "r1", id: "services", name: "Services", action, title: decl.title, write: true, agent: "Backend", args, previewAction: decl.preview, preview } as ActionOffer;
}

const render = (o: ActionOffer) =>
  renderToStaticMarkup(h("div", null, h(ActionPromptBody, { offer: o, error: null, clearError: () => {} }), h(ActionButtons, { offer: o, busy: false, click: () => {} })));
const text = (html: string) => html.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim();

describe("an agent's services_install: the Allow prompt shows the plan", () => {
  it("the prompt draws the app's plan: summary, steps, and Allow is offered", async () => {
    const o = await offerFor("services_install", { service: "starbase" });
    expect(o.previewAction).toBe("services_plan_preview");
    expect(planState(o)).toBe("ready");
    expect(allowReady(o)).toBe(true);
    const t = text(render(o));
    console.log(`Allow prompt (services_install starbase): ${t}`);
    expect(t).toContain("Install StarbaseCMS");
    expect(t).toContain("Allow");
    const preview = o.preview as { changes: { text: string }[] };
    for (const c of preview.changes) expect(t).toContain(c.text.replace(/&/g, "&amp;").slice(0, 20));
  });

  it("remove with deleteData shows the red step", async () => {
    const o = await offerFor("services_remove", { service: "starbase", deleteData: true }, false);
    const t = text(render(o));
    console.log(`Allow prompt (services_remove starbase deleteData): ${t}`);
    expect((o.preview as { changes: { destructive?: boolean }[] }).changes.some((c) => c.destructive)).toBe(true);
  });
});
