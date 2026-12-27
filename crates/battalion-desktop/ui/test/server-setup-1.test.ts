// SPDX-License-Identifier: MPL-2.0
// SERVER-SETUP-1: "Set up this server for sites" on a paired computer's row: the checklist in plain words from what the server says
// (Services, the grant, Docker through Services, ports 80/443, keystore, public address), the steps it asks over the link
// (os_peer_setup check / install / grant / call), the grant asked of the owner first, and the refusals in plain words.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { PeerListView } from "../src/PeersSettings";
import { ServerSetup } from "../src/ServerSetup";
import { allowsSetup, setupPatch, type PeerRow } from "../src/peers";
import { allowSites, checklist, inspect, installApp, isPrivateHost, publicEdge, publicIp, ready, setupRefusal, SITES, type SetupCheck } from "../src/sitesSetup";

const check = (over: Partial<SetupCheck> = {}): SetupCheck => ({
  name: "srv", os: "linux", arch: "x86_64",
  apps: [{ id: "services", installed: true, version: "0.4.0" }],
  ports: [{ port: 80, inUse: false }, { port: 443, inUse: false }],
  keystore: { exists: true, unlocked: true },
  publicUrl: "https://os.example.com",
  grants: { files: { on: true, write: true }, services: { on: true, write: true } },
  ...over,
});
const states = (items: { key: string; state: string }[]) => Object.fromEntries(items.map((i) => [i.key, i.state]));
const peer = (over: Partial<PeerRow> = {}): PeerRow => ({ id: "p1", name: "srv", remoteName: "srv", side: "dialer", url: "https://os.example.com", grants: {}, pairedAt: 1, lastSeen: null, status: "online", ...over });
const noop = () => {};

describe("the checklist", () => {
  it("is all done for a ready server", () => {
    const items = checklist("srv", check(), { ok: true, services: [] }, null);
    expect(states(items)).toEqual({ services: "ok", grant: "ok", docker: "ok", ports: "ok", keystore: "ok", address: "ok" });
    expect(ready(items)).toBe(true);
    expect(items.find((i) => i.key === "address")!.text).toContain("os.example.com");
  });
  it("says what is missing on a fresh server, in plain words", () => {
    const items = checklist("srv", check({ apps: [{ id: "services", installed: false }], grants: { services: { on: false, write: false } }, keystore: { exists: false, unlocked: false }, publicUrl: "" }), null, "http://127.0.0.1:8080");
    expect(states(items)).toEqual({ services: "todo", grant: "todo", docker: "todo", ports: "ok", keystore: "todo", address: "warn" });
    expect(ready(items)).toBe(false);
    const text = items.map((i) => i.text).join("\n");
    expect(text).toContain("Services is not installed on srv yet.");
    expect(text).toContain("Create the keystore on srv");
    expect(text).toContain("127.0.0.1 is a private address");
  });
  it("fails on Docker that does not answer and on ports another program holds; the edge's own ports are fine", () => {
    const busy = check({ ports: [{ port: 80, inUse: true }, { port: 443, inUse: true }] });
    const items = checklist("srv", busy, { ok: false, text: "Docker is not running." }, null);
    expect(states(items).docker).toBe("fail");
    expect(items.find((i) => i.key === "docker")!.text).toContain("Docker does not answer on srv: Docker is not running.");
    expect(states(items).ports).toBe("fail");
    expect(items.find((i) => i.key === "ports")!.text).toContain("Ports 80 and 443 are in use by another program on srv");
    expect(states(checklist("srv", busy, { ok: true, services: [{ id: "caddy", edge: { open: true } }] }, null)).ports).toBe("ok");
    expect(states(checklist("srv", check({ ports: [{ port: 80 }, { port: 443 }] }), { ok: true, services: [] }, null)).ports).toBe("warn");
    // SERVER-SETUP-2: a server paired at its own https address holds 80/443 with the installer's front; the edge takes them over.
    const front = checklist("srv", { ...busy, front: "os.example.com" }, { ok: true, services: [] }, "https://os.example.com");
    expect(states(front).ports).toBe("ok");
    expect(front.find((i) => i.key === "ports")!.text).toContain("own https address");
  });
  it("PAIR-FIX-1: before Services is allowed, ports in use are never called another program to stop", () => {
    const base = check({ ports: [{ port: 80, inUse: true }, { port: 443, inUse: true }] });
    const own = checklist("srv", { ...base, apps: [{ id: "services", installed: true }], grants: {} } as typeof base, null, null).find((i) => i.key === "ports")!;
    expect(own.state).toBe("warn");
    expect(own.text).toContain("leave it running");
    expect(own.text).not.toMatch(/another program|stop that/);
    // No Services there: it can only be something else.
    expect(checklist("srv", { ...base, apps: [{ id: "services", installed: false }] } as typeof base, null, null).find((i) => i.key === "ports")!.text).toContain("another program");
    // Allowed, and Services runs no edge: something else holds them.
    expect(checklist("srv", base, { ok: true, services: [] }, null).find((i) => i.key === "ports")!.state).toBe("fail");
  });
  it("knows a private address from a public one", () => {
    for (const p of ["127.0.0.1", "10.1.2.3", "172.20.0.5", "192.168.1.9", "localhost", "demo.test", "[::1]", "100.100.1.1"]) expect(isPrivateHost(p), p).toBe(true);
    for (const p of ["203.0.113.7", "os.example.com", "172.32.0.1"]) expect(isPrivateHost(p), p).toBe(false);
  });
});

