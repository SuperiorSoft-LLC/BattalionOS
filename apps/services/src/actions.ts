// SPDX-License-Identifier: Apache-2.0
// What agents may ask of Services (CLOUD-MANAGER.md 8.2): the handlers of the app.json `actions`, run by the page through
// `bos.onAction` (CAL-AGENT-1). The OS asks the person to Allow a `write` action BEFORE it hands the call to this page, so a
// handler below runs only after an Allow. A write still goes plan -> apply with the plan's hash, so what runs is exactly the
// plan returned to the agent; a refused plan never applies. Agents never see a credential: `services_resolve` answers a url.
// CM-A7b: install, update, rollback and remove name `services_plan_preview` (app.json `preview`): the OS asks it first, with
// the same arguments and `call.previewOf` = the write, and shows the plan it answers on the Allow prompt.
import type { PlanPreview } from "@battalionos/app-api";
import type { ServicesApi } from "./api";
import type { OpDone, PlanOp, PlanRequest, Target } from "./types";

/** The most log lines one `services_logs` call returns. */
export const MAX_LOG_LINES = 500;
const DEFAULT_LOG_LINES = 100;

type Args = Record<string, unknown>;
const obj = (a: unknown): Args => (a && typeof a === "object" && !Array.isArray(a) ? (a as Args) : {});
const str = (a: Args, k: string, required = true): string | undefined => {
  const v = a[k];
  if (v === undefined || v === null) {
    if (required) throw new Error(`${k} is required`);
    return undefined;
  }
  if (typeof v !== "string" || !v) throw new Error(`${k} must be a non-empty string`);
  return v;
};

/** The target an agent named, else the first reachable one. */
async function targetOf(api: ServicesApi, a: Args): Promise<string> {
  const named = str(a, "target", false);
  if (named) return named;
  const first = (await api.targets()).find((t: Target) => t.reachable && !t.comingSoon);
  if (!first) throw new Error("no target can be reached right now");
  return first.id;
}

async function request(api: ServicesApi, op: PlanOp, a: Args): Promise<PlanRequest> {
  const req: PlanRequest = { op, target: await targetOf(api, a), service: str(a, "service")! };
  const version = str(a, "version", false);
  if (version) req.version = version;
  if (op === "remove" && a.deleteData !== undefined) {
    if (typeof a.deleteData !== "boolean") throw new Error("deleteData must be true or false");
    req.deleteData = a.deleteData;
  }
  return req;
}

/** Plan, apply with the plan's hash, wait for the engine's end event; answers the plan and the outcome. */
async function write(api: ServicesApi, op: PlanOp, a: Args) {
  const req = await request(api, op, a);
  const planned = await api.plan(req);
  if (planned.plan.refused) throw new Error(`refused: ${planned.plan.refused}`);
  let finish!: (d: OpDone) => void;
  const ended = new Promise<OpDone>((r) => (finish = r));
  const off = api.onDone((d) => void (d.target === req.target && d.service === req.service && finish(d)));
  try {
    await api.apply(req, planned.planSha256);
    const done = await ended;
    if (!done.ok) throw new Error(`${op} failed: ${done.error ?? "unknown"}${done.rolledBack ? " (rolled back)" : ""}`);
    return { plan: planned.plan, result: { ok: true, rolledBack: Boolean(done.rolledBack) } };
  } finally {
    off();
  }
}

type Handler = (args: unknown, call: { previewOf?: string }) => Promise<unknown>;

/** The write actions that have a plan, and the op each plans. */
export const PREVIEW_OPS: Record<string, PlanOp> = { services_install: "install", services_update: "update", services_rollback: "rollback", services_remove: "remove" };

/** The plan of the write `previewOf` with `args`, as the OS Allow prompt draws it (`PlanPreview`). Changes nothing. */
async function preview(api: ServicesApi, previewOf: string | undefined, a: Args): Promise<PlanPreview> {
  const op = previewOf ? PREVIEW_OPS[previewOf] : undefined;
  if (!op) throw new Error(`there is no plan for '${previewOf ?? ""}'`);
  const { plan } = await api.plan(await request(api, op, a));
  const versions = plan.fromVersion && plan.toVersion ? ` ${plan.fromVersion} → ${plan.toVersion}` : plan.toVersion ? ` ${plan.toVersion}` : "";
  const out: PlanPreview = {
    summary: `${op[0]!.toUpperCase()}${op.slice(1)} ${plan.serviceName}${versions} on ${plan.target}`,
    changes: plan.changes.map((c) => ({ text: c.text, kind: c.kind, ...(c.detail ? { detail: c.detail } : {}), ...(c.destructive ? { destructive: true } : {}) })),
    warnings: plan.warnings.map((w) => ({ level: w.level, text: w.text })),
    images: plan.images.map((i) => ({ ref: i.ref, ...(i.digest ? { digest: i.digest } : {}), ...(i.signedBy ? { signedBy: i.signedBy } : {}) })),
    memory: plan.memory,
  };
  if (plan.refused) out.refused = plan.refused;
  return out;
}

export function serviceActions(api: ServicesApi) {
  const handlers = {
    services_targets: () => api.targets(),
    services_list: async (x) => api.list(await targetOf(api, obj(x))),
    services_status: async (x) => {
      const a = obj(x);
      const id = str(a, "service")!;
      const s = (await api.list(await targetOf(api, a))).find((v) => v.id === id);
      if (!s) throw new Error(`${id} is not installed`);
      return { id: s.id, name: s.name, version: s.version, state: s.state, health: s.health, url: s.url ?? null, reason: s.reason ?? null, available: s.available ?? null };
    },
    services_catalog: async (x) => api.catalog(await targetOf(api, obj(x))),
    services_logs: async (x) => {
      const a = obj(x);
      const n = a.tail === undefined ? DEFAULT_LOG_LINES : Number(a.tail);
      if (!Number.isInteger(n) || n < 1) throw new Error("tail must be a whole number of 1 or more");
      return api.logs(await targetOf(api, a), str(a, "service")!, Math.min(n, MAX_LOG_LINES));
    },
    services_plan: async (x) => {
      const a = obj(x);
      const op = str(a, "op")! as PlanOp;
      if (!["install", "update", "remove", "rollback"].includes(op)) throw new Error("op is install, update, remove or rollback");
      return (await api.plan(await request(api, op, a))).plan;
    },
    services_plan_preview: (x, call) => preview(api, call?.previewOf, obj(x)),
    services_install: (x) => write(api, "install", obj(x)),
    services_update: (x) => write(api, "update", obj(x)),
    services_rollback: (x) => write(api, "rollback", obj(x)),
    services_remove: (x) => write(api, "remove", obj(x)),
    services_restart: async (x) => {
      const a = obj(x);
      await api.restart(await targetOf(api, a), str(a, "service")!);
      return { ok: true };
    },
    // Never credentials: the url and the target, nothing from the service's settings.
    services_resolve: async (x) => {
      const name = str(obj(x), "name")!.toLowerCase();
      for (const t of await api.targets()) {
        if (!t.reachable || t.comingSoon) continue;
        const s = (await api.list(t.id)).find((v) => v.id === name || v.name.toLowerCase() === name);
        if (s) return { url: s.url ?? null, target: t.id };
      }
      throw new Error(`${name} is not installed on any target`);
    },
  } satisfies Record<string, Handler>;
  return handlers;
}
