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
  /** A target kind this build cannot drive yet (droplets: phase D). Listed, never selectable. */
  comingSoon?: boolean;
  /** A server (kind `ssh`): where it is and what runs there (section 8.1, Targets list). */
  server?: ServerInfo;
  /** This PC only (CM-A7): Docker Desktop's state. `canStart`: installed but not running, so "Start Docker Desktop" is offered. */
  docker?: { installed: boolean; running: boolean; canStart: boolean };
}

export interface ServerInfo {
  host: string;
  port: number;
  user: string;
  /** The SSH host key pinned at the first connect (TOFU), `SHA256:...`. */
  hostKeyFingerprint: string;
  /** The cloud manager's version, when it answered. */
  managerVersion?: string;
  /** `paired`: this device is in the manager's device set. */
  pairing: "paired" | "unpaired";
  /** This device's role on that manager (section 4.3). */
  role?: DeviceRole;
  /** When the manager last answered (ISO). */
  lastSeen?: string;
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

/** Who signed a catalog the engine trusts (a key in the trusted catalog key list). */
export interface CatalogSigner {
  label: string;
  /** The 16 hex digits `minisign` shows for the key. */
  keyId: string;
  /** sha256 of the key, 32 hex digits in groups of four: what the person compares. */
  fingerprint: string;
}

/**
 * What `os_services_catalog_probe` answers for a catalog url or file (design 7.5). Nothing is saved by a probe.
 * - `trusted`: signed, and the signer is in the trusted key list.
 * - `untrusted`: signed by a key this PC does not trust yet. `publicKey` and `fingerprint` are present only when the
 *   catalog names its signer and that key really verified the file; without them the signature cannot be checked.
 * - `unsigned`: no signature. A local file may be added anyway (a warning, design Q10); a url may not.
 * - `refused`: tampered, not a catalog, or not reachable.
 */
export type CatalogProbe =
  | { state: "trusted"; url: string; signer: CatalogSigner; services: number; skipped: number }
  | { state: "untrusted"; url: string; keyId: string; fingerprint?: string; publicKey?: string; name?: string }
  | { state: "unsigned"; url: string; fromFile: boolean; services: number; warning: string }
  | { state: "refused"; url: string; code: string; error: string };

/** Writes that go through plan, then apply (section 3.1). restart / start / stop are session-level and run at once. */
export type ServiceOp = "install" | "update" | "rollback" | "remove" | "configure" | "backup.restore";
/** Signed commands that change no service: adoption (section 6) and the device set (section 4.4). */
export type TrustOp = "adopt" | "release" | "devices.add" | "devices.remove" | "devices.role";
export type PlanOp = ServiceOp | TrustOp;
export const TRUST_OPS: readonly TrustOp[] = ["adopt", "release", "devices.add", "devices.remove", "devices.role"];
export const isTrustOp = (op: PlanOp): op is TrustOp => (TRUST_OPS as readonly string[]).includes(op);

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
  /** `adopt` / `release`: the containers (one, or every container of a compose project). `service` names the subject. */
  containers?: string[];
  /** `adopt`: watch (status, logs, start/stop/restart: not read-only) or manage (the manager may recreate it). */
  mode?: AdoptMode;
  /** `devices.add`: the device to add. `service` is its id. */
  device?: NewDevice;
  /** `devices.role`: the new role. */
  role?: DeviceRole;
  /** `update`: the person approved going back to an older version (CM-SEC4 M2; the engine refuses `downgrade` without it). */
  downgrade?: boolean;
  /** `update`: the person approved that the image's signing key was removed or replaced (CM-SEC4 M3, `image-key-changed`). */
  acceptKeyChange?: boolean;
}

export type ChangeKind = "device" | "adopt" | "pull" | "create" | "replace" | "remove" | "volume" | "network" | "secret" | "route" | "backup" | "dependency" | "restore" | "config";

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
  /** The engine's warning code, when it sent one (`downgrade`, `signature-removed`, `key-changed`, `delete-data`, ...). */
  code?: string;
}

/** CM-SEC4 M3: the warnings that need "Accept key change" (the image's signing key was removed or replaced). */
export const KEY_WARNINGS: readonly string[] = ["signature-removed", "key-changed"];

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
  /** `update`: this goes back to an older version (only planned when the request approved it). */
  downgrade?: boolean;
}

