// SPDX-License-Identifier: Apache-2.0
// CM-B7, the remote parts: the mock manager keeps CLOUD-MANAGER.md's rules (host key before trust, install pins this
// device as admin, the pairing code format, adoption watch/manage with the watch-only cases, roles and the last admin, an
// audit line for every accepted and refused command with a hash chain), and the model drives "Add server" step by step.
import { describe, expect, it } from "vitest";
import { CMD, servicesOver } from "../src/api";
import { checkChain, HOME, LAB, LOCAL, ME, mockEngine } from "../src/mock/engine";
import { addressProblem, allowLabel, formatPairCode, initial, installBlocker, NEW_SERVER, reduce, tabsOf, type Model } from "../src/store";
import type { PlanRequest, ServerCheck, Target } from "../src/types";
import { groupAdoptable } from "../src/ui/Adopt";
import { canChange } from "../src/ui/Devices";
import { stateOf } from "../src/ui/Targets";
import { auditText } from "../src/ui/Activity";

const setup = (opts: Parameters<typeof mockEngine>[0] = {}) => {
  const t = mockEngine({ stepMs: 0, ...opts });
  return { t, api: servicesOver(t, async () => null) };
};
const sign = async (api: ReturnType<typeof setup>["api"], req: PlanRequest) => {
  const { plan, planSha256 } = await api.plan(req);
  return { plan, run: () => api.apply(req, planSha256) };
};

describe("server targets", () => {
  it("a server says online or offline, its address, and this device's role", async () => {
    const ts = await setup().api.targets();
    const home = ts.find((t) => t.id === HOME)!;
    const lab = ts.find((t) => t.id === LAB)!;
    expect(stateOf(home)).toEqual({ text: "Online · admin", dot: "done" });
    expect(stateOf(lab)).toEqual({ text: "Offline", dot: "error" });
    expect(lab.reason).toMatch(/^No answer from 10\.0\.0\.42:2222/);
    expect(home.server).toMatchObject({ host: "home.example.net", user: "deploy", pairing: "paired", role: "admin" });
  });
  it("an offline server refuses its calls with the reason", async () => {
    await expect(setup().api.list(LAB)).rejects.toThrow(/^unreachable: No answer/);
  });
  it("server-down and no-servers options", async () => {
    expect((await setup({ serverDown: true }).api.targets()).find((t) => t.id === HOME)!.reachable).toBe(false);
    expect((await setup({ servers: false }).api.targets()).map((t) => t.id)).toEqual([LOCAL, "droplets"]);
  });
  it("a server has its own services, with addresses on its own name", async () => {
    const list = await setup().api.list(HOME);
    expect(list.map((s) => s.id)).toEqual(["caddy", "postgres"]);
    const plan = (await setup().api.plan({ op: "install", target: HOME, service: "starbase" })).plan;
    expect(plan.changes.some((c) => c.text.includes("https://starbase.home.example.net"))).toBe(true);
  });
});

