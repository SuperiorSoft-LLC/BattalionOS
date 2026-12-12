// SPDX-License-Identifier: MPL-2.0
// KEY-MISMATCH-UPDATE-1: another publisher's version is a source switch ("Test version X from <source>"), never an Update.
import { afterEach, describe, expect, it, vi } from "vitest";
import { hostOs, type Catalog, type InstalledApp, type SourceSwitch } from "../src/os";
import { availableOf, initial, reduce, sourceLabel, switchConfirmText, switchesOf, testOfferOf } from "../src/store";

const dev: SourceSwitch = { source: "local:Dev local repo", fromLocalRepo: true, channel: "stable", version: "1.1.0", newer: true, sameKey: false, fingerprint: "ab12 cd34 ef56 7890", unavailable: null };
const rel: SourceSwitch = { source: "https://example.test/catalog.json", fromLocalRepo: false, channel: "stable", version: "1.0.0", newer: false, sameKey: false, fingerprint: "1111 2222 3333 4444", unavailable: null };
const app: InstalledApp = { id: "armory", version: "1.0.0", state: "stopped", channel: "stable" };
const model = (switches: Record<string, SourceSwitch[]>) => {
  const m = reduce(initial, { type: "installed-loaded", apps: [app] });
  const catalog: Catalog = { apps: [], rejected: [], sourceErrors: [], fromCache: false, switches };
  return reduce(m, { type: "catalog-loaded", catalog });
};

afterEach(() => vi.unstubAllGlobals());

describe("source switches", () => {
  it("offer the newer other-publisher version as a test version, not as an update", () => {
    const m = model({ armory: [dev, rel] });
    expect(availableOf(m, "armory")).toBeNull();
    expect(testOfferOf(m, "armory")).toEqual(dev);
    expect(switchesOf(m, "armory")).toHaveLength(2);
    expect(testOfferOf(model({ armory: [rel] }), "armory")).toBeNull();
    expect(testOfferOf(model({ armory: [{ ...dev, unavailable: "Not available for x yet." }] }), "armory")).toBeNull();
  });

  it("the confirm names the key fingerprint, the publisher change, kept data and the way back", () => {
    const t = switchConfirmText("Armory", dev);
    expect(t).toContain("ab12 cd34 ef56 7890");
    expect(t).toContain("replaces the installed app's publisher");
    expect(t).toContain("data is kept");
    expect(t).toContain("switch to the release source");
    expect(sourceLabel("local:Dev local repo")).toBe("Dev local repo");
  });

  it("switching calls os_switch_app_source with the confirmed fingerprint", async () => {
    const invoke = vi.fn(async () => null);
    vi.stubGlobal("__TAURI__", { core: { invoke }, event: { listen: async () => () => {} } });
    await hostOs.switchSource!("armory", dev.source, dev.fingerprint!);
    expect(invoke).toHaveBeenCalledWith("os_switch_app_source", { id: "armory", source: dev.source, fingerprint: dev.fingerprint });
  });
});
