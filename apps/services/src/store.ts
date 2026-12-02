// SPDX-License-Identifier: Apache-2.0
// The one owner of the Services app's state: targets, the selected target's installed list and catalog, what is running,
// the last outcome per service, where the person is (tab, service page) and the plan sheet. Views read it through the
// selectors below and change it only through `reduce`. Pure: no I/O, so every rule here is unit tested.
import type { Catalog, CatalogEntry, InstalledService, OpDone, PlannedOp, PlanRequest, Progress, Target } from "./types";

export type Load<T> = { status: "loading" } | { status: "ready"; data: T } | { status: "error"; error: string };
export type MainTab = "installed" | "catalog";
export type ServiceTab = "overview" | "logs" | "updates" | "backups" | "settings";

export type Sheet =
  | { status: "planning"; req: PlanRequest }
  | { status: "ready"; req: PlanRequest; planned: PlannedOp }
  | { status: "applying"; req: PlanRequest; planned: PlannedOp }
  | { status: "error"; req: PlanRequest; error: string; planned?: PlannedOp };

export interface Model {
  targets: Load<Target[]>;
  target: string | null;
  installed: Load<InstalledService[]>;
  catalog: Load<Catalog>;
  /** What is running per service id: the latest progress (or a placeholder until the first one arrives). */
  running: Record<string, Progress>;
  /** The last outcome per service id (shown until dismissed). */
  outcome: Record<string, OpDone>;
  tab: MainTab;
  /** The open service page (an installed service id). */
  service: string | null;
  serviceTab: ServiceTab;
  sheet: Sheet | null;
}

export const initial: Model = {
  targets: { status: "loading" },
  target: null,
  installed: { status: "loading" },
  catalog: { status: "loading" },
  running: {},
  outcome: {},
  tab: "installed",
  service: null,
  serviceTab: "overview",
  sheet: null,
};

export type Action =
  | { type: "targets"; load: Load<Target[]> }
  | { type: "select-target"; id: string }
  | { type: "installed"; target: string; load: Load<InstalledService[]> }
  | { type: "catalog"; target: string; load: Load<Catalog> }
  | { type: "tab"; tab: MainTab }
  | { type: "open-service"; id: string; tab?: ServiceTab }
  | { type: "service-tab"; tab: ServiceTab }
  | { type: "close-service" }
  | { type: "started"; p: Progress }
  | { type: "progress"; p: Progress }
  | { type: "done"; d: OpDone }
  | { type: "dismiss-outcome"; id: string }
  | { type: "sheet-planning"; req: PlanRequest }
  | { type: "sheet-ready"; planned: PlannedOp }
  | { type: "sheet-applying" }
  | { type: "sheet-error"; error: string }
  | { type: "sheet-close" };

/** The first target this build can drive and reach, else the first it can drive. */
export function defaultTarget(ts: Target[]): string | null {
  return (ts.find((t) => !t.comingSoon && t.reachable) ?? ts.find((t) => !t.comingSoon))?.id ?? null;
}

export function reduce(m: Model, a: Action): Model {
  switch (a.type) {
    case "targets": {
      const keep = a.load.status === "ready" && m.target && a.load.data.some((t) => t.id === m.target && !t.comingSoon);
      return { ...m, targets: a.load, target: keep ? m.target : a.load.status === "ready" ? defaultTarget(a.load.data) : m.target };
    }
    case "select-target": {
      const t = m.targets.status === "ready" ? m.targets.data.find((x) => x.id === a.id) : undefined;
      if (!t || t.comingSoon || a.id === m.target) return m;
      return { ...m, target: a.id, installed: { status: "loading" }, catalog: { status: "loading" }, service: null, serviceTab: "overview", sheet: null };
    }
    case "installed": {
      if (a.target !== m.target) return m;
      // A reload that fails keeps the list on screen (an error is shown only when there is nothing to show).
      if (a.load.status === "error" && m.installed.status === "ready") return m;
      // The open service page closes when its service is gone (removed here, by an agent, or by another device).
      const gone = a.load.status === "ready" && m.service && !a.load.data.some((s) => s.id === m.service);
      return { ...m, installed: a.load, ...(gone ? { service: null, serviceTab: "overview" as ServiceTab } : {}) };
    }
    case "catalog":
      if (a.target !== m.target) return m;
      if (a.load.status === "error" && m.catalog.status === "ready") return m;
      return { ...m, catalog: a.load };
    case "tab":
      return { ...m, tab: a.tab, service: null };
    case "open-service":
      return { ...m, service: a.id, serviceTab: a.tab ?? "overview" };
    case "service-tab":
      return { ...m, serviceTab: a.tab };
    case "close-service":
      return { ...m, service: null, serviceTab: "overview" };
    case "started":
    case "progress": {
      if (a.p.target !== m.target) return m;
      const { [a.p.service]: _o, ...outcome } = m.outcome;
      return { ...m, running: { ...m.running, [a.p.service]: a.p }, outcome };
    }
    case "done": {
      if (a.d.target !== m.target) return m;
      const { [a.d.service]: _r, ...running } = m.running;
      return { ...m, running, outcome: { ...m.outcome, [a.d.service]: a.d } };
    }
    case "dismiss-outcome": {
      const { [a.id]: _x, ...outcome } = m.outcome;
      return { ...m, outcome };
    }
    case "sheet-planning":
      return { ...m, sheet: { status: "planning", req: a.req } };
    case "sheet-ready":
      return m.sheet ? { ...m, sheet: { status: "ready", req: m.sheet.req, planned: a.planned } } : m;
    case "sheet-applying":
      return m.sheet?.status === "ready" ? { ...m, sheet: { status: "applying", req: m.sheet.req, planned: m.sheet.planned } } : m;
    case "sheet-error":
      return m.sheet ? { ...m, sheet: { status: "error", req: m.sheet.req, error: a.error, ...("planned" in m.sheet && m.sheet.planned ? { planned: m.sheet.planned } : {}) } } : m;
    case "sheet-close":
      return { ...m, sheet: null };
  }
}