describe("Add server", () => {
  it("connect -> host key -> trust (check) -> install pins this device as the only admin", async () => {
    const { api } = setup();
    const probe = await api.serverProbe({ host: "new.example.org", port: 22, user: "root" });
    expect(probe.hostKey.fingerprint).toMatch(/^SHA256:[A-Za-z0-9+/]{43}$/);
    expect(probe.deviceSshKey).toMatch(/^ssh-ed25519 /);
    await expect(api.serverTrust(probe.probeId, "SHA256:somethingelse")).rejects.toThrow(/^host-key-changed/);
    const check = await api.serverTrust(probe.probeId, probe.hostKey.fingerprint);
    expect(check.manager).toBe("none");
    const added = await api.serverInstall(probe.probeId, "");
    expect(added).toMatchObject({ via: "install", setVersion: 1, admin: { deviceId: ME.id, fingerprint: ME.fingerprint } });
    expect(added.target).toMatchObject({ id: "new", label: "new", kind: "ssh", reachable: true });
    const devices = await api.devices("new");
    expect(devices.devices.map((d) => [d.id, d.role, d.addedBy])).toEqual([[ME.id, "admin", "pinned at install"]]);
    expect((await api.targets()).some((t) => t.id === "new")).toBe(true);
    expect((await api.audit("new", "target")).entries.map((e) => e.op)).toEqual(["pair"]);
  });
  it("installing before the host key is trusted is refused", async () => {
    const { api } = setup();
    const probe = await api.serverProbe({ host: "x.example.org", port: 22, user: "root" });
    await expect(api.serverInstall(probe.probeId, "x")).rejects.toThrow(/^probe-gone/);
  });
  it("a running manager pairs with its code: the format is checked, a wrong code is refused", async () => {
    const { api } = setup();
    const probe = await api.serverProbe({ host: "manual.example.org", port: 2200, user: "ops" });
    expect((await api.serverTrust(probe.probeId, probe.hostKey.fingerprint)).manager).toBe("unpaired");
    await expect(api.serverInstall(probe.probeId, "m")).rejects.toThrow(/^manager-running/);
    await expect(api.serverPair(probe.probeId, "m", "1234")).rejects.toThrow(/^bad-code/);
    await expect(api.serverPair(probe.probeId, "m", "0000-AAAA-BBBB-CCCC")).rejects.toThrow(/^wrong-code/);
    const added = await api.serverPair(probe.probeId, "Manual box", "7KQ2-M9XD-4TPA-H3WN");
    expect(added).toMatchObject({ via: "code", target: { id: "manual-box", label: "Manual box" } });
  });
  it("refuses bad addresses, unreachable hosts and a server already added", async () => {
    const { api } = setup();
    await expect(api.serverProbe({ host: "", port: 22, user: "root" })).rejects.toThrow(/^bad-address/);
    await expect(api.serverProbe({ host: "a.example", port: 70000, user: "root" })).rejects.toThrow(/^bad-address/);
    await expect(api.serverProbe({ host: "box.invalid", port: 22, user: "root" })).rejects.toThrow(/^unreachable/);
    await expect(api.serverProbe({ host: "home.example.net", port: 22, user: "x" })).rejects.toThrow(/^already-added/);
  });
  it("a server without Docker cannot get the manager", async () => {
    const { api } = setup();
    const probe = await api.serverProbe({ host: "nodocker.example.org", port: 22, user: "root" });
    const check = await api.serverTrust(probe.probeId, probe.hostKey.fingerprint);
    expect(installBlocker(check)).toMatch(/Docker is not installed/);
    await expect(api.serverInstall(probe.probeId, "n")).rejects.toThrow(/^no-docker/);
  });
});

