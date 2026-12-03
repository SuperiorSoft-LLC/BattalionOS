// SPDX-License-Identifier: Apache-2.0
// CM-UI4: the Services app's controls for the engine's CM-E2E-1 / CM-SEC4 seams: "Update manager" (current -> new, the
// signed plan, Downgrade), "Remove server" (keep or remove its services and data), the plan sheet's "Downgrade" and
// "Accept key change" approvals with the SEC4 warnings, and the page calls each sends. No DOM here: views are drawn with
// renderToStaticMarkup, and the hook-free controls are called as functions so their handlers can be fired from the tree.
import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import type { Transport } from "@battalionos/app-api";
import { CMD, servicesOver } from "../src/api";
import { HOME, LAB, LOCAL, mockEngine } from "../src/mock/engine";
import { Shell } from "../src/Shell";
import { ShellPhone } from "../src/Shell.phone";
import { approvalsOf, codeOf, initial, needsApproval, reduce, type MainTab, type Model, type Sheet } from "../src/store";
import type { InstalledService, PlannedOp, PlanRequest, Target } from "../src/types";
import { Sec4Approvals, WarningText } from "../src/ui/Approvals";
import { ManagerPlanView, ManagerUpdateBody, ManagerUpdateDialog } from "../src/ui/ManagerUpdate";
import { removalOrder, RemoveServerBody, RemoveServerDialog } from "../src/ui/RemoveServer";
import { managerUpdateBlocker, ServerActions } from "../src/ui/ServerActions";
import { UpdatesPanel } from "../src/ui/panels/Updates";
import type { Actions } from "../src/useServices";

const setup = (opts: Parameters<typeof mockEngine>[0] = {}) => {
  const t = mockEngine({ stepMs: 0, ...opts });
  return { t, api: servicesOver(t, async () => "C:\\Releases\\manager 0.2.0\\service.json") };
};
const noop = () => {};
const actions = (spy: Record<string, (...x: unknown[]) => void> = {}) =>
  new Proxy({}, { get: (_t, k) => (k === "addServer" || k === "addCatalog" || k === "serverDialog" ? new Proxy({}, { get: (_u, j) => spy[`${String(k)}.${String(j)}`] ?? noop }) : (spy[String(k)] ?? noop)) }) as unknown as Actions;

async function model(api: ReturnType<typeof setup>["api"], target: string, tab: MainTab = "installed"): Promise<Model> {
  let m = reduce(initial, { type: "targets", load: { status: "ready", data: (await api.targets()) as Target[] } });
  m = reduce(m, { type: "select-target", id: target });
  if ((await api.targets()).find((t) => t.id === target)?.reachable) {
    m = reduce(m, { type: "installed", target, load: { status: "ready", data: await api.list(target) } });
    m = reduce(m, { type: "catalog", target, load: { status: "ready", data: await api.catalog(target) } });
  }
  return reduce(m, { type: "tab", tab });
}

/** Expands hook-free function components and returns every element of the tree (handlers can then be fired). */
function walk(node: ReactNode, out: ReactElement[] = []): ReactElement[] {
  if (Array.isArray(node)) node.forEach((n) => walk(n, out));
  else if (isValidElement(node)) {
    out.push(node);
    const props = node.props as { children?: ReactNode };
    if (typeof node.type === "function" && !/^[A-Z]/.test(node.type.name) === false && node.type.name !== "Button") {
      try {
        walk((node.type as (p: unknown) => ReactNode)(node.props), out);
      } catch {
        /* a component with hooks: its props are still searchable */
      }
    }
    walk(props.children, out);
  }
  return out;
}
const find = (tree: ReactElement[], pred: (p: Record<string, unknown>, e: ReactElement) => boolean) => tree.find((e) => pred(e.props as Record<string, unknown>, e));
const textOf = (e: ReactElement): string => renderToStaticMarkup(e).replace(/<[^>]+>/g, "");

