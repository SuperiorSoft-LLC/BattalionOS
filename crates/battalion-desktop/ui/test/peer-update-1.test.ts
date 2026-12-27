// SPDX-License-Identifier: MPL-2.0
// PEER-UPDATE-1: a paired server's versions and its updates on its row: what is offered, what the owner agrees to, the progress and the
// end in plain words, an older server's one command, and Set up for sites sending Services the same way.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { PeerListView } from "../src/PeersSettings";
import { PeerUpdate } from "../src/PeerUpdate";
import { allowsUpdate, updatePatch, type PeerRow } from "../src/peers";
import { actionLabel, actions, bring, confirmText, hint, updateRefusal, versionsText, type UpdateJob, type UpdateState } from "../src/peerUpdates";
import { installApp, type SetupCheck } from "../src/sitesSetup";

const state = (over: Partial<UpdateState> = {}): UpdateState => ({
  old: false, version: "0.2.22", platform: "linux-x86_64-server", canUpdate: true, how: "installer", command: null,
  offer: { version: "0.2.23" }, note: null, apps: [{ id: "services", installed: true, version: "0.5.0", offer: null }], job: null, ...over,
});
const job = (over: Partial<UpdateJob> = {}): UpdateJob => ({ what: { kind: "os" }, name: "BattalionOS", version: "0.2.23", step: "sending", percent: 40, text: "Sending BattalionOS 0.2.23 to srv.", rolledBack: false, ...over });
const peer = (over: Partial<PeerRow> = {}): PeerRow => ({ id: "p1", name: "srv", remoteName: "srv", side: "dialer", url: "https://os.example.com", grants: {}, pairedAt: 1, lastSeen: null, status: "online", ...over });
const noop = () => {};
const draw = (initial: Parameters<typeof PeerUpdate>[0]["initial"]) => renderToStaticMarkup(h(PeerUpdate, { id: "p1", name: "srv", call: vi.fn(), initial }));

describe("what the row offers", () => {
  it("shows both versions and offers the newer ones", () => {
    const s = state({ apps: [{ id: "services", installed: true, version: "0.5.0", offer: { version: "0.5.1", name: "Services" } }] });
    expect(versionsText(s)).toBe("BattalionOS 0.2.22 · Services 0.5.0");
    expect(actions(s).map(actionLabel)).toEqual(["Update BattalionOS 0.2.23", "Update Services 0.5.1"]);
    expect(actions(state({ offer: null, apps: [{ id: "services", installed: false, offer: { version: "0.5.1", name: "Services" } }] })).map(actionLabel)).toEqual(["Install Services 0.5.1"]);
    expect(hint("srv", state({ offer: null }))).toBe("Up to date.");
  });
  it("says what happens before the owner agrees", () => {
    const os = confirmText("srv", actions(state())[0]!);
    for (const t of ["from 0.2.22 to 0.2.23", "backs up its data", "goes back to 0.2.22 with its data by itself", "Sites keep running", "keystore is locked"]) expect(os).toContain(t);
    expect(draw({ state: state(), confirm: actions(state())[0] })).toContain("data-peer-update-confirm");
  });
  it("gives an older server the one command, and an image server no button", () => {
    const old = draw({ state: { old: true, command: "curl -fsSL https://x/install.sh | sudo sh -s -- --bundle https://x/b.tar.gz", job: null } });
    expect(old).toContain("runs an older BattalionOS");
    expect(old).toContain("sudo sh -s -- --bundle https://x/b.tar.gz");
    expect(old).not.toContain("data-peer-update-go");
    const image = state({ canUpdate: false, how: "image" });
    expect(actions(image)).toEqual([]);
    expect(hint("srv", image)).toContain("updates with its server image");
    expect(hint("srv", state({ canUpdate: false, how: "installer", command: "sudo sh install.sh" }))).toContain("installer run once");
  });
});