describe("adoption", () => {
  it("lists containers read-only, env names only, compose projects grouped first", async () => {
    const list = await setup().api.adoptable(HOME);
    expect(JSON.stringify(list)).not.toMatch(/PASSWORD=|value/);
    const groups = groupAdoptable(list);
    expect(groups.map((g) => g.project ?? g.containers[0]!.name)).toEqual(["blog", "uptime-kuma", "portainer", "legacy-api"]);
    expect(groups[0]!.containers.map((c) => c.name)).toEqual(["blog-wordpress-1", "blog-db-1"]);
  });
  it("manage a compose group: bind mounts and the compose warning in the plan; recorded as adopted", async () => {
    const { api } = setup();
    const { plan, run } = await sign(api, { op: "adopt", target: HOME, service: "compose:blog", containers: ["c-wp", "c-db"], mode: "manage" });
    expect(plan.refused).toBeUndefined();
    expect(plan.serviceName).toBe("compose project blog (manage)");
    expect(plan.warnings.map((w) => w.text).join(" ")).toMatch(/Bind mounts .*wp-content.*docker compose up for blog will fight/s);
    expect(plan.changes.some((c) => c.kind === "secret" && /8 env values/.test(c.text))).toBe(true);
    await run();
    const after = await api.adoptable(HOME);
    expect(after.filter((c) => c.compose?.project === "blog").every((c) => c.adopted?.mode === "manage")).toBe(true);
  });
  it("a socket-mounting or digest-less container can only be watched", async () => {
    const { api } = setup();
    for (const id of ["c-port", "c-legacy"]) {
      const { plan, run } = await sign(api, { op: "adopt", target: HOME, service: id, containers: [id], mode: "manage" });
      expect(plan.refused).toMatch(/can only be watched/);
      await expect(run()).rejects.toThrow(/^refused/);
    }
    const watch = await sign(api, { op: "adopt", target: HOME, service: "c-port", containers: ["c-port"], mode: "watch" });
    expect(watch.plan.refused).toBeUndefined();
    await watch.run();
  });
  it("release forgets the record; the container keeps running", async () => {
    const { api } = setup();
    const { plan, run } = await sign(api, { op: "release", target: HOME, service: "c-kuma", containers: ["c-kuma"] });
    expect(plan.changes[0]!.detail).toMatch(/keeps running/);
    await run();
    const kuma = (await api.adoptable(HOME)).find((c) => c.id === "c-kuma")!;
    expect(kuma.adopted).toBeUndefined();
    expect(kuma.state).toBe("running");
    await expect(api.plan({ op: "release", target: HOME, service: "c-kuma", containers: ["c-kuma"] })).rejects.toThrow(/^not-adopted/);
  });
});

describe("devices", () => {
  it("the set: roles, fingerprints, version and this device", async () => {
    const set = await setup().api.devices(HOME);
    expect(set.devices.map((d) => [d.name, d.role])).toEqual([
      ["This PC", "admin"],
      ["Pixel 8", "member"],
      ["Old laptop", "member"],
    ]);
    expect(set.me).toBe(ME.id);
    expect(set.version).toBe(3);
    expect(canChange(set)).toBe(true);
  });
  it("This PC has no device set", async () => {
    await expect(setup().api.devices(LOCAL)).rejects.toThrow(/^not-a-server/);
  });
  it("an admin adds a known device (no typing) and a device by its code; the set version moves", async () => {
    const { api } = setup();
    const known = await api.devicesKnown();
    const tab = known.find((k) => k.id === "dev-galaxy-tab")!;
    const a = await sign(api, { op: "devices.add", target: HOME, service: tab.id, device: { id: tab.id, name: tab.name, kind: tab.kind, role: "member", key: tab.key } });
    expect(a.plan.changes.map((c) => c.text)).toEqual(["Add Galaxy Tab S9 as member", "Device set version 3 → 4"]);
    await a.run();
    await expect(api.plan({ op: "devices.add", target: HOME, service: "dev-x", device: { id: "dev-x", name: "X", kind: "phone", role: "member", code: "nope" } })).rejects.toThrow(/^bad-code/);
    const b = await sign(api, { op: "devices.add", target: HOME, service: "dev-x", device: { id: "dev-x", name: "Work laptop", kind: "laptop", role: "admin", code: "7KQ2-M9XD-4TPA" } });
    expect(b.plan.warnings[0]!.text).toMatch(/admin can add and remove/);
    await b.run();
    const set = await api.devices(HOME);
    expect(set.version).toBe(5);
    expect(set.devices.map((d) => d.name)).toContain("Work laptop");
  });
  it("revoke and role changes; the last admin is protected", async () => {
    const { api } = setup();
    const last = await sign(api, { op: "devices.remove", target: HOME, service: ME.id });
    expect(last.plan.refused).toMatch(/last admin/);
    expect((await api.plan({ op: "devices.role", target: HOME, service: ME.id, role: "member" })).plan.refused).toMatch(/last admin/);
    const promote = await sign(api, { op: "devices.role", target: HOME, service: "dev-pixel-8", role: "admin" });
    await promote.run();
    const revoke = await sign(api, { op: "devices.remove", target: HOME, service: "dev-old-laptop" });
    expect(revoke.plan.changes[0]).toMatchObject({ destructive: true, text: "Revoke Old laptop" });
    await revoke.run();
    const set = await api.devices(HOME);
    expect(set.devices.map((d) => [d.name, d.role])).toEqual([
      ["This PC", "admin"],
      ["Pixel 8", "admin"],
    ]);
  });
  it("a member may not change the set", async () => {
    const { t, api } = setup();
    t.setOnline(LAB, true);
    const set = await api.devices(LAB);
    expect(canChange(set)).toBe(false);
    const p = await api.plan({ op: "devices.remove", target: LAB, service: "dev-lab-admin" });
    expect(p.plan.refused).toMatch(/Only an admin/);
  });
});