describe("the steps over the link", () => {
  it("checks, then probes Docker through Services only once Services is there and allowed", async () => {
    const call = vi.fn(async (_id: string, step: string) => (step === "check" ? check() : [{ id: "caddy" }]));
    const r = await inspect(call, "p1", "srv", null);
    expect(call.mock.calls).toEqual([
      ["p1", "check", { apps: ["services"], ports: [80, 443] }],
      ["p1", "call", { cmd: "os_services_list", args: { target: "this-pc" } }],
      ["p1", "call", { cmd: "os_services_sites_setup", args: { target: "this-pc" } }], // SETUP-GAP-1: how far the setup came
    ]);
    expect(states(r.items).docker).toBe("ok");
    const fresh = vi.fn(async () => check({ apps: [{ id: "services", installed: false }] }));
    await inspect(fresh, "p1", "srv", null);
    expect(fresh).toHaveBeenCalledTimes(1);
    const down = vi.fn(async (_id: string, step: string) => {
      if (step === "check") return check();
      throw new Error("Docker is not running on this computer [runtime_unavailable]");
    });
    expect((await inspect(down, "p1", "srv", null)).items.find((i) => i.key === "docker")!.text).toContain("Docker is not running on this computer.");
  });
  it("installs Services only when missing, and grants services with changes", async () => {
    const call = vi.fn(async () => ({}));
    await installApp(call, "p1", check());
    expect(call).not.toHaveBeenCalled();
    await installApp(call, "p1", check({ apps: [] }));
    await allowSites(call, "p1", "http://127.0.0.1:8080");
    expect(call.mock.calls).toEqual([
      ["p1", "install", { app: SITES.app }],
      ["p1", "grant", { capability: "services", write: true }],
      ["p1", "call", { cmd: "os_services_settings_set", args: { target: "this-pc", key: "edgeTls", value: "auto" } }],
      ["p1", "call", { cmd: "os_services_settings_set", args: { target: "this-pc", key: "edgeExposure", value: "lan" } }],
    ]);
  });
  it("tells Services there its public address when the server's address is a public IP", async () => {
    expect([publicIp("https://203.0.113.7"), publicIp("https://os.example.com"), publicIp("http://10.0.0.2:8080"), publicIp(null)]).toEqual(["203.0.113.7", null, null, null]);
    const call = vi.fn(async () => ({}));
    await publicEdge(call, "p1", "https://203.0.113.7/");
    expect(call.mock.calls.at(-1)).toEqual(["p1", "call", { cmd: "os_services_settings_set", args: { target: "this-pc", key: "publicAddresses", value: ["203.0.113.7"] } }]);
  });
  it("SERVER-READY-1: a server paired by name says its own public address, for the checklist and for Services' DNS records", async () => {
    const item = checklist("srv", check({ publicAddresses: ["203.0.113.7"] }), { ok: true, services: [] }, null).find((i) => i.key === "address")!;
    expect(item).toEqual({ key: "address", state: "ok", text: "Public address: 203.0.113.7. Point your domain's DNS at it." });
    const call = vi.fn(async () => ({}));
    await allowSites(call, "p1", "https://os.example.com", ["203.0.113.7"]);
    expect(call.mock.calls.at(-1)).toEqual(["p1", "call", { cmd: "os_services_settings_set", args: { target: "this-pc", key: "publicAddresses", value: ["203.0.113.7"] } }]);
  });
  it("says refusals in plain words", () => {
    expect(setupRefusal("srv", new Error("this computer does not let you set it up from another computer (x) [permission]"))).toBe("srv does not let this computer set it up: this computer does not let you set it up from another computer (x).");
    expect(setupRefusal("srv", new Error("no link [unreachable]"))).toContain("srv did not answer");
    expect(setupRefusal("srv", new Error("os_setup_check cannot be called by a paired computer [unsupported]"))).toContain("older BattalionOS");
    expect(setupRefusal("srv", new Error("services is in none of the catalogs this computer reads (its Armory sources) [not_found]"))).toContain("Add the catalog that has Services");
  });
});

