// SPDX-License-Identifier: MPL-2.0
// SETUP-GAP-1: "Set up for sites" can break off after every step. The paired server's row then says so, its button reads "Finish
// setup", and pressing it goes on to the end from there.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { PeerListView } from "../src/PeersSettings";
import type { PeerRow } from "../src/peers";
import { allowSites, inspect, setUpSites, unfinished, type SetupCall } from "../src/sitesSetup";

const NAME = "https://os.example.com";
/** A server that does what the real one does, and loses the link at its `cut`-th change (before it, or after it was made). */
function server(over: { app?: boolean; knows?: boolean; os?: string } = {}) {
  const s = { app: over.app ?? false, grant: false, tls: "", exposure: "", addresses: [] as string[] };
  const made: string[] = [];
  let cut: { at: number; after: boolean } | null = null;
  const change = (what: string, f: () => void) => {
    const now = cut && made.length === cut.at;
    if (now && !cut!.after) throw ((cut = null), new Error("the link broke [unreachable]"));
    f();
    made.push(what);
    if (now) throw ((cut = null), new Error("the link broke [unreachable]"));
    return {};
  };
  const call: SetupCall = async (_id, step, f = {}) => {
    if (step === "check")
      return {
        name: "srv", os: over.os ?? "linux", arch: "x86_64", apps: [{ id: "services", installed: s.app }], ports: [], keystore: { exists: true, unlocked: true },
        publicUrl: NAME, publicAddresses: ["203.0.113.7"], front: "os.example.com", grants: { services: { on: s.grant, write: s.grant } },
      };
    if (step === "install") return change("install", () => void (s.app = true));
    if (step === "grant") return change("grant", () => void (s.grant = true));
    if (!s.grant) throw new Error("not allowed [permission]");
    const { cmd, args } = f as { cmd: string; args: { key: string; value: never } };
    if (cmd === "os_services_list") return [];
    if (cmd === "os_services_sites_setup") {
      if (over.knows === false) throw new Error("not a call a paired computer may make [unsupported]");
      return { ownAddress: "os.example.com", servesPublic: s.tls === "auto" && s.exposure === "lan", publicAddresses: s.addresses };
    }
    return change(args.key, () => void (args.key === "edgeTls" ? (s.tls = args.value) : args.key === "edgeExposure" ? (s.exposure = args.value) : (s.addresses = args.value)));
  };
  return { s, made, call, cutAt: (at: number, after: boolean) => void ((cut = { at, after }), (made.length = 0)) };
}
/** What the sheet does when "Set up" is pressed and the owner says Allow. */
async function press(call: SetupCall) {
  const { check } = await inspect(call, "p1", "srv", NAME);
  const r = await setUpSites(call, "p1", "srv", NAME, check);
  if (r.ask) await allowSites(call, "p1", r.state.check.publicUrl, r.state.check.publicAddresses);
}
const whole = { app: true, grant: true, tls: "auto", exposure: "lan", addresses: ["203.0.113.7"] };
const STEPS = ["install", "grant", "edgeTls", "edgeExposure", "publicAddresses"];

describe("a setup that breaks off", () => {
  it("is whole when nothing breaks", async () => {
    const v = server();
    expect(await unfinished(v.call, "p1"), "never begun is not unfinished").toBe(false);
    await press(v.call);
    expect(v.made).toEqual(STEPS);
    expect(v.s).toEqual(whole);
    expect(await unfinished(v.call, "p1")).toBe(false);
    const items = (await inspect(v.call, "p1", "srv", NAME)).items;
    expect(items.find((i) => i.key === "public")!.state).toBe("ok");
  });
  for (const [at, step] of STEPS.entries())
    for (const after of [false, true])
      it(`${after ? "after" : "before"} ${step} is seen, and continuing finishes it`, async () => {
        const v = server();
        v.cutAt(at, after);
        await expect(press(v.call)).rejects.toThrow("the link broke");
        const left = JSON.stringify(v.s) !== JSON.stringify(whole);
        expect(await unfinished(v.call, "p1")).toBe(v.s.app && left);
        if (v.s.grant && left) expect((await inspect(v.call, "p1", "srv", NAME)).items.find((i) => i.key === "public")!.state).toBe("todo");
        await press(v.call);
        expect(v.s).toEqual(whole);
        expect(await unfinished(v.call, "p1")).toBe(false);
      });
  it("is not claimed of a desktop, nor where Services cannot say", async () => {
    expect(await unfinished(server({ app: true, os: "windows" }).call, "p1")).toBe(false);
    const old = server({ knows: false });
    await press(old.call);
    expect(await unfinished(old.call, "p1")).toBe(false);
    expect((await inspect(old.call, "p1", "srv", NAME)).items.some((i) => i.key === "public")).toBe(false);
  });
  it("is said on the server's row, with Finish setup", () => {
    const peer = { id: "p1", name: "srv", remoteName: "srv", side: "dialer", url: NAME, grants: {}, pairedAt: 1, lastSeen: null, status: "online" } as unknown as PeerRow;
    const row = (half: boolean) => renderToStaticMarkup(h(PeerListView, { peers: [peer], now: 2, onRename: () => {}, onChanges: () => {}, onDesktop: () => {}, onUnpair: () => {}, onSetup: () => {}, setup: async () => ({}), initialUnfinished: { p1: half } }));
    expect(row(true)).toContain(">Finish setup<");
    expect(row(true)).toContain("srv is not fully set up for sites.");
    expect(row(false)).toContain(">Set up for sites<");
    expect(row(false)).not.toContain("data-peer-setup-unfinished");
  });
});