describe("activity", () => {
  it("every signed command is written with who signed it, newest first, and the chain holds", async () => {
    const { api } = setup();
    const before = await api.audit(HOME, "target");
    expect(before.chain.ok).toBe(true);
    expect(before.entries.some((e) => e.actorName === "Pixel 8" && e.op === "update" && e.outcome === "accepted")).toBe(true);
    expect(before.entries.some((e) => e.outcome === "refused" && /^expired/.test(e.refusal ?? ""))).toBe(true);
    const { run } = await sign(api, { op: "adopt", target: HOME, service: "c-port", containers: ["c-port"], mode: "watch" });
    await run();
    const after = await api.audit(HOME, "target");
    expect(after.entries[0]).toMatchObject({ op: "adopt", actor: ME.id, actorName: "This PC", actorKind: "pc", outcome: "accepted", subjectName: "portainer (watch)" });
    expect(auditText(after.entries[0]!)).toBe("Adopt portainer (watch)");
    expect(after.chain.ok).toBe(true);
  });
  it("a refused apply is written too", async () => {
    const { api } = setup();
    await expect(api.apply({ op: "devices.remove", target: HOME, service: ME.id }, "x")).rejects.toThrow(/^refused/);
    const top = (await api.audit(HOME, "target")).entries[0]!;
    expect(top).toMatchObject({ op: "devices.remove", outcome: "refused" });
    expect(top.refusal).toMatch(/last admin/);
  });
  it("this device's own log spans targets", async () => {
    const { api } = setup();
    const log = await api.audit(LOCAL, "device");
    expect(new Set(log.entries.map((e) => e.target))).toEqual(new Set([LOCAL, HOME]));
    expect(log.entries.every((e) => e.actor === ME.id)).toBe(true);
    expect(log.chain.ok).toBe(true);
  });
  it("an edited line breaks the chain at that line", async () => {
    const log = await setup({ auditBroken: true }).api.audit(HOME, "target");
    expect(log.chain).toEqual({ ok: false, brokenAt: 5 });
    expect(checkChain([...log.entries].reverse())).toEqual({ ok: false, brokenAt: 5 });
  });
});

