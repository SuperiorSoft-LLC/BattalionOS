// SPDX-License-Identifier: Apache-2.0
// The one owner of the Services app's state: targets, the selected target's installed list and catalog, what is running,
// the last outcome per service, where the person is (tab, service page), the plan sheet and the "Add server" flow. Views read it through the
// selectors below and change it only through `reduce`. Pure: no I/O, so every rule here is unit tested.
import { KEY_WARNINGS, type Catalog, type CatalogEntry, type InstalledService, type OpDone, type PlannedOp, type PlanRequest, type Progress, type ServerAdded, type ServerAddress, type ServerCheck, type ServerProbe, type Target } from "./types";

export type Load<T> = { status: "loading" } | { status: "ready"; data: T } | { status: "error"; error: string };
export type MainTab = "installed" | "catalog" | "adopt" | "activity" | "devices";

/**
 * "Add server" (CLOUD-MANAGER.md 5.3 / 4.2): address -> the host key to confirm (nothing is trusted before) -> the check,
 * then install the manager pinned to this device, or pair with the code from its log -> done (the pinned admin shown).
 */
export type AddServerStep = "address" | "hostkey" | "check" | "done";
export interface AddServer {
  step: AddServerStep;
  address: ServerAddress;
  /** The name the target gets; empty = the host's first label. */
  name: string;
  /** The manager's one-time pairing code, when one already runs there. */
  code: string;
  probe?: ServerProbe;
  check?: ServerCheck;
  added?: ServerAdded;
  /** A call is running (the buttons wait). */
  busy: boolean;
  error?: string;
}

export const NEW_SERVER: AddServer = { step: "address", address: { host: "", port: 22, user: "root" }, name: "", code: "", busy: false };
export type ServiceTab = "overview" | "logs" | "updates" | "backups" | "settings";

export type Sheet =
  | { status: "planning"; req: PlanRequest }
  | { status: "ready"; req: PlanRequest; planned: PlannedOp }
  | { status: "applying"; req: PlanRequest; planned: PlannedOp }
  | { status: "error"; req: PlanRequest; error: string; planned?: PlannedOp; code?: string };

/** CM-UI4: the server page's own dialogs ("Update manager", "Remove server"); their steps live in the dialog. */
export type ServerDialog = "manager-update" | "remove-server";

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
  /** Bumped when the selected target changed (engine event or one of this page's writes): panels read again. */
  rev: number;
  addServer: AddServer | null;
  /** The "Add catalog" dialog is open (its own steps live in the dialog). */
  addCatalog: boolean;
  /** The open server dialog of the selected server, if any. */
  serverDialog: ServerDialog | null;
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
  rev: 0,
  addServer: null,
  addCatalog: false,
  serverDialog: null,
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
  | { type: "sheet-error"; error: string; code?: string }
  | { type: "sheet-close" }
  | { type: "changed"; target: string }
  | { type: "add-server-open" }
  | { type: "add-server-edit"; patch: Partial<Pick<AddServer, "name" | "code">> & { address?: Partial<ServerAddress> } }
  | { type: "add-server-busy" }
  | { type: "add-server-error"; error: string }
  | { type: "add-server-probed"; probe: ServerProbe }
  | { type: "add-server-checked"; check: ServerCheck }
  | { type: "add-server-added"; added: ServerAdded }
  | { type: "add-server-back" }
  | { type: "add-server-close" }
  | { type: "add-catalog"; open: boolean }
  | { type: "server-dialog"; open: ServerDialog | null };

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
      // A tab the new target does not have (Devices on This PC) falls back to Installed.
      const tab = tabsOf(t).includes(m.tab) ? m.tab : "installed";
      return { ...m, target: a.id, tab, installed: { status: "loading" }, catalog: { status: "loading" }, running: {}, outcome: {}, service: null, serviceTab: "overview", sheet: null, serverDialog: null };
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
      return m.sheet
        ? { ...m, sheet: { status: "error", req: m.sheet.req, error: a.error, ...(a.code ? { code: a.code } : {}), ...("planned" in m.sheet && m.sheet.planned ? { planned: m.sheet.planned } : {}) } }
        : m;
    case "sheet-close":
      return { ...m, sheet: null };
    case "changed":
      return !a.target || a.target === m.target ? { ...m, rev: m.rev + 1 } : m;
    case "add-catalog":
      return { ...m, addCatalog: a.open };
    case "server-dialog":
      // Only a server has these dialogs.
      return a.open && currentTarget(m)?.kind !== "ssh" ? m : { ...m, serverDialog: a.open };
    case "add-server-open":
      return { ...m, addServer: { ...NEW_SERVER, address: { ...NEW_SERVER.address } } };
    case "add-server-edit": {
      const w = m.addServer;
      if (!w || w.busy) return m;
      const { address, ...rest } = a.patch;
      // Changing where to connect forgets the host key seen for the old address.
      if (address) return withServer(m, { ...w, ...rest, address: { ...w.address, ...address }, step: "address", probe: undefined, check: undefined, error: undefined });
      return withServer(m, { ...w, ...rest, error: undefined });
    }
    case "add-server-busy":
      return m.addServer ? withServer(m, { ...m.addServer, busy: true, error: undefined }) : m;
    case "add-server-error":
      return m.addServer ? withServer(m, { ...m.addServer, busy: false, error: a.error }) : m;
    case "add-server-probed":
      return m.addServer ? withServer(m, { ...m.addServer, busy: false, step: "hostkey", probe: a.probe, check: undefined }) : m;
    case "add-server-checked":
      return m.addServer?.probe ? withServer(m, { ...m.addServer, busy: false, step: "check", check: a.check }) : m;
    case "add-server-added":
      return m.addServer ? withServer(m, { ...m.addServer, busy: false, step: "done", added: a.added }) : m;
    case "add-server-back": {
      const w = m.addServer;
      if (!w || w.busy) return m;
      return withServer(m, w.step === "check" ? { ...w, step: "hostkey", check: undefined, error: undefined } : { ...w, step: "address", probe: undefined, check: undefined, error: undefined });
    }
    case "add-server-close":
      return m.addServer?.busy ? m : { ...m, addServer: null };
  }
}