describe("the sheet and the row", () => {
  it("offers Set up for sites on an online computer only", () => {
    const html = renderToStaticMarkup(h(PeerListView, { peers: [peer(), peer({ id: "p2", name: "off", status: "offline" })], now: 0, onRename: noop, onChanges: noop, onUnpair: noop, onSetup: noop }));
    expect(html).toContain("aria-label=\"Set up srv for sites\"");
    expect(html).not.toContain("Set up off for sites");
    expect(renderToStaticMarkup(h(PeerListView, { peers: [peer()], now: 0, onRename: noop, onChanges: noop, onUnpair: noop }))).not.toContain("data-peer-setup");
  });
  it("shows Can set this computer up, as the host says it counts", () => {
    const on = renderToStaticMarkup(h(PeerListView, { peers: [peer({ grants: { setup: { on: true, write: false } } })], now: 0, onRename: noop, onChanges: noop, onUnpair: noop, onSetupGrant: noop }));
    expect(on).toContain("Can set this computer up");
    expect(on).toMatch(/aria-checked="true"[^>]*data-peer-setup-grant|data-peer-setup-grant[^>]*aria-checked="true"/);
    expect(allowsSetup(peer())).toBe(false);
    expect(allowsSetup(peer({ grants: { setup: { on: false, write: false } } }))).toBe(false);
    expect(setupPatch(true)).toEqual({ setup: { on: true, write: false } });
  });
  it("draws the checklist, the Set up button, and the owner's confirm before the grant", () => {
    const c = check({ apps: [{ id: "services", installed: false }], grants: { services: { on: false, write: false } } });
    const items = checklist("srv", c, null, null);
    const html = renderToStaticMarkup(h(ServerSetup, { id: "p1", name: "srv", url: null, call: vi.fn(), onClose: noop, initial: { check: c, items } }));
    expect(html).toContain("Set up srv for sites");
    expect(html).toContain("data-setup-item=\"services\" data-setup-state=\"todo\"");
    expect(html).toContain("data-server-setup-go");
    const confirm = renderToStaticMarkup(h(ServerSetup, { id: "p1", name: "srv", url: null, call: vi.fn(), onClose: noop, initial: { check: c, items, phase: "confirm" } }));
    expect(confirm).toContain("Let this computer manage sites on srv?");
    expect(confirm).toContain("opens ports 80 and 443 and gets HTTPS certificates automatically");
    expect(confirm).not.toContain("data-server-setup-go");
    const ok = check();
    const done = renderToStaticMarkup(h(ServerSetup, { id: "p1", name: "srv", url: null, call: vi.fn(), onClose: noop, initial: { check: ok, items: checklist("srv", ok, { ok: true, services: [] }, null) } }));
    expect(done).toContain("srv is ready for sites");
  });
});
