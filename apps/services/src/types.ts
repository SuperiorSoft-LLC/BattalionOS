// SPDX-License-Identifier: Apache-2.0
// What the Services engine answers, as this page reads it. The shapes follow CLOUD-MANAGER.md section 3.1 (engine commands)
// and 2.2 (manifest fields). Until the engine lands (slice A7) the mock in src/mock/ answers with the same shapes; the real
// `os_services_*` answers replace it without a change here.

export type TargetKind = "local" | "ssh" | "droplet";

export interface RuntimeInfo {
  /** "Docker Desktop" on This PC, "Docker Engine" on a server. */
  engine: string;
  version: string;
  os: string;
  arch: string;
  memoryMb: number;
}

export interface Target {
  id: string;
  label: string;
  kind: TargetKind;
  /** The engine can reach Docker (This PC) or the manager (a server). */
  reachable: boolean;
  /** Why it cannot be reached, one fixed sentence (for example "Docker Desktop is not running."). */
  reason?: string;
  runtime?: RuntimeInfo;
  /** A target kind this build cannot drive yet (servers: phase B). Listed, never selectable. */
  comingSoon?: boolean;
}

export type ServiceState = "running" | "stopped" | "starting" | "updating" | "failed";
export type Health = "healthy" | "unhealthy" | "starting" | "none";

export interface ImageRef {
  ref: string;
  digest: string;
  /** Who signed the digest (cosign key owner); null = not signed by its publisher. */
  signedBy: string | null;
}

export interface Setting {
  key: string;
  label: string;
  value: string;
  /** `ask` secrets are typed by the person and never sent back: `value` is "" and `set` tells whether one is stored. */
  secret?: boolean;
  set?: boolean;
  hint?: string;
}

export interface InstalledService {
  id: string;
  name: string;
  publisher?: string;
  version: string;
  state: ServiceState;
  health: Health;
  /** One fixed sentence when `state` is failed. */
  reason?: string;
  url?: string;
  memoryMb: number;
  memoryLimitMb?: number;
  /** Ids of the installed services that depend on this one. */
  usedBy: string[];
  /** Ids of the services this one depends on. */
  depends: string[];
  image: ImageRef;
  /** A newer catalog version, when there is one. */
  available?: string;
  /** The kept previous version: manual rollback is offered while it exists. */
  previous?: string;
  startedAt?: string;
  settings: Setting[];
}

export interface CatalogVersion {
  version: string;
  image: ImageRef;
  memoryMinMb: number;
  summary?: string;
}

export interface CatalogEntry {
  id: string;
  name: string;
  publisher: string;
  summary: string;
  license?: string;
  homepage?: string;
  depends: string[];
  /** Newest first. */
  versions: CatalogVersion[];
}

export interface CatalogSource {
  url: string;
  ok: boolean;
  fromCache?: boolean;
  error?: string;
}

export interface Catalog {
  sources: CatalogSource[];
  entries: CatalogEntry[];
  /** Entries skipped with the reason (the Armory's lenient-catalog rule). */
  rejected: { id: string; reason: string }[];
}

/** Writes that go through plan, then apply (section 3.1). restart / start / stop are session-level and run at once. */
export type PlanOp = "install" | "update" | "rollback" | "remove" | "configure" | "backup.restore";

export interface PlanRequest {
  op: PlanOp;
  target: string;
  service: string;
  version?: string;
  /** `remove`: delete the volumes too (default false). */
  deleteData?: boolean;
  /** `configure`: the changed settings (secrets typed here are sealed by the OS before signing). */
  settings?: Record<string, string>;
  /** `backup.restore`: which snapshot. */
  backup?: string;
}

export type ChangeKind = "pull" | "create" | "replace" | "remove" | "volume" | "network" | "secret" | "route" | "backup" | "dependency" | "restore" | "config";

export interface PlanChange {
  kind: ChangeKind;
  text: string;
  detail?: string;
  /** Data is lost or overwritten: drawn in red. */
  destructive?: boolean;
}

export interface PlanWarning {
  level: "info" | "warn" | "danger";
  text: string;
}

export interface Plan {
  op: PlanOp;
  target: string;
  service: string;
  serviceName: string;
  fromVersion?: string;
  toVersion?: string;
  changes: PlanChange[];
  images: ImageRef[];
  memory: { needMb: number; freeMb: number; fits: boolean };
  warnings: PlanWarning[];
  /** The engine refuses the plan outright (for example memory below the floor): Allow is not offered. */
  refused?: string;
}

export interface PlannedOp {
  plan: Plan;
  planSha256: string;
}

export interface LogLine {
  at: string;
  stream: "stdout" | "stderr";
  text: string;
}

export interface Backup {
  id: string;
  at: string;
  version: string;
  sizeBytes: number;
  kind: "manual" | "pre-update";
}

/** `os_services_progress`: one step of a running apply. */
export interface Progress {
  target: string;
  service: string;
  op: PlanOp | "restart" | "backup.run";
  step: string;
  text: string;
  /** 0..100 while known; null for steps without a size. */
  percent: number | null;
}

/** `os_services_done`: an apply ended. A failed update that rolled back on its own says so. */
export interface OpDone {
  target: string;
  service: string;
  op: Progress["op"];
  ok: boolean;
  error?: string;
  rolledBack?: boolean;
}