describe("page calls (CM-UI4)", () => {
  const recorder = () => {
    const sent: [string, Record<string, unknown>][] = [];
    const t: Transport = { send: async (cmd, args) => (sent.push([cmd, args ?? {}]), null), listen: () => noop } as Transport;
    return { sent, api: servicesOver(t, async () => "C:\\My Releases\\service.json") };
  };
  it("names the three new calls once", () => {
    expect([CMD.serverRemove, CMD.managerPlan, CMD.managerUpdate]).toEqual(["os_services_server_remove", "os_services_manager_plan", "os_services_manager_update"]);
  });
  it("remove server sends only the target", async () => {
    const { sent, api } = recorder();
    await api.serverRemove("home-server");
    expect(sent).toEqual([[CMD.serverRemove, { target: "home-server" }]]);
  });
  it("the release picker answers a file: url; plan and update send downgrade only when approved", async () => {
    const { sent, api } = recorder();
    const url = await api.pickManagerRelease();
    expect(url).toBe("file:///C:/My%20Releases/service.json");
    await api.managerPlan("h", url!);
    await api.managerPlan("h", url!, true);
    await api.managerUpdate("h", url!, "abc");
    await api.managerUpdate("h", url!, "abc", true);
    expect(sent).toEqual([
      [CMD.managerPlan, { target: "h", release: url }],
      [CMD.managerPlan, { target: "h", release: url, downgrade: true }],
      [CMD.managerUpdate, { target: "h", release: url, planSha256: "abc" }],
      [CMD.managerUpdate, { target: "h", release: url, planSha256: "abc", downgrade: true }],
    ]);
  });
  it("the plan carries downgrade and acceptKeyChange as the sheet set them", async () => {
    const { sent, api } = recorder();
    await api.plan({ op: "update", target: LOCAL, service: "postgres", version: "16.4", downgrade: true, acceptKeyChange: true });
    expect(sent[0]).toEqual([CMD.plan, { op: "update", target: LOCAL, service: "postgres", version: "16.4", downgrade: true, acceptKeyChange: true }]);
  });
});

