// SPDX-License-Identifier: Apache-2.0
// What the Services app asks of BattalionOS. Every call is an `os_services_*` frame call (CLOUD-MANAGER.md 1.2 / 8.1): the OS
// checks that this app holds `services.manage` and is signed by BattalionOS, then routes the call to the embedded engine
// (This PC) or, later, the tunnel pool (a server). The engine is not merged yet (slice A7): in a plain browser, and until
// the OS serves these calls, the page runs on the mock engine (src/mock/engine.ts), which answers the very same calls over
// the same Transport. Swapping is choosing the transport; nothing above this file changes.
import { connect, frameTransport, type Transport } from "@battalionos/app-api";
import type {
  AdoptableContainer,
  AuditLog,
  AuditSide,
  Backup,
  Catalog,
  CatalogProbe,
  DeviceSet,
  InstalledService,
  KnownDevice,
  LogLine,
  OpDone,
  PlannedManager,
  PlannedOp,
  PlanRequest,
  Progress,
  ServerAddress,
  ServerAdded,
  ServerCheck,
  ServerProbe,
  Target,
} from "./types";

/** The `os_services_*` names, one place. The engine command each maps to is in the comment (section 3.1). */
export const CMD = {
  targets: "os_services_targets", //              targets.json + reachability (desktop side)
  list: "os_services_list", //                    services.list
  catalog: "os_services_catalog", //              catalog.list
  catalogAdd: "os_services_catalog_add", //       settings: add a catalog source (`https:` or `file:` url); refuses unless it verifies
  catalogProbe: "os_services_catalog_probe", //   read a catalog source and answer who signed it (saves nothing)
  catalogTrust: "os_services_catalog_trust", //   trust a signer's key, after the person compared its fingerprint
  logs: "os_services_logs", //                    logs {since, tail}
  backups: "os_services_backups", //              backup list of one service (engine: battalion_services::backup_list)
  backupRun: "os_services_backup_run", //         backup.run (session level: destroys nothing; engine: backup_run)
  plan: "os_services_plan", //                    plan (dry run of a write)
  apply: "os_services_apply", //                  install / update / rollback / remove / configure / backup.restore (engine: backup_restore)
  restart: "os_services_restart", //              restart (session level)
  start: "os_services_start",
  stop: "os_services_stop",
  serverProbe: "os_services_server_probe", //     SSH first connect: the host key to confirm (section 5.3)
  serverTrust: "os_services_server_trust", //     pin the host key, log in, run the check
  serverInstall: "os_services_server_install", // install the manager with this device as pinned admin (4.2 A)
  serverPair: "os_services_server_pair", //       pair with the manager's one-time code (4.2 B)
  adoptable: "os_services_adoptable", //          adoptable.list (read-only)
  audit: "os_services_audit", //                  the target's audit.jsonl, or this device's own
  devices: "os_services_devices", //              devices.json of a server
  devicesKnown: "os_services_devices_known", //   devices this PC knows (PCREPO pairing), offered for devices.add
  dockerStart: "os_services_docker_start", //     This PC: start Docker Desktop (CM-A7)
  serverRemove: "os_services_server_remove", //   forget a server here (entry, connection, host key); what runs there stays (CM-UI4)
  managerPlan: "os_services_manager_plan", //     plan a manager update from a picked release file (current -> new, hash)
  managerUpdate: "os_services_manager_update", // manager.update, signed over that plan's hash
} as const;

export const EVENT = {
  progress: "os_services_progress",
  done: "os_services_done",
  changed: "os_services_changed",
} as const;

export interface ServicesApi {
  targets(): Promise<Target[]>;
  list(target: string): Promise<InstalledService[]>;
  catalog(target: string): Promise<Catalog>;
  /** "Add catalog" from a file: the OS file picker, answered as a `file:` url. A cancelled picker answers null. */
  pickCatalogFile(): Promise<string | null>;
  /** Read a catalog url or file and answer who signed it. Nothing is saved. */
  catalogProbe(url: string): Promise<CatalogProbe>;
  /** The person compared the fingerprint and trusts this signer (a key the catalog named and that verified it). */
  catalogTrust(key: { keyId: string; publicKey: string; label: string }): Promise<void>;
  /** Add the source. The engine checks it again; an unsigned local file needs `allowUnsigned` (the person saw the warning). */
  catalogAdd(url: string, allowUnsigned?: boolean): Promise<void>;
  logs(target: string, service: string, tail: number): Promise<LogLine[]>;
  backups(target: string, service: string): Promise<Backup[]>;
  backupNow(target: string, service: string): Promise<void>;
  plan(req: PlanRequest): Promise<PlannedOp>;
  /** The person allowed the plan sheet: the engine re-plans and runs only when the hash still matches (`plan-changed`). */
  apply(req: PlanRequest, planSha256: string): Promise<{ rid: string }>;
  restart(target: string, service: string): Promise<void>;
  start(target: string, service: string): Promise<void>;
  stop(target: string, service: string): Promise<void>;
  /** "Add server", step 1: connect and answer the host key. Nothing is trusted yet. */
  serverProbe(address: ServerAddress): Promise<ServerProbe>;
  /** Step 2: the person confirmed this fingerprint: pin it, log in, check the server. */
  serverTrust(probeId: string, fingerprint: string): Promise<ServerCheck>;
  /** Step 3a: install the manager with this device pinned as its first admin. */
  serverInstall(probeId: string, name: string): Promise<ServerAdded>;
  /** Step 3b: a manager already runs: pair with the code from its log. */
  serverPair(probeId: string, name: string, code: string): Promise<ServerAdded>;
  adoptable(target: string): Promise<AdoptableContainer[]>;
  audit(target: string, side: AuditSide): Promise<AuditLog>;
  devices(target: string): Promise<DeviceSet>;
  devicesKnown(): Promise<KnownDevice[]>;
  /** This PC: "Start Docker Desktop". The OS starts it; `os_services_changed` follows once it answers. */
  dockerStart(): Promise<{ started: boolean; running: boolean }>;
  /** "Remove server": this PC forgets it (its services keep running there unless they were removed first). */
  serverRemove(target: string): Promise<void>;
  /** "Update manager": the OS picker for a manager release `service.json` (its `.minisig` beside it); null when cancelled. */
  pickManagerRelease(): Promise<string | null>;
  /** What updating the manager of `target` with `release` does. `downgrade`: the person approved an older release. */
  managerPlan(target: string, release: string, downgrade?: boolean): Promise<PlannedManager>;
  /** The person allowed that plan: the OS re-plans and signs only when the hash still matches (`plan-changed`). */
  managerUpdate(target: string, release: string, planSha256: string, downgrade?: boolean): Promise<void>;
  onProgress(cb: (p: Progress) => void): () => void;
  onDone(cb: (d: OpDone) => void): () => void;
  /** Something changed on a target (this page, an agent, a health event): read its list again. */
  onChanged(cb: (target: string) => void): () => void;
}