const withServer = (m: Model, w: AddServer): Model => ({ ...m, addServer: w });

/** The tabs a target has: servers add Devices (the device set is a manager's, section 4.4). */
export function tabsOf(t: Target | undefined): MainTab[] {
  return t?.kind === "ssh" ? ["installed", "catalog", "adopt", "activity", "devices"] : ["installed", "catalog", "adopt", "activity"];
}

export const TAB_LABEL: Record<MainTab, string> = { installed: "Installed", catalog: "Catalog", adopt: "Adopt", activity: "Activity", devices: "Devices" };

/** What the "Add server" form needs before Connect is offered. */
export function addressProblem(a: ServerAddress): string | null {
  if (!a.host.trim()) return "Type the server's name or IP address.";
  if (!Number.isInteger(a.port) || a.port < 1 || a.port > 65535) return "The port is a number from 1 to 65535.";
  if (!a.user.trim()) return "Type the user to log in as.";
  return null;
}

/** PCREPO-2's pairing code: 16 symbols of Crockford base32, `XXXX-XXXX-XXXX-XXXX` (CLOUD-MANAGER.md 4.2). */
export const PAIR_CODE = /^[0-9A-HJKMNP-TV-Z]{4}(-[0-9A-HJKMNP-TV-Z]{4}){3}$/;
/** A device's short key code, typed by an admin when this PC does not know the device: `XXXX-XXXX-XXXX` (4.4). */
export const DEVICE_CODE = /^[0-9A-HJKMNP-TV-Z]{4}(-[0-9A-HJKMNP-TV-Z]{4}){2}$/;

/** A pairing code as typed, cleaned: upper case, Crockford's look-alikes mapped (O->0, I/L->1), dashes every 4. */
export function formatPairCode(raw: string, symbols = 16): string {
  const clean = raw.toUpperCase().replace(/O/g, "0").replace(/[IL]/g, "1").replace(/[^0-9A-HJKMNP-TV-Z]/g, "").slice(0, symbols);
  return clean.replace(/(.{4})(?=.)/g, "$1-");
}

/** Whether the check lets the manager be installed, and the first thing in the way. */
export function installBlocker(c: ServerCheck): string | null {
  if (!c.docker) return "Docker is not installed on that server. Install Docker Engine there, then check again.";
  if (!c.dockerAccess) return "The login user may not use Docker. Add it to the docker group, then check again.";
  if (!c.forwarding) return "TCP forwarding is off in the server's sshd_config (AllowTcpForwarding). Turn it on, then check again.";
  return null;
}