describe("update: Downgrade and Accept key change (CM-SEC4 M2, M3)", () => {
  const req: PlanRequest = { op: "update", target: LOCAL, service: "postgres", version: "16.4" };
  it("the engine refuses an older version, then a changed key, until each is approved; the plan then shows both warnings", async () => {
    const { api, t } = setup();
    await expect(api.plan(req)).rejects.toThrow(/^downgrade:/);
    await expect(api.plan({ ...req, downgrade: true })).rejects.toThrow(/^image-key-changed:/);
    const ok = await api.plan({ ...req, downgrade: true, acceptKeyChange: true });
    expect(ok.plan.downgrade).toBe(true);
    expect(ok.plan.warnings.map((w) => [w.code, w.level])).toEqual(expect.arrayContaining([["downgrade", "warn"], ["key-changed", "danger"]]));
    await api.apply({ ...req, downgrade: true, acceptKeyChange: true }, ok.planSha256);
    await vi.waitFor(() => expect(t.state(LOCAL).find((s) => s.id === "postgres")!.version).toBe("16.4"));
  });

  it("which boxes the sheet shows: from the refusal code, the plan, and what is ticked", () => {
    const err = (code: string, extra: Partial<PlanRequest> = {}): Sheet => ({ status: "error", req: { ...req, ...extra }, error: "x", code });
    expect(approvalsOf(err("downgrade"))).toEqual({ downgrade: true, keyChange: false });
    expect(approvalsOf(err("image-key-changed", { downgrade: true }))).toEqual({ downgrade: true, keyChange: true });
    expect(needsApproval(err("downgrade"))).toBe(true);
    expect(needsApproval(err("busy"))).toBe(false);
    expect(approvalsOf({ status: "error", req: { ...req, op: "install" }, error: "x", code: "downgrade" })).toEqual({ downgrade: false, keyChange: false });
    expect(approvalsOf(null)).toEqual({ downgrade: false, keyChange: false });
    expect(codeOf("image-key-changed: this update removes…")).toBe("image-key-changed");
    expect(codeOf("Plain sentence.")).toBeNull();
  });

  it("the boxes draw and fire approve with the flag; ticked ones stay shown", () => {
    const onApprove = vi.fn();
    const sheet: Sheet = { status: "error", req: { ...req, downgrade: true }, error: "x", code: "image-key-changed" };
    const el = Sec4Approvals({ sheet, onApprove }) as ReactElement;
    const html = renderToStaticMarkup(el);
    expect(html).toContain("Downgrade");
    expect(html).toContain("Accept key change");
    expect(html).toMatch(/id="approve-downgrade"[^>]*checked/);
    const tree = walk(el);
    (find(tree, (p) => p.id === "approve-key-change" && typeof p.onChange === "function")!.props as { onChange: (v: boolean) => void }).onChange(true);
    (find(tree, (p) => p.id === "approve-downgrade" && typeof p.onChange === "function")!.props as { onChange: (v: boolean) => void }).onChange(false);
    expect(onApprove.mock.calls).toEqual([[{ acceptKeyChange: true }], [{ downgrade: false }]]);
    expect(Sec4Approvals({ sheet: { status: "planning", req: { ...req, version: undefined } }, onApprove })).toBeNull();
  });

  it("SEC4 warnings carry their headline", () => {
    expect(renderToStaticMarkup(<WarningText w={{ level: "danger", code: "signature-removed", text: "not signed at all" }} />)).toContain("Signature removed");
    expect(renderToStaticMarkup(<WarningText w={{ level: "danger", code: "key-changed", text: "another key" }} />)).toContain("Signing key changed");
    expect(renderToStaticMarkup(<WarningText w={{ level: "info", text: "plain" }} />)).toBe("<span>plain</span>");
  });

  it("an older version can be planned from Updates (Go back to …)", async () => {
    const { api } = setup();
    const m = await model(api, LOCAL);
    const s = m.installed.status === "ready" ? m.installed.data.find((x) => x.id === "postgres")! : undefined!;
    const entry = m.catalog.status === "ready" ? m.catalog.data.entries.find((e) => e.id === "postgres") : undefined;
    const plan = vi.fn();
    const html = renderToStaticMarkup(<UpdatesPanel s={s} entry={entry} m={m} a={actions({ plan })} />);
    expect(html).toContain("Go back to 16.4…");
  });
});

