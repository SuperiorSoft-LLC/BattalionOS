// SPDX-License-Identifier: Apache-2.0
// Render smoke (no DOM): the desktop Shell and its phone sibling draw every tab of a server and of This PC, and the
// "Add server" steps draw their content, without throwing. What the panels read later (effects) is covered by the
// engine tests; this catches a view that breaks on its first render.
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { servicesOver } from "../src/api";
import { HOME, LOCAL, mockEngine } from "../src/mock/engine";
import { Shell } from "../src/Shell";
import { ShellPhone } from "../src/Shell.phone";
import { initial, NEW_SERVER, reduce, type MainTab, type Model } from "../src/store";
import type { Target } from "../src/types";
import { AddCatalogDialog, isCatalogUrl } from "../src/ui/AddCatalog";
import { AddServerDialog } from "../src/ui/AddServer";
import { ContainerCard, WATCH_NOTE } from "../src/ui/Adopt";
import type { Actions } from "../src/useServices";

const api = servicesOver(mockEngine({ stepMs: 0 }), async () => null);
const targets = async () => (await api.targets()) as Target[];
const noop = () => {};
const a = new Proxy({}, { get: (_t, k) => (k === "addServer" ? new Proxy({}, { get: () => noop }) : noop) }) as unknown as Actions;

async function model(target: string, tab: MainTab): Promise<Model> {
  let m = reduce(initial, { type: "targets", load: { status: "ready", data: await targets() } });
  m = reduce(m, { type: "select-target", id: target });
  m = reduce(m, { type: "installed", target, load: { status: "ready", data: await api.list(target) } });
  m = reduce(m, { type: "catalog", target, load: { status: "ready", data: await api.catalog(target) } });
  return reduce(m, { type: "tab", tab });
}

describe("render smoke", () => {
  for (const [target, tabs] of [
    [HOME, ["installed", "catalog", "adopt", "activity", "devices"]],
    [LOCAL, ["installed", "catalog", "adopt", "activity"]],
  ] as const)
    for (const tab of tabs)
      it(`${target} · ${tab} (desktop and phone)`, async () => {
        const m = await model(target, tab);
        const desk = renderToStaticMarkup(<Shell m={m} a={a} api={api} />);
        const phone = renderToStaticMarkup(<ShellPhone m={m} a={a} api={api} />);
        expect(desk).toContain("Add server");
        expect(desk).toContain("home-server");
        expect(phone).toContain("Server");
        if (target === HOME) expect(desk).toContain("Devices");
        else expect(desk).not.toContain(">Devices<");
      });

  it("an offline server shows why", async () => {
    let m = reduce(initial, { type: "targets", load: { status: "ready", data: await targets() } });
    m = reduce(m, { type: "select-target", id: "lab-box" });
    expect(renderToStaticMarkup(<Shell m={m} a={a} api={api} />)).toContain("No answer from 192.0.2.42:2222");
  });

  it("Add server: each step renders", async () => {
    const probe = await api.serverProbe({ host: "smoke.example.org", port: 22, user: "root" });
    const check = await api.serverTrust(probe.probeId, probe.hostKey.fingerprint);
    const added = await api.serverInstall(probe.probeId, "smoke");
    const base = await model(LOCAL, "installed");
    for (const w of [
      { ...NEW_SERVER },
      { ...NEW_SERVER, step: "hostkey" as const, probe },
      { ...NEW_SERVER, step: "check" as const, probe, check },
      { ...NEW_SERVER, step: "check" as const, probe, check: { ...check, manager: "unpaired" as const } },
      { ...NEW_SERVER, step: "done" as const, probe, check, added },
    ])
      expect(() => renderToStaticMarkup(<AddServerDialog m={{ ...base, addServer: w }} a={a} />)).not.toThrow();
  });
});

describe("adopt: watch is labelled as not read-only (CM-SEC4 L3)", () => {
  it("every Watch button carries the note", async () => {
    expect(WATCH_NOTE).toContain("not read-only");
    expect(WATCH_NOTE).toMatch(/start, stop and restart/);
    const m = await model(HOME, "adopt");
    const c = (await api.adoptable(HOME)).find((x) => !x.adopted)!;
    const html = renderToStaticMarkup(<ContainerCard c={c} m={m} a={a} />);
    expect(html).toContain(`title="${WATCH_NOTE}"`);
  });
});

describe("add catalog dialog", () => {
  it("draws when open and nothing when closed, without throwing (the dialog is a portal: no static markup)", () => {
    const open = reduce(initial, { type: "add-catalog", open: true });
    expect(() => renderToStaticMarkup(<AddCatalogDialog m={open} a={a} api={api} />)).not.toThrow();
    expect(renderToStaticMarkup(<AddCatalogDialog m={initial} a={a} api={api} />)).toBe("");
  });

  it("takes only https addresses", () => {
    expect(isCatalogUrl("https://example.com/catalog.json")).toBe(true);
    expect(isCatalogUrl("http://example.com/catalog.json")).toBe(false);
    expect(isCatalogUrl("file:///C:/x.json")).toBe(false);
    expect(isCatalogUrl("")).toBe(false);
  });
});