/** CM-UI4 "Update manager": what a manager release does on a server (`os_services_manager_plan`). */
export interface ManagerPlan {
  target: string;
  /** The version the manager runs, when its last answer said. */
  fromVersion: string | null;
  toVersion: string;
  downgrade: boolean;
  /** The digest-pinned image of the release. */
  image: { ref: string; digest: string };
  /** The signature's trusted comment (who signed it, by its own words); the manager checks it against its pinned key. */
  signedAs: string | null;
  warnings: PlanWarning[];
}
export interface PlannedManager {
  plan: ManagerPlan;
  /** What this device signs: the release manifest's sha256 (with the downgrade folded in when approved). */
  planSha256: string;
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
  op: ServiceOp | "restart" | "backup.run";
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

// ---- servers (CLOUD-MANAGER.md 5.3 and 4.2) ----------------------------------------------------------------------------

export interface ServerAddress {
  host: string;
  port: number;
  user: string;
}

/** The first connect: the server's host key, to confirm before anything is sent (TOFU), and this device's SSH line. */
export interface ServerProbe extends ServerAddress {
  probeId: string;
  hostKey: { alg: string; fingerprint: string };
  /** This device's SSH public line, for the server's `authorized_keys`. */
  deviceSshKey: string;
}

/** What the check found once the host key is pinned and the login worked (section 5.3 step 1). */
export interface ServerCheck {
  os: string;
  arch: string;
  memoryMb: number;
  diskFreeGb: number;
  /** `docker version`, null when Docker is missing. */
  docker: string | null;
  /** The login user may use Docker (in the `docker` group or sudo). */
  dockerAccess: boolean;
  /** TCP forwarding works (the tunnel needs it). */
  forwarding: boolean;
  /** `none`: no manager yet (install it, pinned to this device). `unpaired`: one runs, waiting for its pairing code. */
  manager: "none" | "unpaired";
}

/** The server was added: its target, and the admin the manager pinned (this device). */
export interface ServerAdded {
  target: Target;
  admin: { deviceId: string; name: string; fingerprint: string };
  setVersion: number;
  /** How it was paired: pinned at install (no code) or with the one-time code. */
  via: "install" | "code";
}

// ---- adoption (section 6) ----------------------------------------------------------------------------------------------

export type AdoptMode = "watch" | "manage";

export interface Mount {
  source: string;
  target: string;
  /** A bind mount (a host folder): kept as is and flagged. */
  bind: boolean;
}

export interface AdoptableContainer {
  id: string;
  name: string;
  /** `digest` null: no registry digest, so the container can only be watched. */
  image: { ref: string; digest: string | null };
  state: "running" | "exited" | "restarting" | "paused" | "created";
  health: Health;
  ports: string[];
  mounts: Mount[];
  networks: string[];
  created: string;
  compose?: { project: string; service: string };
  /** Env names only; values are never listed. */
  envNames: string[];
  /** Why only watch is possible (privileged, Docker socket, host network, no digest). */
  watchOnly?: string;
  /** Already adopted: how and since when. */
  adopted?: { mode: AdoptMode; at: string };
}

// ---- activity (section 4.8) --------------------------------------------------------------------------------------------

/** `target`: the manager's own log of a target. `device`: what this device signed, on every target. */
export type AuditSide = "target" | "device";

export interface AuditEntry {
  seq: number;
  at: string;
  /** Device id, or "api" | "engine" | "host-shell". */
  actor: string;
  /** The device's name when the actor is a device. */
  actorName: string;
  actorFingerprint?: string;
  /** What kind of device signed (absent for the manager, the API or a host shell). */
  actorKind?: DeviceKind;
  op: string;
  subject: string;
  /** The subject's display name. */
  subjectName?: string;
  rid: string;
  planSha256?: string;
  outcome: "accepted" | "refused";
  /** `code: sentence` when refused. */
  refusal?: string;
  /** The target the line belongs to (the device-side log spans targets). */
  target: string;
  prevHash: string;
  hash: string;
}

export interface AuditLog {
  entries: AuditEntry[];
  /** The hash-chain check: every line links to the one before. `brokenAt` = the seq of the first line that does not. */
  chain: { ok: boolean; brokenAt?: number };
}

// ---- devices (section 4.4) ---------------------------------------------------------------------------------------------

export type DeviceRole = "admin" | "member";
export type DeviceKind = "pc" | "phone" | "laptop";

export interface Device {
  id: string;
  name: string;
  kind: DeviceKind;
  role: DeviceRole;
  /** The services device key's fingerprint. */
  fingerprint: string;
  addedAt: string;
  /** The admin's device name that signed the add ("pinned at install" for the first admin). */
  addedBy: string;
  lastSeen?: string;
}

export interface DeviceSet {
  devices: Device[];
  version: number;
  setHash: string;
  /** This device's id in the set. */
  me: string;
}

/** A device this PC already knows (PCREPO pairing): offered by name, nothing to type. */
export interface KnownDevice {
  id: string;
  name: string;
  kind: DeviceKind;
  fingerprint: string;
  key: string;
}

export interface NewDevice {
  id: string;
  name: string;
  kind: DeviceKind;
  role: DeviceRole;
  /** The public key, when known (a paired phone); `code` instead when the admin typed the device's short code. */
  key?: string;
  code?: string;
}