describe("the model's Add server flow", () => {
  const T: Target[] = [{ id: LOCAL, label: "This PC", kind: "local", reachable: true }];
  const probe = { probeId: "p-1", host: "h.example", port: 22, user: "root", hostKey: { alg: "ssh-ed25519", fingerprint: "SHA256:x" }, deviceSshKey: "ssh-ed25519 A" };
  const check: ServerCheck = { os: "Ubuntu", arch: "x86_64", memoryMb: 2000, diskFreeGb: 20, docker: "27", dockerAccess: true, forwarding: true, manager: "none" };
  it("steps forward, back, and forgets the host key when the address changes", () => {
    let m: Model = reduce(reduce(initial, { type: "targets", load: { status: "ready", data: T } }), { type: "add-server-open" });
    expect(m.addServer).toEqual(NEW_SERVER);
    m = reduce(m, { type: "add-server-edit", patch: { address: { host: "h.example" } } });
    m = reduce(m, { type: "add-server-busy" });
    expect(reduce(m, { type: "add-server-close" })).toBe(m);
    m = reduce(m, { type: "add-server-probed", probe });
    expect(m.addServer).toMatchObject({ step: "hostkey", busy: false });
    m = reduce(m, { type: "add-server-checked", check });
    expect(m.addServer!.step).toBe("check");
    m = reduce(m, { type: "add-server-back" });
    expect(m.addServer).toMatchObject({ step: "hostkey", check: undefined });
    m = reduce(m, { type: "add-server-edit", patch: { address: { port: 2222 } } });
    expect(m.addServer).toMatchObject({ step: "address", probe: undefined, address: { host: "h.example", port: 2222 } });
    m = reduce(m, { type: "add-server-error", error: "unreachable" });
    expect(m.addServer!.error).toBe("unreachable");
    expect(reduce(m, { type: "add-server-close" }).addServer).toBeNull();
  });
  it("address checks, pairing code formatting, install blockers", () => {
    expect(addressProblem({ host: "", port: 22, user: "root" })).toMatch(/name or IP/);
    expect(addressProblem({ host: "h", port: 0, user: "root" })).toMatch(/port/);
    expect(addressProblem({ host: "h", port: 22, user: "root" })).toBeNull();
    expect(formatPairCode("7kq2m9xd4tpah3wn")).toBe("7KQ2-M9XD-4TPA-H3WN");
    expect(formatPairCode("o1l-iabc")).toBe("0111-ABC");
    expect(formatPairCode("abcdabcdabcdabcdabcd", 12)).toBe("ABCD-ABCD-ABCD");
    expect(installBlocker(check)).toBeNull();
    expect(installBlocker({ ...check, dockerAccess: false })).toMatch(/docker group/);
    expect(installBlocker({ ...check, forwarding: false })).toMatch(/AllowTcpForwarding/);
  });
  it("tabs: servers add Devices; leaving a server on Devices falls back to Installed", () => {
    const S: Target[] = [...T, { id: HOME, label: "home", kind: "ssh", reachable: true }];
    expect(tabsOf(S[0])).not.toContain("devices");
    expect(tabsOf(S[1])).toContain("devices");
    let m = reduce(initial, { type: "targets", load: { status: "ready", data: S } });
    m = reduce(reduce(m, { type: "select-target", id: HOME }), { type: "tab", tab: "devices" });
    expect(reduce(m, { type: "select-target", id: LOCAL }).tab).toBe("installed");
    m = reduce(m, { type: "tab", tab: "activity" });
    expect(reduce(m, { type: "select-target", id: LOCAL }).tab).toBe("activity");
  });
  it("a change on the selected target bumps rev; another target's does not", () => {
    const m = reduce(initial, { type: "targets", load: { status: "ready", data: T } });
    expect(reduce(m, { type: "changed", target: LOCAL }).rev).toBe(1);
    expect(reduce(m, { type: "changed", target: "" }).rev).toBe(1);
    expect(reduce(m, { type: "changed", target: HOME })).toBe(m);
  });
  it("signed trust commands say Sign; revoke is the destructive one", () => {
    expect(allowLabel({ op: "adopt", target: HOME, service: "x", mode: "manage" })).toEqual({ text: "Sign and manage", destructive: false });
    expect(allowLabel({ op: "devices.remove", target: HOME, service: "x" })).toEqual({ text: "Sign and revoke", destructive: true });
  });
});

describe("the remote calls are os_services_* calls", () => {
  it("names", () => {
    for (const k of ["serverProbe", "serverTrust", "serverInstall", "serverPair", "adoptable", "audit", "devices", "devicesKnown"] as const) expect(CMD[k]).toMatch(/^os_services_/);
  });
});