describe("Update manager", () => {
  it("plans current -> new with the image and the signature, and signs only that plan", async () => {
    const { api } = setup();
    const url = (await api.pickManagerRelease())!;
    const p = await api.managerPlan(HOME, url);
    expect(p.plan).toMatchObject({ fromVersion: "0.1.0", toVersion: "0.2.0", downgrade: false, signedAs: "SuperiorSoft manager release 0.2.0" });
    await expect(api.managerUpdate(HOME, url, "0".repeat(64))).rejects.toThrow(/^plan-changed:/);
    await api.managerUpdate(HOME, url, p.planSha256);
    expect((await api.targets()).find((t) => t.id === HOME)!.server!.managerVersion).toBe("0.2.0");
    expect((await api.audit(HOME, "target")).entries[0]).toMatchObject({ op: "manager.update", outcome: "accepted" });
    await expect(api.managerPlan(HOME, url)).rejects.toThrow(/^up-to-date:/);
    await expect(api.managerPlan(LOCAL, url)).rejects.toThrow(/^bad_args:/);
  });

  it("an older release is refused until Downgrade; the approved plan hashes differently and says so", async () => {
    const { api } = setup({ managerRelease: { version: "0.0.9" } });
    const url = (await api.pickManagerRelease())!;
    await expect(api.managerPlan(HOME, url)).rejects.toThrow(/^downgrade:/);
    const p = await api.managerPlan(HOME, url, true);
    expect(p.plan.downgrade).toBe(true);
    expect(p.plan.warnings[0]).toMatchObject({ code: "downgrade", level: "warn" });
  });

  it("the plan view shows from -> to, the digest-pinned image, who signed it and the hash", async () => {
    const { api } = setup();
    const p = await api.managerPlan(HOME, (await api.pickManagerRelease())!);
    const html = renderToStaticMarkup(<ManagerPlanView planned={p} />);
    for (const s of ["0.1.0", "0.2.0", "ghcr.io/superiorsoft-llc/bos-cloud-manager", "SuperiorSoft manager release 0.2.0", "release key it pins", `plan ${p.planSha256.slice(0, 12)}`]) expect(html).toContain(s);
  });

  it("the dialog body: Choose release, the Downgrade box (firing it), and the plan", async () => {
    const { api } = setup();
    const p = await api.managerPlan(HOME, (await api.pickManagerRelease())!);
    const onChoose = vi.fn();
    const onDowngrade = vi.fn();
    const base = { release: null, planned: null, busy: null, error: null, askDowngrade: false, downgrade: false, onChoose, onDowngrade, onDismissError: noop } as const;
    const first = ManagerUpdateBody(base) as ReactElement;
    expect(renderToStaticMarkup(first)).toContain("Choose release…");
    (find(walk(first), (p) => typeof p.onClick === "function")!.props as { onClick: () => void }).onClick();
    expect(onChoose).toHaveBeenCalledOnce();
    const asking = ManagerUpdateBody({ ...base, release: "file:///C:/r/service.json", error: "this release is older", askDowngrade: true }) as ReactElement;
    const html = renderToStaticMarkup(asking);
    expect(html).toContain("Downgrade");
    expect(html).not.toContain('role="alert"');
    (find(walk(asking), (p) => p.id === "manager-downgrade")!.props as { onChange: (e: { target: { checked: boolean } }) => void }).onChange({ target: { checked: true } });
    expect(onDowngrade).toHaveBeenCalledWith(true);
    expect(renderToStaticMarkup(ManagerUpdateBody({ ...base, release: "file:///C:/r/service.json", planned: p }) as ReactElement)).toContain("0.2.0");
  });

  it("is offered to an admin of an online, paired server only", async () => {
    const ts = await setup().api.targets();
    const home = ts.find((t) => t.id === HOME)!;
    expect(managerUpdateBlocker(home)).toBeNull();
    expect(managerUpdateBlocker(ts.find((t) => t.id === LAB)!)).toMatch(/cannot be reached/);
    expect(managerUpdateBlocker({ ...home, server: { ...home.server!, role: "member" } })).toMatch(/Only an admin/);
  });
});

describe("Remove server", () => {
  const svc = (id: string, usedBy: string[] = []) => ({ id, name: id, version: "1", usedBy }) as unknown as InstalledService;

  it("removes the users of a service before it", () => {
    expect(removalOrder([svc("postgres", ["starbase"]), svc("caddy"), svc("starbase")]).map((s) => s.id)).toEqual(["caddy", "starbase", "postgres"]);
  });

  it("keep (default) or remove its services and data; an offline server can only be forgotten", () => {
    const onChoice = vi.fn();
    const base = { label: "home-server", reachable: true, services: [svc("caddy"), svc("postgres")], choice: "keep" as const, onChoice, step: null, error: null, onDismissError: noop };
    const keep = RemoveServerBody(base) as ReactElement;
    expect(renderToStaticMarkup(keep)).toMatch(/id="remove-keep"[^>]*checked/);
    (find(walk(keep), (p) => p.id === "remove-remove")!.props as { onChange: () => void }).onChange();
    expect(onChoice).toHaveBeenCalledWith("remove");
    const remove = renderToStaticMarkup(RemoveServerBody({ ...base, choice: "remove" }) as ReactElement);
    expect(remove).toContain("Services to remove");
    expect(remove).toContain("and its data");
    const offline = renderToStaticMarkup(RemoveServerBody({ ...base, reachable: false, choice: "remove" }) as ReactElement);
    expect(offline).toMatch(/id="remove-remove"[^>]*disabled/);
    expect(offline).toContain("cannot be reached");
    expect(offline).not.toContain("Services to remove");
  });

  it("the server is forgotten (its services stay unless removed first), and the targets no longer list it", async () => {
    const { api } = setup();
    await expect(api.serverRemove(LOCAL)).rejects.toThrow(/^bad_args:/);
    await api.serverRemove(LAB);
    expect((await api.targets()).some((t) => t.id === LAB)).toBe(false);
    const m = reduce(await model(api, HOME), { type: "targets", load: { status: "ready", data: await api.targets() } });
    expect(m.target).toBe(HOME);
  });
});