export const errText = (e: unknown): string => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));

/** The Services api over `t`; files picked with `pickFile` (the OS picker, `files.user`). */
export function servicesOver(t: Transport, pickFile: (title: string) => Promise<string | null>): ServicesApi {
  const call = <T,>(cmd: string, args: Record<string, unknown> = {}) => t.send(cmd, args) as Promise<T>;
  const on = (event: string, cb: (m: Record<string, unknown>) => void) => t.listen((m) => void (m.event === event && cb(m)));
  const strip = (m: Record<string, unknown>) => {
    const { bos: _b, event: _e, ...rest } = m;
    return rest;
  };
  return {
    targets: () => call(CMD.targets),
    list: (target) => call(CMD.list, { target }),
    catalog: (target) => call(CMD.catalog, { target }),
    pickCatalogFile: async () => {
      const path = await pickFile("Add a services catalog (catalog.json)");
      return path ? fileUrl(path) : null;
    },
    catalogProbe: (url) => call(CMD.catalogProbe, { url }),
    catalogTrust: async (key) => void (await call(CMD.catalogTrust, { ...key })),
    catalogAdd: async (url, allowUnsigned = false) => void (await call(CMD.catalogAdd, allowUnsigned ? { url, allowUnsigned } : { url })),
    logs: (target, service, tail) => call(CMD.logs, { target, service, tail }),
    backups: (target, service) => call(CMD.backups, { target, service }),
    backupNow: async (target, service) => void (await call(CMD.backupRun, { target, service })),
    plan: (req) => call(CMD.plan, { ...req }),
    apply: (req, planSha256) => call(CMD.apply, { ...req, planSha256 }),
    restart: async (target, service) => void (await call(CMD.restart, { target, service })),
    start: async (target, service) => void (await call(CMD.start, { target, service })),
    stop: async (target, service) => void (await call(CMD.stop, { target, service })),
    serverProbe: (address) => call(CMD.serverProbe, { ...address }),
    serverTrust: (probeId, fingerprint) => call(CMD.serverTrust, { probeId, fingerprint }),
    serverInstall: (probeId, name) => call(CMD.serverInstall, { probeId, name }),
    serverPair: (probeId, name, code) => call(CMD.serverPair, { probeId, name, code }),
    adoptable: (target) => call(CMD.adoptable, { target }),
    audit: (target, side) => call(CMD.audit, { target, side }),
    devices: (target) => call(CMD.devices, { target }),
    devicesKnown: () => call(CMD.devicesKnown),
    dockerStart: () => call(CMD.dockerStart),
    serverRemove: async (target) => void (await call(CMD.serverRemove, { target })),
    pickManagerRelease: async () => {
      const path = await pickFile("Choose a manager release (service.json)");
      return path ? fileUrl(path) : null;
    },
    managerPlan: (target, release, downgrade = false) => call(CMD.managerPlan, downgrade ? { target, release, downgrade } : { target, release }),
    managerUpdate: async (target, release, planSha256, downgrade = false) =>
      void (await call(CMD.managerUpdate, downgrade ? { target, release, planSha256, downgrade } : { target, release, planSha256 })),
    onProgress: (cb) => on(EVENT.progress, (m) => cb(strip(m) as unknown as Progress)),
    onDone: (cb) => on(EVENT.done, (m) => cb(strip(m) as unknown as OpDone)),
    onChanged: (cb) => on(EVENT.changed, (m) => cb(String(m.target ?? ""))),
  };
}

/** A picked Windows or POSIX path as a `file:` url (the catalog source form, section 7.5). */
export function fileUrl(path: string): string {
  const p = path.replace(/\\/g, "/");
  return /^[A-Za-z]:\//.test(p) ? `file:///${encodeURI(p)}` : `file://${encodeURI(p)}`;
}

/** The Services api of this page under the OS (an OS frame), else null. Applies can take minutes: no time limit. */
export function osServices(): ServicesApi | null {
  const w = globalThis as unknown as { window?: Window & typeof globalThis };
  if (!w.window || w.window.parent === w.window) return null;
  const bos = connect({ backend: "os" });
  return servicesOver(frameTransport(w.window.parent, w.window, { idPrefix: "services" }), (title) => bos.pickFile(title));
}