describe("a running update", () => {
  it("shows the progress, then the end", () => {
    const html = draw({ state: state({ job: job() }) });
    expect(html).toContain("Sending BattalionOS 0.2.23 to srv. 40%");
    expect(html).toContain("aria-valuenow=\"40\"");
    expect(html).not.toContain("data-peer-update-go");
    expect(draw({ state: state({ offer: null, job: job({ step: "done", percent: null, text: "BattalionOS 0.2.23 runs." }) }) })).toContain("data-peer-update-done");
    const back = draw({ state: state({ job: job({ step: "failed", percent: null, rolledBack: true, text: "BattalionOS 0.2.22 runs again with its data as it was before." }) }) });
    expect(back).toContain("runs again with its data");
    expect(back).toContain("data-peer-update-go");
  });
  it("is followed to its end, and a failure is thrown with the host's words", async () => {
    const steps = [job({ step: "applying", percent: null, text: "srv restarts" }), job({ step: "done", percent: null, text: "runs" })];
    const call = vi.fn(async (_id: string, step: string) => (step === "start" ? { job: job() } : { job: steps.shift() }));
    const seen: string[] = [];
    expect((await bring(call, "p1", undefined, (j) => seen.push(j.step), 0)).text).toBe("runs");
    expect(seen).toEqual(["sending", "applying", "done"]);
    const bad = vi.fn(async (_id: string, step: string) => (step === "start" ? { job: job() } : { job: job({ step: "failed", text: "srv refused the update: not signed." }) }));
    await expect(bring(bad, "p1", undefined, noop, 0)).rejects.toThrow("not signed");
  });
  it("says a grant that is off in plain words", () => {
    expect(updateRefusal("srv", new Error("this computer does not let you update it (x) [permission]"))).toContain("Can update this computer");
    expect(updateRefusal("srv", new Error("that computer is offline [unreachable]"))).toContain("did not answer");
  });
});

describe("the paired computers card", () => {
  const list = (p: PeerRow, update = vi.fn(async () => state())) => renderToStaticMarkup(h(PeerListView, { peers: [p], now: 0, onRename: noop, onChanges: noop, onUnpair: noop, onUpdateGrant: noop, update }));
  it("shows versions on an online computer this one dials only", () => {
    expect(list(peer())).toContain("data-peer-update=\"p1\"");
    expect(list(peer({ status: "offline" }))).not.toContain("data-peer-update=\"");
    expect(list(peer({ side: "listener" }))).not.toContain("data-peer-update=\"");
  });
  it("has the grant, off unless the host says on, with what it allows in sight", () => {
    const on = { update: { on: true, write: false } };
    const off = list(peer());
    expect(off).toMatch(/aria-checked="false"[^>]*data-peer-update-grant/);
    expect(off).toContain("Can update this computer");
    expect(off).toContain("srv can update BattalionOS and install or update apps here");
    expect(list(peer({ grants: on }))).toMatch(/aria-checked="true"[^>]*data-peer-update-grant/);
    expect([allowsUpdate(peer()), allowsUpdate(peer({ grants: on }))]).toEqual([false, true]);
    expect(updatePatch(false)).toEqual({ update: { on: false, write: false } });
  });
});

describe("Set up for sites", () => {
  const check = { apps: [{ id: "services", installed: false }] } as unknown as SetupCheck;
  it("sends Services from this computer when its catalogs have it", async () => {
    const setup = vi.fn(async () => ({}));
    const update = vi.fn(async (_id: string, step: string, _f?: Record<string, unknown>) => (step === "start" ? { job: job({ step: "done" }) } : state({ apps: [{ id: "services", installed: false, offer: { version: "0.5.1", name: "Services" } }] })));
    await installApp(setup, "p1", check, update);
    expect(update.mock.calls).toEqual([["p1", "state", { apps: ["services"], check: true }], ["p1", "start", { app: "services" }]]);
    expect(setup).not.toHaveBeenCalled();
  });
  it("uses the server's own catalogs when it does not, or the server is older", async () => {
    for (const update of [vi.fn(async () => state()), vi.fn(async () => ({ old: true })), vi.fn(async () => Promise.reject(new Error("no [permission]")))]) {
      const setup = vi.fn(async () => ({}));
      await installApp(setup, "p1", check, update);
      expect(setup.mock.calls).toEqual([["p1", "install", { app: "services" }]]);
    }
  });
});