describe("the server page buttons (desktop, phone, offline) and the dialog state", () => {
  it("a server shows Update manager and Remove server; This PC shows neither", async () => {
    const { api } = setup();
    for (const View of [Shell, ShellPhone]) {
      const home = renderToStaticMarkup(<View m={await model(api, HOME)} a={actions()} api={api} />);
      expect(home).toContain("Update manager…");
      expect(home).toContain("Remove server…");
      const local = renderToStaticMarkup(<View m={await model(api, LOCAL)} a={actions()} api={api} />);
      expect(local).not.toContain("Update manager…");
      expect(local).not.toContain("Remove server…");
    }
  });

  it("an offline server offers Remove server only", async () => {
    const { api } = setup();
    const html = renderToStaticMarkup(<Shell m={await model(api, LAB)} a={actions()} api={api} />);
    expect(html).toContain("Remove server…");
    expect(html).not.toContain("Update manager…");
  });

  it("the buttons open their dialog", async () => {
    const open = vi.fn();
    const t = (await setup().api.targets()).find((x) => x.id === HOME)!;
    const tree = walk(ServerActions({ t, a: actions({ "serverDialog.open": open }) }) as ReactElement);
    const buttons = tree.filter((e) => typeof (e.props as { onClick?: unknown }).onClick === "function");
    expect(buttons.map(textOf)).toEqual([" Update manager…", " Remove server…"]);
    buttons.forEach((b) => (b.props as { onClick: () => void }).onClick());
    expect(open.mock.calls).toEqual([["manager-update"], ["remove-server"]]);
  });

  it("only a server opens them; choosing another target closes them; closed dialogs draw nothing", async () => {
    const { api } = setup();
    const local = await model(api, LOCAL);
    expect(reduce(local, { type: "server-dialog", open: "remove-server" }).serverDialog).toBeNull();
    const home = reduce(await model(api, HOME), { type: "server-dialog", open: "manager-update" });
    expect(home.serverDialog).toBe("manager-update");
    expect(reduce(home, { type: "select-target", id: LOCAL }).serverDialog).toBeNull();
    expect(reduce(home, { type: "server-dialog", open: null }).serverDialog).toBeNull();
    expect(renderToStaticMarkup(<ManagerUpdateDialog m={local} a={actions()} api={api} />)).toBe("");
    expect(renderToStaticMarkup(<RemoveServerDialog m={local} a={actions()} api={api} />)).toBe("");
    // Open: a portal, so no static markup, but no throw.
    expect(() => renderToStaticMarkup(<ManagerUpdateDialog m={home} a={actions()} api={api} />)).not.toThrow();
    expect(() => renderToStaticMarkup(<RemoveServerDialog m={{ ...home, serverDialog: "remove-server" }} a={actions()} api={api} />)).not.toThrow();
  });

  it("the sheet error keeps the engine's code", () => {
    const m = reduce(reduce(initial, { type: "sheet-planning", req: { op: "update", target: LOCAL, service: "postgres" } }), { type: "sheet-error", error: "older", code: "downgrade" });
    expect(m.sheet).toMatchObject({ status: "error", code: "downgrade" });
    const ready = reduce(m, { type: "sheet-ready", planned: {} as PlannedOp });
    expect(ready.sheet?.status).toBe("ready");
  });
});