// ---- selectors ---------------------------------------------------------------------------------------------------------

export const currentTarget = (m: Model): Target | undefined => (m.targets.status === "ready" ? m.targets.data.find((t) => t.id === m.target) : undefined);
export const installedList = (m: Model): InstalledService[] => (m.installed.status === "ready" ? m.installed.data : []);
export const installedOf = (m: Model, id: string): InstalledService | undefined => installedList(m).find((s) => s.id === id);
export const catalogOf = (m: Model, id: string): CatalogEntry | undefined => (m.catalog.status === "ready" ? m.catalog.data.entries.find((e) => e.id === id) : undefined);
export const nameOf = (m: Model, id: string): string => installedOf(m, id)?.name ?? catalogOf(m, id)?.name ?? id;
export const updatesCount = (m: Model): number => installedList(m).filter((s) => s.available).length;

/** Memory the installed services use now, against the target's total. */
export function memoryUse(m: Model): { usedMb: number; totalMb: number | null } {
  return { usedMb: installedList(m).reduce((n, s) => n + s.memoryMb, 0), totalMb: currentTarget(m)?.runtime?.memoryMb ?? null };
}

export type CatalogState = { kind: "install" } | { kind: "installed"; version: string; update?: string } | { kind: "working"; text: string };
export function catalogStateOf(m: Model, id: string): CatalogState {
  const r = m.running[id];
  if (r) return { kind: "working", text: r.text };
  const s = installedOf(m, id);
  return s ? { kind: "installed", version: s.version, update: s.available } : { kind: "install" };
}

/** Which verb the sheet's Allow button says, and whether it is the destructive red. */
export function allowLabel(req: PlanRequest): { text: string; destructive: boolean } {
  switch (req.op) {
    case "install":
      return { text: "Allow and install", destructive: false };
    case "update":
      return { text: "Allow and update", destructive: false };
    case "rollback":
      return { text: "Allow and roll back", destructive: false };
    case "remove":
      return { text: req.deleteData ? "Allow and delete data" : "Allow and remove", destructive: true };
    case "configure":
      return { text: "Allow and save", destructive: false };
    case "backup.restore":
      return { text: "Allow and restore", destructive: true };
  }
}

export const OP_TITLE: Record<PlanRequest["op"], string> = {
  install: "Install",
  update: "Update",
  rollback: "Roll back",
  remove: "Remove",
  configure: "Change settings of",
  "backup.restore": "Restore a backup of",
};

/** "plan-changed: Something changed…" -> the sentence; the engine's code stays out of the person's way. */
export function refusalText(e: string): string {
  const m = /^([a-z][a-z.-]+): (.+)$/s.exec(e);
  return m ? m[2]! : e;
}

export const bytes = (n: number): string => (n >= 1e9 ? `${(n / 1e9).toFixed(1)} GB` : n >= 1e6 ? `${Math.round(n / 1e6)} MB` : `${Math.max(1, Math.round(n / 1e3))} KB`);
export const megabytes = (n: number): string => (n >= 1024 ? `${(n / 1024).toFixed(1)} GB` : `${n} MB`);

export function since(iso: string | undefined, now: Date = new Date()): string {
  if (!iso) return "";
  const s = Math.max(0, Math.round((now.getTime() - new Date(iso).getTime()) / 1000));
  if (s < 60) return "just now";
  const min = Math.round(s / 60);
  if (min < 60) return `${min} min ago`;
  const h = Math.round(min / 60);
  if (h < 48) return `${h} h ago`;
  return `${Math.round(h / 24)} days ago`;
}