// ---- selectors ---------------------------------------------------------------------------------------------------------

export const currentTarget = (m: Model): Target | undefined => (m.targets.status === "ready" ? m.targets.data.find((t) => t.id === m.target) : undefined);
export const installedList = (m: Model): InstalledService[] => (m.installed.status === "ready" ? m.installed.data : []);
export const installedOf = (m: Model, id: string): InstalledService | undefined => installedList(m).find((s) => s.id === id);
export const catalogOf = (m: Model, id: string): CatalogEntry | undefined => (m.catalog.status === "ready" ? m.catalog.data.entries.find((e) => e.id === id) : undefined);
export const nameOf = (m: Model, id: string): string => installedOf(m, id)?.name ?? catalogOf(m, id)?.name ?? id;
export const updatesCount = (m: Model): number => installedList(m).filter((s) => s.available).length;
export const isServer = (t: Target | undefined): boolean => t?.kind === "ssh";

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
    case "adopt":
      return { text: req.mode === "manage" ? "Sign and manage" : "Sign and watch", destructive: false };
    case "release":
      return { text: "Sign and release", destructive: false };
    case "devices.add":
      return { text: "Sign and add", destructive: false };
    case "devices.remove":
      return { text: "Sign and revoke", destructive: true };
    case "devices.role":
      return { text: "Sign and change role", destructive: false };
  }
}

export const OP_TITLE: Record<PlanRequest["op"], string> = {
  install: "Install",
  update: "Update",
  rollback: "Roll back",
  remove: "Remove",
  configure: "Change settings of",
  "backup.restore": "Restore a backup of",
  adopt: "Adopt",
  release: "Release",
  "devices.add": "Add device",
  "devices.remove": "Revoke",
  "devices.role": "Change the role of",
};

/** An audit line's op in words. */
export const AUDIT_OP: Record<string, string> = {
  ...OP_TITLE,
  "devices.add": "Added device",
  "devices.remove": "Revoked",
  "devices.role": "Changed the role of",
  "devices.rotate": "Rotated the key of",
  "configure": "Changed settings of",
  "backup.restore": "Restored a backup of",
  "rollback": "Rolled back",
  "pair": "Paired",
  "recover": "Recovered the device set",
  "pairing.open": "Opened pairing",
  "settings.set": "Changed manager settings",
  "manager.update": "Updated the manager",
};

/** Semver-ish compare: "1.10.0" > "1.9.2"; "17.2" > "17.0". */
export function newer(a: string, b: string): boolean {
  const pa = a.split(/[.-]/).map((x) => Number.parseInt(x, 10) || 0);
  const pb = b.split(/[.-]/).map((x) => Number.parseInt(x, 10) || 0);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const d = (pa[i] ?? 0) - (pb[i] ?? 0);
    if (d) return d > 0;
  }
  return false;
}

/** "downgrade: This release is older…" -> "downgrade"; null when the text carries no code. */
export function codeOf(e: string): string | null {
  return /^([a-z][a-z.-]+): /.exec(e)?.[1] ?? null;
}

/**
 * CM-SEC4 on the plan sheet (CM-UI4): which explicit approvals an update shows. "Downgrade" when the engine refused the
 * plan as a downgrade, the plan says it is one, or the person already ticked it; "Accept key change" likewise for a removed
 * or replaced image signing key. Both stay shown once ticked, so they can be unticked.
 */
export function approvalsOf(s: Sheet | null): { downgrade: boolean; keyChange: boolean } {
  if (!s || s.req.op !== "update") return { downgrade: false, keyChange: false };
  const plan = "planned" in s ? s.planned?.plan : undefined;
  const code = s.status === "error" ? s.code : undefined;
  return {
    downgrade: Boolean(s.req.downgrade || code === "downgrade" || plan?.downgrade || plan?.warnings.some((w) => w.code === "downgrade")),
    keyChange: Boolean(s.req.acceptKeyChange || code === "image-key-changed" || plan?.warnings.some((w) => w.code && KEY_WARNINGS.includes(w.code))),
  };
}

/** The engine refused only for want of one of those approvals: the sheet asks for it rather than showing an error. */
export const needsApproval = (s: Sheet | null): boolean => s?.status === "error" && (s.code === "downgrade" || s.code === "image-key-changed");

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
