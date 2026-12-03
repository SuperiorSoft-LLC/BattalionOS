// SPDX-License-Identifier: Apache-2.0
// What the Services app asks of BattalionOS. Every call is an `os_services_*` frame call (CLOUD-MANAGER.md 1.2 / 8.1): the OS
// checks that this app holds `services.manage` and is signed by BattalionOS, then routes the call to the embedded engine
// (This PC) or, later, the tunnel pool (a server). The engine is not merged yet (slice A7): in a plain browser, and until
// the OS serves these calls, the page runs on the mock engine (src/mock/engine.ts), which answers the very same calls over
// the same Transport. Swapping is choosing the transport; nothing above this file changes.
import { connect, frameTransport, type Transport } from "@battalionos/app-api";
import type { Backup, Catalog, InstalledService, LogLine, OpDone, PlannedOp, PlanRequest, Progress, Target } from "./types";

/** The `os_services_*` names, one place. The engine command each maps to is in the comment (section 3.1). */
export const CMD = {
  targets: "os_services_targets", //              targets.json + reachability (desktop side)
  list: "os_services_list", //                    services.list
  catalog: "os_services_catalog", //              catalog.list
  catalogAdd: "os_services_catalog_add", //       settings: add a catalog source (`file:` url)
  logs: "os_services_logs", //                    logs {since, tail}
  backups: "os_services_backups", //              backup list of one service (engine: battalion_services::backup_list)
  backupRun: "os_services_backup_run", //         backup.run (session level: destroys nothing; engine: backup_run)
  plan: "os_services_plan", //                    plan (dry run of a write)
  apply: "os_services_apply", //                  install / update / rollback / remove / configure / backup.restore (engine: backup_restore)
  restart: "os_services_restart", //              restart (session level)
  start: "os_services_start",
  stop: "os_services_stop",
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
  /** "Add catalog file…": the OS file picker, then the file becomes a `file:` source. A cancelled picker answers null. */
  addCatalogFile(): Promise<string | null>;
  logs(target: string, service: string, tail: number): Promise<LogLine[]>;
  backups(target: string, service: string): Promise<Backup[]>;
  backupNow(target: string, service: string): Promise<void>;
  plan(req: PlanRequest): Promise<PlannedOp>;
  /** The person allowed the plan sheet: the engine re-plans and runs only when the hash still matches (`plan-changed`). */
  apply(req: PlanRequest, planSha256: string): Promise<{ rid: string }>;
  restart(target: string, service: string): Promise<void>;
  start(target: string, service: string): Promise<void>;
  stop(target: string, service: string): Promise<void>;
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
    addCatalogFile: async () => {
      const path = await pickFile("Add a services catalog (catalog.json)");
      if (!path) return null;
      await call(CMD.catalogAdd, { url: fileUrl(path) });
      return path;
    },
    logs: (target, service, tail) => call(CMD.logs, { target, service, tail }),
    backups: (target, service) => call(CMD.backups, { target, service }),
    backupNow: async (target, service) => void (await call(CMD.backupRun, { target, service })),
    plan: (req) => call(CMD.plan, { ...req }),
    apply: (req, planSha256) => call(CMD.apply, { ...req, planSha256 }),
    restart: async (target, service) => void (await call(CMD.restart, { target, service })),
    start: async (target, service) => void (await call(CMD.start, { target, service })),
    stop: async (target, service) => void (await call(CMD.stop, { target, service })),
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
