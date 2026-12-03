// SPDX-License-Identifier: Apache-2.0
// The mock Services engine: a Transport that answers the `os_services_*` calls (src/api.ts CMD) the way CLOUD-MANAGER.md
// says the real engine and cloud manager will, so the page is built and tested against the real call shapes before slices
// A7 and B1-B5 land. It holds every target's state in memory (This PC and the servers), reads its catalog from a file
// (fixtures/catalog.json, the "Catalog: from a file" rule), makes plans with a hash, refuses an apply whose plan changed,
// runs applies step by step with progress events, and rolls an update back on its own when the new version fails its
// health check. For servers it also plays the manager's side: the "Add server" flow (host key, check, install or pairing
// code), adoption (section 6), the device set with roles (4.3 / 4.4) and the audit log with its hash chain (4.8).
// Nothing here talks to Docker or SSH.
import type { Transport } from "@battalionos/app-api";
import { CMD, EVENT } from "../api";
import type {
  ManagerPlan,
  PlannedManager,
  AdoptableContainer,
  AuditEntry,
  AuditLog,
  Backup,
  Catalog,
  CatalogEntry,
  CatalogProbe,
  CatalogVersion,
  Device,
  DeviceRole,
  DeviceSet,
  InstalledService,
  KnownDevice,
  LogLine,
  OpDone,
  Plan,
  PlanChange,
  PlannedOp,
  PlanRequest,
  PlanWarning,
  Progress,
  RuntimeInfo,
  ServerAdded,
  ServerCheck,
  ServerInfo,
  ServerProbe,
  ServiceOp,
  Setting,
  Target,
} from "../types";
import { isTrustOp } from "../types";
import { DEVICE_CODE, newer, PAIR_CODE } from "../store";
import fileCatalog from "../../fixtures/catalog.json";

export const LOCAL = "this-pc";
export const HOME = "home-server";
export const LAB = "lab-box";
/** This device in every device set. */
export const ME = { id: "dev-this-pc", name: "This PC", fingerprint: "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3" };

export interface MockOptions {
  /** ms per apply step (tests pass 0). */
  stepMs?: number;
  /** ms before each answer (shows the loading states). */
  latencyMs?: number;
  /** Docker Desktop is not running: This PC is listed but not reachable. */
  dockerOff?: boolean;
  /** Start with nothing installed on This PC. */
  empty?: boolean;
  /** List the sample servers (default true). */
  servers?: boolean;
  /** home-server does not answer. */
  serverDown?: boolean;
  /** One line of home-server's audit log was edited after it was written: the chain check fails there. */
  auditBroken?: boolean;
  /** The catalog file to read (default fixtures/catalog.json). */
  catalog?: unknown;
  /** The clock (tests pin it). */
  now?: () => Date;
  /** "Add catalog file..." in a plain browser: the file's text, or null when cancelled. */
  pickCatalogText?: () => Promise<string | null>;
  /** The catalog sources the mock can reach, by url (default: one signed sample at SAMPLE_CATALOG_URL). */
  catalogSources?: Record<string, MockCatalogSource>;
  /** CM-UI4: the manager release any picked release file holds (default 0.2.0, signed). `?mock=old-release` gives 0.0.9. */
  managerRelease?: { version: string; signedAs?: string };
}

/** A catalog source of the mock: its text, and how it is signed. */
export interface MockCatalogSource {
  text: string;
  /** No `.minisig`. */
  unsigned?: boolean;
  /** Changed after it was signed. */
  tampered?: boolean;
  /** Who signed it; `publicKey` is present when the catalog names its signer. */
  signer?: { keyId: string; name: string; fingerprint: string; publicKey?: string };
}

/** The mock's sample web catalog: signed by a publisher this PC has not trusted yet (the trust prompt). */
export const SAMPLE_CATALOG_URL = "https://catalog.superiorsoft.example/catalog.json";
export const SAMPLE_SIGNER = { keyId: "6F8ADF0B3874237E", name: "SuperiorSoft (sample)", fingerprint: "3f2a 91c0 7d4e 5b18 a6c3 0e72 9d41 b8f5", publicKey: "RWR+I3Q4C9+Kb539H99ssUTgn4LPGxp+iptKLj9977kqzGfssbARIQwf" };

interface RawEntry extends Partial<CatalogEntry> {
  web?: boolean;
  volumes?: string[];
  "x-mock-fails-health"?: string[];
}

interface Svc extends InstalledService {
  volumes: string[];
  web: boolean;
  logs: LogLine[];
  backups: Backup[];
}

interface TargetState {
  target: Omit<Target, "reachable" | "reason"> & { online: boolean };
  /** The domain the target's web services answer on. */
  domain: string;
  svcs: Svc[];
  audit: AuditEntry[];
  /** Servers only. */
  devices?: Device[];
  devicesVersion: number;
  setHash: string;
  adoptable: AdoptableContainer[];
}

const ID_RULE = /^[a-z0-9-]{2,63}$/;
const TOTAL_MB = 7782;

/** The lenient catalog read (the Armory rule): a bad entry is skipped and reported, the rest still listed. */
export function readCatalog(raw: unknown, source: string): { entries: (CatalogEntry & RawEntry)[]; rejected: Catalog["rejected"] } {
  const doc = raw as { schema?: unknown; entries?: unknown };
  if (!doc || doc.schema !== 1 || !Array.isArray(doc.entries)) return { entries: [], rejected: [{ id: source, reason: "Not a services catalog (schema 1)." }] };
  const entries: (CatalogEntry & RawEntry)[] = [];
  const rejected: Catalog["rejected"] = [];
  const seen = new Set<string>();
  for (const e of doc.entries as RawEntry[]) {
    const id = String(e?.id ?? "");
    if (!ID_RULE.test(id)) rejected.push({ id: id || "(no id)", reason: "The id must be a-z, 0-9 and -, 2 to 63 characters." });
    else if (seen.has(id)) rejected.push({ id, reason: "Listed twice; the first entry wins." });
    else if (!Array.isArray(e.versions) || e.versions.length === 0) rejected.push({ id, reason: "No version to install." });
    else if (!e.name) rejected.push({ id, reason: "No name." });
    else {
      seen.add(id);
      entries.push({ publisher: "", summary: "", depends: [], ...e, id, name: e.name, versions: e.versions } as CatalogEntry & RawEntry);
    }
  }
  return { entries, rejected };
}

/** A stable JSON (sorted keys). */
function canon(v: unknown): string {
  return Array.isArray(v)
    ? `[${v.map(canon).join(",")}]`
    : v && typeof v === "object"
      ? `{${Object.keys(v as object).sort().filter((k) => (v as Record<string, unknown>)[k] !== undefined).map((k) => `${JSON.stringify(k)}:${canon((v as Record<string, unknown>)[k])}`).join(",")}}`
      : JSON.stringify(v);
}

/** A 256-bit hex digest of a string. The mock's stand-in for sha256 (slice A1). */
function digest(s: string): string {
  let out = "";
  for (let seed = 0; seed < 8; seed++) {
    let h = (0x811c9dc5 ^ seed) >>> 0;
    for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 0x01000193) >>> 0;
    out += h.toString(16).padStart(8, "0");
  }
  return out;
}

/** Canonical JSON + the digest: what a plan is signed by. */
export function planHash(plan: Plan): string {
  return digest(canon(plan));
}

/** An audit line's hash: sha256(prevHash || canonical line without hash) (section 4.8). */
export function auditHash(e: Omit<AuditEntry, "hash">): string {
  return digest(e.prevHash + canon(e));
}

/** The hash-chain check: the first line whose link or hash does not hold. */
export function checkChain(entries: AuditEntry[]): AuditLog["chain"] {
  let prev = "0".repeat(64);
  for (const e of entries) {
    const { hash, ...rest } = e;
    if (e.prevHash !== prev || auditHash(rest) !== hash) return { ok: false, brokenAt: e.seq };
    prev = hash;
  }
  return { ok: true };
}

/** A key fingerprint in the `SHA256:` form ssh prints. */
export function sshFingerprint(seed: string): string {
  const abc = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const h = digest(seed);
  let out = "";
  for (let i = 0; i < 43; i++) out += abc[Number.parseInt(h.slice((i * 3) % 60, ((i * 3) % 60) + 3), 16) % 64];
  return `SHA256:${out}`;
}

/** A device key fingerprint from its key or short code (minisign key id form). */
const deviceFingerprint = (seed: string) => `RWQ${sshFingerprint(seed).slice(7, 47)}`;

const mb = (n: number) => (n >= 1024 ? `${(n / 1024).toFixed(1)} GB` : `${n} MB`);

const KNOWN: KnownDevice[] = [
  { id: "dev-pixel-8", name: "Pixel 8", kind: "phone", fingerprint: deviceFingerprint("pixel"), key: "untrusted comment: minisign public key\nRWQpixel" },
  { id: "dev-galaxy-tab", name: "Galaxy Tab S9", kind: "phone", fingerprint: deviceFingerprint("tab"), key: "untrusted comment: minisign public key\nRWQtab" },
];

export function mockEngine(opts: MockOptions = {}): Transport & { state(target?: string): Svc[]; setDockerOff(v: boolean): void; setOnline(target: string, v: boolean): void } {
  const stepMs = opts.stepMs ?? 450;
  const now = opts.now ?? (() => new Date());
  const listeners = new Set<(m: Record<string, unknown>) => void>();
  const emit = (event: string, body: object) => listeners.forEach((l) => l({ bos: 1, event, ...body }));
  const sources: { url: string; raw: unknown }[] = [{ url: "file:///BattalionOS/services/catalog/preview.json", raw: opts.catalog ?? fileCatalog }];
  const trusted = new Set<string>();
  const known: Record<string, MockCatalogSource> = opts.catalogSources ?? { [SAMPLE_CATALOG_URL]: { text: JSON.stringify(fileCatalog), signer: SAMPLE_SIGNER } };
  const readSource = async (url: string): Promise<MockCatalogSource | null> => {
    if (known[url]) return known[url]!;
    if (!url.startsWith("file:")) return null;
    const text = opts.pickCatalogText ? await opts.pickCatalogText() : JSON.stringify(fileCatalog);
    return text == null ? null : { text, unsigned: true };
  };
  const catalogProbe = async (url: string): Promise<CatalogProbe> => {
    const src = await readSource(url);
    const refused = (code: string, error: string): CatalogProbe => ({ state: "refused", url, code, error });
    if (!src) return refused("catalog-source-down", "catalog-source-down: That catalog could not be read, and there is no saved copy.");
    let raw: unknown;
    try {
      raw = JSON.parse(src.text);
    } catch {
      return refused("bad-catalog", "bad-catalog: That file is not JSON.");
    }
    const read = readCatalog(raw, url);
    if (src.unsigned) {
      if (read.entries.length === 0) return refused("bad-catalog", "bad-catalog: That file lists no service this OS can read.");
      return url.startsWith("file:")
        ? { state: "unsigned", url, fromFile: true, services: read.entries.length, warning: "This catalog is not signed. Nothing proves who wrote it; only add a file you made or trust." }
        : refused("catalog-unsigned", "catalog-unsigned: This catalog has no signature (.minisig), so it was not added.");
    }
    if (src.tampered) return refused("catalog-bad-signature", "catalog-bad-signature: This catalog does not match its signature (it was changed, or the signature is wrong).");
    const g = src.signer!;
    if (trusted.has(g.keyId)) return { state: "trusted", url, signer: { label: g.name, keyId: g.keyId, fingerprint: g.fingerprint }, services: read.entries.length, skipped: read.rejected.length };
    return { state: "untrusted", url, keyId: g.keyId, fingerprint: g.publicKey ? g.fingerprint : undefined, publicKey: g.publicKey, name: g.name };
  };
  const busy = new Set<string>();
  let dockerOff = opts.dockerOff ?? false;
  let ridSeq = 0;
  const rid = () => `r-${(++ridSeq).toString(36).padStart(4, "0")}${Math.random().toString(36).slice(2, 6)}`;

  const catalog = () => {
    const all: (CatalogEntry & RawEntry)[] = [];
    const rejected: Catalog["rejected"] = [];
    for (const s of sources) {
      const r = readCatalog(s.raw, s.url);
      for (const e of r.entries) if (!all.some((x) => x.id === e.id)) all.push(e);
      rejected.push(...r.rejected);
    }
    return { all, rejected };
  };
  const entry = (id: string) => catalog().all.find((e) => e.id === id);
  const version = (id: string, v?: string): CatalogVersion | undefined => {
    const e = entry(id);
    return v ? e?.versions.find((x) => x.version === v) : e?.versions[0];
  };

  const ago = (min: number) => new Date(now().getTime() - min * 60_000).toISOString();
  const logLines = (id: string, n: number): LogLine[] => {
    const lines: Record<string, string[]> = {
      starbase: ["GET /api/posts 200 12ms", "GET /admin 200 31ms", "media: thumbnail made for hero.jpg", "POST /api/posts 201 48ms", "cache: 214 entries warm"],
      postgres: ["checkpoint starting: time", "checkpoint complete: wrote 42 buffers", "connection authorized: user=starbase database=starbase", "autovacuum: table starbase.posts"],
      caddy: ["{\"msg\":\"handled request\",\"host\":\"starbase.localhost\",\"status\":200}", "{\"msg\":\"certificate obtained\",\"identifier\":\"starbase.localhost\"}"],
    };
    const pick = lines[id] ?? ["ready", "health check ok", "serving"];
    return Array.from({ length: n }, (_, i) => ({ at: ago((n - i) * 0.7), stream: i % 17 === 9 ? "stderr" : "stdout", text: pick[i % pick.length]! }));
  };

  // ---- targets -------------------------------------------------------------------------------------------------------

  const T = new Map<string, TargetState>();
  const st = (target: string): TargetState | undefined => T.get(target);

  const make = (ts: Pick<TargetState, "domain">, id: string, v: string, extra: Partial<Svc> = {}): Svc => {
    const e = entry(id)!;
    const cv = version(id, v)!;
    const settings: Setting[] =
      id === "starbase"
        ? [
            { key: "SITE_NAME", label: "Site name", value: "My site" },
            { key: "PUBLIC_URL", label: "Public address", value: `https://starbase.${ts.domain}`, hint: "Where people reach the site." },
            { key: "SMTP_PASSWORD", label: "Mail password", value: "", secret: true, set: false, hint: "Typed here, sealed by BattalionOS; never shown again." },
          ]
        : id === "postgres"
          ? [{ key: "MAX_CONNECTIONS", label: "Max connections", value: "100" }]
          : [];
    return {
      id,
      name: e.name,
      publisher: e.publisher,
      version: v,
      state: "running",
      health: "healthy",
      url: e.web ? `https://${id}.${ts.domain}` : undefined,
      memoryMb: Math.round(cv.memoryMinMb * 0.8),
      memoryLimitMb: cv.memoryMinMb * 2,
      usedBy: [],
      depends: [...e.depends],
      image: cv.image,
      startedAt: ago(60 * 26),
      settings,
      volumes: e.volumes ?? [],
      web: Boolean(e.web),
      logs: logLines(id, 60),
      backups: [],
      ...extra,
    };
  };

  const relink = (ts: TargetState) => {
    for (const s of ts.svcs) s.usedBy = ts.svcs.filter((o) => o.depends.includes(s.id)).map((o) => o.id);
    for (const s of ts.svcs) {
      const latest = version(s.id);
      s.available = latest && latest.version !== s.version && newer(latest.version, s.version) ? latest.version : undefined;
    }
  };

  /** The device-side log: what this device signed, on every target (its own chain). */
  const deviceLog: AuditEntry[] = [];
  const chainAppend = (log: AuditEntry[], e: Omit<AuditEntry, "seq" | "prevHash" | "hash">): AuditEntry => {
    const prevHash = log.length ? log[log.length - 1]!.hash : "0".repeat(64);
    const line = { ...e, seq: log.length + 1, prevHash };
    const full = { ...line, hash: auditHash(line) };
    log.push(full);
    return full;
  };
  /** Write an audit line on the target, and on this device's own log when this device signed it. */
  const audit = (target: string, e: Omit<AuditEntry, "seq" | "prevHash" | "hash" | "target" | "rid" | "actorName"> & { rid?: string; actorName?: string }) => {
    const ts = st(target);
    if (!ts) return;
    const dev = ts.devices?.find((d) => d.id === e.actor) ?? (e.actor === ME.id ? { name: ME.name, fingerprint: ME.fingerprint, kind: "pc" as const } : undefined);
    const actorName = e.actorName ?? dev?.name ?? e.actor;
    const line = { ...e, actorName, ...(dev ? { actorFingerprint: dev.fingerprint, actorKind: dev.kind } : {}), target, rid: e.rid ?? rid() };
    chainAppend(ts.audit, line);
    if (e.actor === ME.id) chainAppend(deviceLog, line);
  };

  const localRuntime: RuntimeInfo = { engine: "Docker Desktop", version: "4.37.1", os: "linux (WSL 2)", arch: "x86_64", memoryMb: TOTAL_MB };
  const local: TargetState = { target: { id: LOCAL, label: "This PC", kind: "local", online: true, runtime: localRuntime }, domain: "localhost", svcs: [], audit: [], devicesVersion: 0, setHash: "", adoptable: [] };
  T.set(LOCAL, local);
  if (!opts.empty)
    local.svcs.push(
      make(local, "caddy", "2.8.4"),
      make(local, "postgres", "17.0", { backups: [{ id: "b-postgres-1", at: ago(60 * 24 * 2), version: "17.0", sizeBytes: 18_400_000, kind: "manual" }] }),
      make(local, "starbase", "1.0.0", { backups: [{ id: "b-starbase-1", at: ago(60 * 24 * 2), version: "1.0.0", sizeBytes: 52_700_000, kind: "manual" }] }),
    );
  local.adoptable = [
    { id: "c-mc01", name: "minecraft", image: { ref: "itzg/minecraft-server:java21", digest: "sha256:4f1d0e6a3b2c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e" }, state: "running", health: "healthy", ports: ["25565:25565/tcp"], mounts: [{ source: "mc-data", target: "/data", bind: false }], networks: ["bridge"], created: ago(60 * 24 * 40), envNames: ["EULA", "MEMORY", "TYPE"] },
    { id: "c-dev01", name: "mailpit", image: { ref: "axllent/mailpit:latest", digest: "sha256:9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d1e0f9a8b" }, state: "exited", health: "none", ports: ["8025:8025/tcp", "1025:1025/tcp"], mounts: [], networks: ["bridge"], created: ago(60 * 24 * 9), envNames: [] },
  ];
  // The engine on This PC keeps the same log as a manager: what was signed here.
  audit(LOCAL, { at: ago(60 * 24 * 3), actor: ME.id, op: "install", subject: "starbase", subjectName: "StarbaseCMS", planSha256: digest("local-1"), outcome: "accepted" });
  audit(LOCAL, { at: ago(60 * 24 * 2), actor: ME.id, op: "backup.restore", subject: "postgres", subjectName: "PostgreSQL", planSha256: digest("local-2"), outcome: "refused", refusal: "plan-changed: Something changed since the plan was shown." });

  const addServer = (id: string, label: string, server: ServerInfo, runtime: RuntimeInfo, online: boolean): TargetState => {
    const ts: TargetState = { target: { id, label, kind: "ssh", online, runtime, server }, domain: server.host, svcs: [], audit: [], devices: [], devicesVersion: 0, setHash: "0".repeat(64), adoptable: [] };
    T.set(id, ts);
    return ts;
  };
  const bumpSet = (ts: TargetState) => {
    ts.devicesVersion += 1;
    ts.setHash = digest(ts.setHash + canon(ts.devices));
  };

  if (opts.servers ?? true) {
    const engine: RuntimeInfo = { engine: "Docker Engine", version: "27.3.1", os: "Ubuntu 24.04", arch: "x86_64", memoryMb: 3907 };
    const home = addServer(HOME, "home-server", { host: "home.example.net", port: 22, user: "deploy", hostKeyFingerprint: sshFingerprint("home.example.net"), managerVersion: "0.1.0", pairing: "paired", role: "admin", lastSeen: ago(1) }, engine, !opts.serverDown);
    home.devices = [{ id: ME.id, name: ME.name, kind: "pc", role: "admin", fingerprint: ME.fingerprint, addedAt: ago(60 * 24 * 12), addedBy: "pinned at install", lastSeen: ago(1) }];
    bumpSet(home);
    audit(HOME, { at: ago(60 * 24 * 12), actor: ME.id, op: "pair", subject: ME.id, subjectName: ME.name, outcome: "accepted" });
    home.svcs.push(make(home, "caddy", "2.8.4", { startedAt: ago(60 * 24 * 11) }), make(home, "postgres", "17.2", { startedAt: ago(60 * 24 * 11) }));
    audit(HOME, { at: ago(60 * 24 * 11), actor: ME.id, op: "install", subject: "postgres", subjectName: "PostgreSQL", planSha256: digest("h1"), outcome: "accepted" });
    audit(HOME, { at: ago(60 * 24 * 11 - 5), actor: ME.id, op: "install", subject: "caddy", subjectName: "Caddy", planSha256: digest("h2"), outcome: "accepted" });
    home.devices.push({ id: KNOWN[0]!.id, name: KNOWN[0]!.name, kind: "phone", role: "member", fingerprint: KNOWN[0]!.fingerprint, addedAt: ago(60 * 24 * 10), addedBy: ME.name, lastSeen: ago(60 * 5) });
    bumpSet(home);
    audit(HOME, { at: ago(60 * 24 * 10), actor: ME.id, op: "devices.add", subject: KNOWN[0]!.id, subjectName: KNOWN[0]!.name, planSha256: digest("h3"), outcome: "accepted" });
    home.devices.push({ id: "dev-old-laptop", name: "Old laptop", kind: "laptop", role: "member", fingerprint: deviceFingerprint("laptop"), addedAt: ago(60 * 24 * 9), addedBy: ME.name, lastSeen: ago(60 * 24 * 4) });
    bumpSet(home);
    audit(HOME, { at: ago(60 * 24 * 9), actor: ME.id, op: "devices.add", subject: "dev-old-laptop", subjectName: "Old laptop", planSha256: digest("h4"), outcome: "accepted" });
    audit(HOME, { at: ago(60 * 24 * 6), actor: KNOWN[0]!.id, op: "update", subject: "caddy", subjectName: "Caddy", planSha256: digest("h5"), outcome: "accepted" });
    audit(HOME, { at: ago(60 * 24 * 6 - 3), actor: "engine", actorName: "The manager", op: "rollback", subject: "caddy", subjectName: "Caddy", outcome: "accepted" });
    audit(HOME, { at: ago(60 * 24 * 4), actor: "dev-old-laptop", op: "remove", subject: "postgres", subjectName: "PostgreSQL", planSha256: digest("h6"), outcome: "refused", refusal: "expired: The command was signed more than an hour ago." });
    audit(HOME, { at: ago(60 * 24 * 4 - 1), actor: "dev-old-laptop", op: "devices.remove", subject: KNOWN[0]!.id, subjectName: KNOWN[0]!.name, planSha256: digest("h7"), outcome: "refused", refusal: "not-allowed: A member cannot change the device set." });
    audit(HOME, { at: ago(60 * 24 * 2), actor: ME.id, op: "adopt", subject: "c-kuma", subjectName: "uptime-kuma (watch)", planSha256: digest("h8"), outcome: "accepted" });
    home.adoptable = [
      { id: "c-wp", name: "blog-wordpress-1", image: { ref: "wordpress:6.6-apache", digest: "sha256:1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d" }, state: "running", health: "healthy", ports: ["8080:80/tcp"], mounts: [{ source: "/srv/blog/wp-content", target: "/var/www/html/wp-content", bind: true }], networks: ["blog_default"], created: ago(60 * 24 * 200), compose: { project: "blog", service: "wordpress" }, envNames: ["WORDPRESS_DB_HOST", "WORDPRESS_DB_USER", "WORDPRESS_DB_PASSWORD", "WORDPRESS_DB_NAME"] },
      { id: "c-db", name: "blog-db-1", image: { ref: "mariadb:11.4", digest: "sha256:5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f" }, state: "running", health: "healthy", ports: [], mounts: [{ source: "blog_db", target: "/var/lib/mysql", bind: false }], networks: ["blog_default"], created: ago(60 * 24 * 200), compose: { project: "blog", service: "db" }, envNames: ["MARIADB_ROOT_PASSWORD", "MARIADB_DATABASE", "MARIADB_USER", "MARIADB_PASSWORD"] },
      { id: "c-kuma", name: "uptime-kuma", image: { ref: "louislam/uptime-kuma:1", digest: "sha256:7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b" }, state: "running", health: "healthy", ports: ["3001:3001/tcp"], mounts: [{ source: "kuma", target: "/app/data", bind: false }], networks: ["bridge"], created: ago(60 * 24 * 90), envNames: [], adopted: { mode: "watch", at: ago(60 * 24 * 2) } },
      { id: "c-port", name: "portainer", image: { ref: "portainer/portainer-ce:2.21", digest: "sha256:9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d" }, state: "running", health: "none", ports: ["9443:9443/tcp"], mounts: [{ source: "/var/run/docker.sock", target: "/var/run/docker.sock", bind: true }, { source: "portainer_data", target: "/data", bind: false }], networks: ["bridge"], created: ago(60 * 24 * 300), envNames: [], watchOnly: "It mounts the Docker socket." },
      { id: "c-legacy", name: "legacy-api", image: { ref: "legacy-api:latest", digest: null }, state: "exited", health: "none", ports: ["5000:5000/tcp"], mounts: [], networks: ["bridge"], created: ago(60 * 24 * 500), envNames: ["API_KEY", "DATABASE_URL"], watchOnly: "Its image was built on the server and has no registry digest." },
    ];
    if (opts.auditBroken) home.audit[4] = { ...home.audit[4]!, subjectName: "Old laptop (edited)" };
    relink(home);
    const lab = addServer(LAB, "lab-box", { host: "192.0.2.42", port: 2222, user: "admin", hostKeyFingerprint: sshFingerprint("192.0.2.42"), managerVersion: "0.1.0", pairing: "paired", role: "member", lastSeen: ago(60 * 30) }, { ...engine, memoryMb: 1987, os: "Debian 12" }, false);
    lab.devices = [
      { id: "dev-lab-admin", name: "Lab workstation", kind: "pc", role: "admin", fingerprint: deviceFingerprint("lab"), addedAt: ago(60 * 24 * 30), addedBy: "pinned at install" },
      { id: ME.id, name: ME.name, kind: "pc", role: "member", fingerprint: ME.fingerprint, addedAt: ago(60 * 24 * 20), addedBy: "Lab workstation" },
    ];
    bumpSet(lab);
    bumpSet(lab);
  }
  relink(local);

  const reasonOf = (ts: TargetState): string | undefined =>
    ts.target.kind === "local" ? (dockerOff ? "Docker Desktop is not running." : undefined) : ts.target.online ? undefined : `No answer from ${ts.target.server!.host}:${ts.target.server!.port} (SSH timed out).`;

  const targets = (): Target[] => {
    const list: Target[] = [...T.values()].map((ts) => {
      const { online: _o, runtime, ...t } = ts.target;
      const reason = reasonOf(ts);
      const docker = ts.target.kind === "local" ? { docker: { installed: true, running: !dockerOff, canStart: dockerOff } } : {};
      return reason ? { ...t, ...docker, reachable: false, reason } : { ...t, ...docker, reachable: true, runtime };
    });
    list.push({ id: "droplets", label: "Droplets", kind: "droplet", reachable: false, comingSoon: true });
    return list;
  };

  /** The target, reachable, or the engine's refusal. */
  const need = (target: string): TargetState => {
    const ts = st(target);
    if (!ts) throw new Error("unknown-target: That target is not set up on this device.");
    if (ts.target.kind === "local" && dockerOff) throw new Error("runtime-down: Docker Desktop is not running.");
    if (!ts.target.online) throw new Error(`unreachable: ${reasonOf(ts)}`);
    return ts;
  };
  const myRole = (ts: TargetState): DeviceRole | undefined => (ts.target.kind === "local" ? "admin" : ts.devices?.find((d) => d.id === ME.id)?.role);
  const usedMb = (ts: TargetState) => ts.svcs.reduce((n, s) => n + (s.memoryLimitMb ?? s.memoryMb), 0);
  const totalMb = (ts: TargetState) => ts.target.runtime?.memoryMb ?? TOTAL_MB;

  // ---- plans ---------------------------------------------------------------------------------------------------------

  function planTrust(ts: TargetState, req: PlanRequest): Plan {
    const free = totalMb(ts) - usedMb(ts);
    const changes: PlanChange[] = [];
    const warnings: PlanWarning[] = [];
    const base = { op: req.op, target: req.target, service: req.service, images: [] as Plan["images"], memory: { needMb: 0, freeMb: free, fits: true } };
    switch (req.op) {
      case "adopt":
      case "release": {
        const ids = req.containers ?? [];
        const cs = ids.map((id) => ts.adoptable.find((c) => c.id === id));
        if (!ids.length || cs.some((c) => !c)) throw new Error("no-container: That container is gone. Read the list again.");
        const list = cs as AdoptableContainer[];
        const project = list[0]!.compose?.project;
        const group = list.length > 1 && project && list.every((c) => c.compose?.project === project);
        const serviceName = group ? `compose project ${project}` : list.map((c) => c.name).join(", ");
        if (req.op === "release") {
          if (list.some((c) => !c.adopted)) throw new Error("not-adopted: That container is not adopted.");
          for (const c of list) changes.push({ kind: "adopt", text: `Forget ${c.name}`, detail: "The container keeps running as it is; it lists as unmanaged again." });
          return { ...base, serviceName, changes, warnings };
        }
        const mode = req.mode ?? "watch";
        if (list.some((c) => c.adopted)) throw new Error("already-adopted: That container is already adopted.");
        const only = mode === "manage" ? list.find((c) => c.watchOnly) : undefined;
        for (const c of list)
          changes.push(
            mode === "watch"
              ? { kind: "adopt", text: `Watch ${c.name}`, detail: "Not read-only: status, logs, start, stop and restart. It is never recreated, so no updates." }
              : { kind: "adopt", text: `Manage ${c.name}`, detail: c.image.digest ? `${c.image.ref} pinned at ${c.image.digest}` : c.image.ref },
          );
        if (mode === "manage") {
          const envs = list.reduce((n, c) => n + c.envNames.length, 0);
          if (envs) changes.push({ kind: "secret", text: `Move ${envs} env value${envs === 1 ? "" : "s"} into the manager's secrets`, detail: "Values are read from the container once and never shown here." });
          const binds = list.flatMap((c) => c.mounts.filter((x) => x.bind).map((x) => `${x.source} → ${x.target}`));
          if (binds.length) warnings.push({ level: "warn", text: `Bind mounts are kept as they are: ${binds.join(", ")}.` });
          if (project) warnings.push({ level: "warn", text: `Once managed, running docker compose up for ${project} will fight the manager. Use one or the other.` });
        }
        changes.push({ kind: "config", text: "Nothing on the container changes now", detail: "The manager records the adoption; its labels appear only when it first recreates the container." });
        const refused = only ? `${only.name} can only be watched. ${only.watchOnly}` : undefined;
        return { ...base, serviceName: `${serviceName} (${mode})`, changes, warnings, ...(refused ? { refused } : {}) };
      }
      case "devices.add":
      case "devices.remove":
      case "devices.role": {
        if (!ts.devices) throw new Error("not-a-server: This PC has no device set; devices belong to servers.");
        const me = myRole(ts);
        const adminOnly = me !== "admin" ? `Only an admin can change the devices of ${ts.target.label}. This device is a member.` : undefined;
        const v = ts.devicesVersion;
        const setLine: PlanChange = { kind: "config", text: `Device set version ${v} → ${v + 1}`, detail: "The new set's hash links to the old one, so a change nobody made shows." };
        if (req.op === "devices.add") {
          const d = req.device;
          if (!d) throw new Error("no-device: Pick a device to add.");
          if (ts.devices.some((x) => x.id === d.id)) throw new Error(`already-added: ${d.name} is already a device of ${ts.target.label}.`);
          if (!d.key && !(d.code && DEVICE_CODE.test(d.code))) throw new Error("bad-code: A device code is 12 letters and digits, like 7KQ2-M9XD-4TPA.");
          changes.push({ kind: "device", text: `Add ${d.name} as ${d.role}`, detail: `Key ${d.key ? KNOWN.find((k) => k.id === d.id)?.fingerprint ?? deviceFingerprint(d.key) : deviceFingerprint(d.code!)}` });
          changes.push(setLine);
          if (d.role === "admin") warnings.push({ level: "warn", text: "An admin can add and remove devices, including this one." });
          return { ...base, serviceName: d.name, changes, warnings, ...(adminOnly ? { refused: adminOnly } : {}) };
        }
        const d = ts.devices.find((x) => x.id === req.service);
        if (!d) throw new Error("no-device: That device is no longer in the set.");
        const admins = ts.devices.filter((x) => x.role === "admin").length;
        if (req.op === "devices.remove") {
          changes.push({ kind: "device", text: `Revoke ${d.name}`, detail: "Its sessions end now; commands it signed and has not sent yet are refused.", destructive: true });
          changes.push(setLine);
          if (d.id === ME.id) warnings.push({ level: "danger", text: `This is this device: it loses access to ${ts.target.label} until an admin adds it again.` });
          const last = d.role === "admin" && admins <= 1 ? `${d.name} is the last admin. Make another device an admin first.` : undefined;
          return { ...base, serviceName: d.name, changes, warnings, ...(adminOnly || last ? { refused: adminOnly ?? last } : {}) };
        }
        const role = req.role ?? (d.role === "admin" ? "member" : "admin");
        if (role === d.role) throw new Error(`no-change: ${d.name} is already ${role}.`);
        changes.push({ kind: "device", text: `${d.name}: ${d.role} → ${role}` });
        changes.push(setLine);
        if (role === "admin") warnings.push({ level: "warn", text: "An admin can add and remove devices, including this one." });
        const last = d.role === "admin" && admins <= 1 ? `${d.name} is the last admin. Make another device an admin first.` : undefined;
        return { ...base, serviceName: d.name, changes, warnings, ...(adminOnly || last ? { refused: adminOnly ?? last } : {}) };
      }
      default:
        throw new Error(`unknown-op: ${req.op}`);
    }
  }

  function plan(req: PlanRequest): Plan {
    const ts = need(req.target);
    if (isTrustOp(req.op)) return planTrust(ts, req);
    const free = totalMb(ts) - usedMb(ts);
    const warnings: PlanWarning[] = [];
    const changes: PlanChange[] = [];
    const find = (id: string) => ts.svcs.find((s) => s.id === id);
    const s = find(req.service);
    const base = { op: req.op, target: req.target, service: req.service } as const;
    const imgWarn = (v: CatalogVersion) => {
      if (!v.image.signedBy) warnings.push({ level: "warn", text: "This image is not signed by its publisher. The digest is pinned, so it cannot change under you." });
    };
    switch (req.op as ServiceOp) {
      case "install": {
        if (s) throw new Error(`already-installed: ${s.name} is already installed.`);
        const e = entry(req.service);
        const v = e && version(req.service, req.version);
        if (!e || !v) throw new Error("not-in-catalog: That service is not in any catalog.");
        const images = [v.image];
        let need = v.memoryMinMb;
        for (const d of e.depends) {
          if (find(d)) {
            changes.push({ kind: "dependency", text: `Use the installed ${find(d)!.name} (shared)`, detail: `A ${d === "postgres" ? "database and a user" : "binding"} for ${e.name} is made in it.` });
          } else {
            const dv = version(d);
            const de = entry(d);
            if (!dv || !de) throw new Error(`missing-dependency: ${e.name} needs ${d}, which no catalog lists.`);
            changes.push({ kind: "dependency", text: `Install ${de.name} ${dv.version} first`, detail: "Shared: other services can use it too." });
            images.push(dv.image);
            need += dv.memoryMinMb;
          }
        }
        for (const i of images) changes.push({ kind: "pull", text: `Download ${i.ref}`, detail: i.digest });
        changes.push({ kind: "network", text: `Network bos-${req.service}` });
        for (const vol of e.volumes ?? []) changes.push({ kind: "volume", text: `New volume bos-${req.service}-${vol}` });
        changes.push({ kind: "secret", text: "Generate its passwords", detail: "Kept by BattalionOS; apps connect by name, never by password." });
        changes.push({ kind: "create", text: `Start container bos-${req.service}`, detail: e.web ? `Reachable at https://${req.service}.${ts.domain}` : "Internal: other services only" });
        if (e.web) changes.push({ kind: "route", text: `Route https://${req.service}.${ts.domain} through Caddy` });
        imgWarn(v);
        const fits = need <= free;
        if (!fits) warnings.push({ level: "danger", text: `Needs ${mb(need)} but ${mb(free)} is free. It may run slowly or be stopped by Docker.` });
        return { ...base, serviceName: e.name, toVersion: v.version, changes, images, memory: { needMb: need, freeMb: free, fits }, warnings };
      }
      case "update":
      case "rollback": {
        if (!s) throw new Error("not-installed: That service is not installed.");
        const to = req.op === "update" ? (req.version ?? s.available) : s.previous;
        if (!to || (req.op === "update" && to === s.version)) throw new Error(req.op === "update" ? "up-to-date: There is no newer version." : "no-previous: There is no earlier version to go back to.");
        const v = version(s.id, to);
        if (!v) throw new Error("not-in-catalog: That version is not in any catalog.");
        // CM-SEC4 M2, M3 (the engine's rules): an older version, or an image key removed or replaced, only when approved.
        const downgrade = req.op === "update" && newer(s.version, to);
        const keys = req.op !== "update" || !s.image.signedBy || v.image.signedBy === s.image.signedBy ? "same" : v.image.signedBy ? "changed" : "removed";
        if (downgrade && !req.downgrade) throw new Error("downgrade: this release is older than the one installed; approve it as a downgrade to go back");
        if (keys !== "same" && !req.acceptKeyChange) throw new Error("image-key-changed: this update removes or replaces the key its image is signed with; review the key change and approve it explicitly");
        if (downgrade) warnings.push({ level: "warn", code: "downgrade", text: "this goes back to an older version than the one installed" });
        if (keys === "removed") warnings.push({ level: "danger", code: "signature-removed", text: "the installed version's image is signed by its publisher, this one is not signed at all" });
        if (keys === "changed") warnings.push({ level: "danger", code: "key-changed", text: `this version's image is signed by a different publisher key than the installed one (${s.image.signedBy} → ${v.image.signedBy})` });
        if (req.op === "update") {
          changes.push({ kind: "pull", text: `Download ${v.image.ref}`, detail: v.image.digest });
          if (s.volumes.length) changes.push({ kind: "backup", text: `Back up ${s.volumes.map((x) => `bos-${s.id}-${x}`).join(", ")} first`, detail: "A failed update restores this copy on its own." });
          changes.push({ kind: "replace", text: `Replace bos-${s.id} ${s.version} with ${to}`, detail: `The old one is kept, stopped, as bos-${s.id}-prev for a manual roll back.` });
          changes.push({ kind: "config", text: "Watch its health for 2 minutes", detail: "Unhealthy or exited: rolled back to the kept copy on its own." });
          if (s.usedBy.length) warnings.push({ level: "info", text: `${s.usedBy.map((u) => find(u)?.name ?? u).join(", ")} use${s.usedBy.length === 1 ? "s" : ""} it and will reconnect when it is back.` });
          imgWarn(v);
        } else {
          changes.push({ kind: "replace", text: `Go back from ${s.version} to ${to}`, detail: `bos-${s.id}-prev is started again on the same volumes.` });
          warnings.push({ level: "info", text: `Changes ${s.name} made to its data since ${s.version} started stay as they are.` });
        }
        const need = Math.max(0, v.memoryMinMb - (s.memoryLimitMb ?? 0) / 2);
        return { ...base, serviceName: s.name, fromVersion: s.version, toVersion: to, changes, images: req.op === "update" ? [v.image] : [], memory: { needMb: need, freeMb: free, fits: need <= free }, warnings, ...(downgrade ? { downgrade } : {}) };
      }
      case "remove": {
        if (!s) throw new Error("not-installed: That service is not installed.");
        const refused = s.usedBy.length ? `${s.usedBy.map((u) => find(u)?.name ?? u).join(", ")} depend${s.usedBy.length === 1 ? "s" : ""} on ${s.name}. Remove ${s.usedBy.length === 1 ? "it" : "them"} first.` : undefined;
        changes.push({ kind: "remove", text: `Stop and remove container bos-${s.id}` });
        if (s.web) changes.push({ kind: "route", text: `Remove the route https://${s.id}.${ts.domain}` });
        for (const vol of s.volumes)
          changes.push(req.deleteData ? { kind: "volume", text: `Delete volume bos-${s.id}-${vol}`, detail: "Its data is gone for good.", destructive: true } : { kind: "volume", text: `Keep volume bos-${s.id}-${vol}`, detail: "Install it again to get the data back." });
        if (req.deleteData && s.volumes.length) warnings.push({ level: "danger", text: `All of ${s.name}'s data is deleted. Backups are kept.` });
        return { ...base, serviceName: s.name, fromVersion: s.version, changes, images: [], memory: { needMb: 0, freeMb: free, fits: true }, warnings, ...(refused ? { refused } : {}) };
      }
      case "configure": {
        if (!s) throw new Error("not-installed: That service is not installed.");
        const set = req.settings ?? {};
        for (const [k, val] of Object.entries(set)) {
          const stt = s.settings.find((x) => x.key === k);
          if (!stt) throw new Error(`unknown-setting: ${k} is not a setting of ${s.name}.`);
          changes.push({ kind: "config", text: stt.secret ? `Set ${stt.label} (sealed)` : `${stt.label}: ${stt.value || "(empty)"} → ${val || "(empty)"}` });
        }
        if (!changes.length) throw new Error("no-change: Nothing was changed.");
        changes.push({ kind: "replace", text: `Recreate bos-${s.id} with the new settings`, detail: "Its data volumes stay." });
        return { ...base, serviceName: s.name, fromVersion: s.version, changes, images: [], memory: { needMb: 0, freeMb: free, fits: true }, warnings };
      }
      case "backup.restore": {
        if (!s) throw new Error("not-installed: That service is not installed.");
        const b = s.backups.find((x) => x.id === req.backup);
        if (!b) throw new Error("no-backup: That backup is gone.");
        changes.push({ kind: "remove", text: `Stop bos-${s.id}` });
        for (const vol of s.volumes) changes.push({ kind: "restore", text: `Overwrite bos-${s.id}-${vol} with the copy from ${new Date(b.at).toLocaleString()}`, destructive: true });
        changes.push({ kind: "create", text: `Start bos-${s.id} and wait until healthy` });
        warnings.push({ level: "danger", text: `Everything ${s.name} saved after that backup is replaced.` });
        if (b.version !== s.version) warnings.push({ level: "warn", text: `The backup was made by ${b.version}; ${s.version} runs now.` });
        return { ...base, serviceName: s.name, fromVersion: s.version, changes, images: [], memory: { needMb: 0, freeMb: free, fits: true }, warnings };
      }
    }
  }

  // ---- applies -------------------------------------------------------------------------------------------------------

  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  async function run(target: string, op: Progress["op"], service: string, steps: string[], body: () => { ok: boolean; error?: string; rolledBack?: boolean } | void) {
    const key = `${target}/${service}`;
    busy.add(key);
    try {
      for (let i = 0; i < steps.length; i++) {
        const p: Progress = { target, service, op, step: steps[i]!.split(":")[0]!, text: steps[i]!.split(":").slice(1).join(":").trim() || steps[i]!, percent: Math.round(((i + 1) / (steps.length + 1)) * 100) };
        emit(EVENT.progress, p);
        await sleep(stepMs);
      }
      const r = body() ?? { ok: true };
      const ts = st(target);
      if (ts) relink(ts);
      const done: OpDone = { target, service, op, ...r };
      emit(EVENT.done, done);
    } finally {
      busy.delete(key);
      emit(EVENT.changed, { target });
    }
  }

  function applyTrust(ts: TargetState, req: PlanRequest) {
    const target = ts.target.id;
    switch (req.op) {
      case "adopt":
        for (const id of req.containers ?? []) ts.adoptable.find((c) => c.id === id)!.adopted = { mode: req.mode ?? "watch", at: now().toISOString() };
        break;
      case "release":
        for (const id of req.containers ?? []) delete ts.adoptable.find((c) => c.id === id)!.adopted;
        break;
      case "devices.add": {
        const d = req.device!;
        ts.devices!.push({ id: d.id, name: d.name, kind: d.kind, role: d.role, fingerprint: d.key ? KNOWN.find((k) => k.id === d.id)?.fingerprint ?? deviceFingerprint(d.key) : deviceFingerprint(d.code!), addedAt: now().toISOString(), addedBy: ME.name });
        bumpSet(ts);
        break;
      }
      case "devices.remove":
        ts.devices = ts.devices!.filter((x) => x.id !== req.service);
        bumpSet(ts);
        if (req.service === ME.id) {
          ts.target.server = { ...ts.target.server!, pairing: "unpaired", role: undefined };
        }
        break;
      case "devices.role": {
        const d = ts.devices!.find((x) => x.id === req.service)!;
        d.role = req.role ?? (d.role === "admin" ? "member" : "admin");
        bumpSet(ts);
        if (d.id === ME.id) ts.target.server = { ...ts.target.server!, role: d.role };
        break;
      }
    }
    emit(EVENT.changed, { target });
  }

  function apply(req: PlanRequest & { planSha256?: string }): { rid: string } {
    const ts = need(req.target);
    const id = rid();
    const subjectName = () => {
      try {
        return plan(req).serviceName;
      } catch {
        return req.service;
      }
    };
    const refuse = (e: string): never => {
      audit(req.target, { at: now().toISOString(), actor: ME.id, op: req.op, subject: req.service, subjectName: subjectName(), rid: id, planSha256: req.planSha256, outcome: "refused", refusal: e });
      throw new Error(e);
    };
    const p = plan(req);
    if (p.refused) refuse(`refused: ${p.refused}`);
    if (planHash(p) !== req.planSha256) refuse("plan-changed: Something changed since the plan was shown. Look at the new plan and allow it again.");
    if (busy.has(`${req.target}/${req.service}`)) refuse("busy: Another action is running for this service.");
    // The audit line is written before the action runs (section 4.3).
    audit(req.target, { at: now().toISOString(), actor: ME.id, op: req.op, subject: req.service, subjectName: p.serviceName, rid: id, planSha256: req.planSha256, outcome: "accepted" });
    if (isTrustOp(req.op)) {
      applyTrust(ts, req);
      return { rid: id };
    }
    const target = ts.target.id;
    const find = (sid: string) => ts.svcs.find((x) => x.id === sid);
    const s = find(req.service);
    switch (req.op) {
      case "install": {
        const e = entry(req.service)!;
        const v = version(req.service, req.version)!;
        const deps = e.depends.filter((d) => !find(d));
        void run(target, "install", req.service, [...deps.map((d) => `deps: Installing ${entry(d)!.name}`), `pull: Downloading ${v.image.ref}`, "verify: Checking the digest and signature", "volumes: Making volumes", "secrets: Generating passwords", "create: Creating the container", "start: Starting", "health: Waiting until healthy", ...(e.web ? ["route: Adding the route"] : [])], () => {
          for (const d of deps) ts.svcs.push(make(ts, d, version(d)!.version, { startedAt: now().toISOString() }));
          ts.svcs.push(make(ts, req.service, v.version, { startedAt: now().toISOString(), logs: logLines(req.service, 12) }));
        });
        break;
      }
      case "update": {
        const to = req.version ?? s!.available!;
        const fails = (entry(s!.id)?.["x-mock-fails-health"] ?? []).includes(to);
        const steps = [`pull: Downloading ${version(s!.id, to)!.image.ref}`, "verify: Checking the digest and signature", ...(s!.volumes.length ? ["backup: Backing up its data"] : []), `stop: Stopping ${s!.version}`, `create: Starting ${to}`, "health: Waiting until healthy"];
        s!.state = "updating";
        if (fails) {
          void run(target, "update", s!.id, [...steps, "rollback: Not healthy: going back"], () => {
            s!.state = "running";
            s!.logs.push({ at: now().toISOString(), stream: "stderr", text: `health check failed for ${to}: rolled back to ${s!.version}` });
            audit(target, { at: now().toISOString(), actor: "engine", actorName: ts.target.kind === "local" ? "The engine" : "The manager", op: "rollback", subject: s!.id, subjectName: s!.name, outcome: "accepted" });
            return { ok: false, error: `${to} did not get healthy in time.`, rolledBack: true };
          });
        } else
          void run(target, "update", s!.id, steps, () => {
            const v = version(s!.id, to)!;
            if (s!.volumes.length) s!.backups.unshift({ id: `b-${s!.id}-${Date.now()}`, at: now().toISOString(), version: s!.version, sizeBytes: 40_000_000, kind: "pre-update" });
            Object.assign(s!, { previous: s!.version, version: to, image: v.image, state: "running", health: "healthy", startedAt: now().toISOString() });
          });
        break;
      }
      case "rollback": {
        const to = s!.previous!;
        s!.state = "updating";
        void run(target, "rollback", s!.id, [`stop: Stopping ${s!.version}`, `start: Starting ${to} again`, "health: Waiting until healthy"], () => {
          Object.assign(s!, { version: to, previous: undefined, image: version(s!.id, to)!.image, state: "running", health: "healthy", startedAt: now().toISOString() });
        });
        break;
      }
      case "remove":
        void run(target, "remove", s!.id, ["stop: Stopping", "remove: Removing the container", ...(req.deleteData ? ["volumes: Deleting its data"] : [])], () => {
          ts.svcs.splice(ts.svcs.indexOf(s!), 1);
        });
        break;
      case "configure":
        void run(target, "configure", s!.id, ["create: Recreating with the new settings", "health: Waiting until healthy"], () => {
          for (const [k, val] of Object.entries(req.settings ?? {})) {
            const x = s!.settings.find((y) => y.key === k)!;
            if (x.secret) x.set = val.length > 0;
            else x.value = val;
          }
          s!.startedAt = now().toISOString();
        });
        break;
      case "backup.restore":
        void run(target, "backup.restore", s!.id, ["stop: Stopping", "restore: Restoring the data", "start: Starting", "health: Waiting until healthy"], () => {
          s!.startedAt = now().toISOString();
        });
        break;
    }
    return { rid: id };
  }

  // ---- "Add server" (section 5.3, pairing 4.2) ------------------------------------------------------------------------

  const probes = new Map<string, ServerProbe & { trusted: boolean; check?: ServerCheck }>();

  function probe(a: Record<string, unknown>): ServerProbe {
    const host = String(a.host ?? "").trim().toLowerCase();
    const user = String(a.user ?? "").trim();
    const port = Number(a.port ?? 22);
    if (!/^[a-z0-9]([a-z0-9.-]{0,251}[a-z0-9])?$/.test(host)) throw new Error("bad-address: Type the server's name or IP address, like home.example.net or 203.0.113.7.");
    if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error("bad-address: The port is a number from 1 to 65535.");
    if (!/^[a-z_][a-z0-9_.-]{0,31}$/i.test(user)) throw new Error("bad-address: Type the user BattalionOS logs in as, like deploy or root.");
    const dup = [...T.values()].find((t) => t.target.server?.host === host && t.target.server.port === port);
    if (dup) throw new Error(`already-added: ${dup.target.label} is already one of your targets.`);
    if (/offline|unreachable|\.invalid$/.test(host)) throw new Error(`unreachable: No answer from ${host}:${port}. Check the address and that SSH is open.`);
    if (user === "nobody") throw new Error(`auth-failed: ${host} did not accept this device's SSH key for ${user}. Add the key below to ~${user}/.ssh/authorized_keys.`);
    const p: ServerProbe = { probeId: `p-${probes.size + 1}`, host, port, user, hostKey: { alg: "ssh-ed25519", fingerprint: sshFingerprint(host) }, deviceSshKey: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGq9V2r6mFq0Zr1xYxkH8bS3t5Wm2nVt3o6vJcQe0Lh battalionos-this-pc" };
    probes.set(p.probeId, { ...p, trusted: false });
    return p;
  }

  function trust(a: Record<string, unknown>): ServerCheck {
    const p = probes.get(String(a.probeId ?? ""));
    if (!p) throw new Error("probe-gone: That connection is gone. Connect again.");
    if (a.fingerprint !== p.hostKey.fingerprint) throw new Error("host-key-changed: The server's host key is not the one you confirmed. Connect again and compare it.");
    p.trusted = true;
    const nodocker = p.host.includes("nodocker");
    p.check = { os: "Ubuntu 24.04", arch: "x86_64", memoryMb: 1987, diskFreeGb: 41, docker: nodocker ? null : "27.3.1", dockerAccess: !nodocker, forwarding: true, manager: p.host.includes("manual") ? "unpaired" : "none" };
    return p.check;
  }

  async function finish(a: Record<string, unknown>, via: "install" | "code"): Promise<ServerAdded> {
    const p = probes.get(String(a.probeId ?? ""));
    if (!p?.trusted || !p.check) throw new Error("probe-gone: Confirm the server's host key first.");
    const name = String(a.name ?? "").trim() || p.host.split(".")[0]!;
    if (via === "install") {
      if (!p.check.docker) throw new Error("no-docker: Docker is not installed on that server. Install Docker Engine there, then check again.");
      if (!p.check.dockerAccess) throw new Error(`no-docker-access: ${p.user} may not use Docker. Add it to the docker group, then check again.`);
      if (p.check.manager !== "none") throw new Error("manager-running: A manager already runs there. Pair with its code instead.");
    } else {
      const code = String(a.code ?? "").trim().toUpperCase();
      if (!PAIR_CODE.test(code)) throw new Error("bad-code: A pairing code is 16 letters and digits, like 7KQ2-M9XD-4TPA-H3WN.");
      if (code.startsWith("0000")) throw new Error("wrong-code: That code is wrong or already spent. Restart the manager with --new-pair-code for a fresh one.");
    }
    await sleep(stepMs * 2);
    let id = name.toLowerCase().replace(/[^a-z0-9-]+/g, "-").replace(/^-+|-+$/g, "") || "server";
    while (T.has(id)) id = `${id}-2`;
    const ts = addServer(id, name, { host: p.host, port: p.port, user: p.user, hostKeyFingerprint: p.hostKey.fingerprint, managerVersion: "0.1.0", pairing: "paired", role: "admin", lastSeen: now().toISOString() }, { engine: "Docker Engine", version: p.check.docker ?? "27.3.1", os: p.check.os, arch: p.check.arch, memoryMb: p.check.memoryMb }, true);
    ts.devices = [{ id: ME.id, name: ME.name, kind: "pc", role: "admin", fingerprint: ME.fingerprint, addedAt: now().toISOString(), addedBy: via === "install" ? "pinned at install" : "pairing code", lastSeen: now().toISOString() }];
    bumpSet(ts);
    audit(id, { at: now().toISOString(), actor: ME.id, op: "pair", subject: ME.id, subjectName: ME.name, outcome: "accepted" });
    probes.delete(p.probeId);
    const t = targets().find((x) => x.id === id)!;
    emit(EVENT.changed, { target: id });
    return { target: t, admin: { deviceId: ME.id, name: ME.name, fingerprint: ME.fingerprint }, setVersion: ts.devicesVersion, via };
  }

  /** CM-UI4: the plan of a manager update (the OS's `release_plan` rules: same version refused, older only when approved). */
  function managerPlan(a: Record<string, unknown>): PlannedManager {
    const ts = need(String(a.target ?? ""));
    if (ts.target.kind !== "ssh") throw new Error("bad_args: This PC has no cloud manager");
    if (!String(a.release ?? "").startsWith("file:")) throw new Error("bad_args: os_services_manager_plan needs a file: url");
    const rel = opts.managerRelease ?? { version: "0.2.0", signedAs: "SuperiorSoft manager release 0.2.0" };
    const from = ts.target.server?.managerVersion ?? null;
    if (from === rel.version) throw new Error(`up-to-date: the manager already runs ${rel.version}`);
    const older = from != null && newer(from, rel.version);
    if (older && a.downgrade !== true) throw new Error("downgrade: this release is older than the manager that runs; approve it as a downgrade to go back");
    const image = { ref: "ghcr.io/superiorsoft-llc/bos-cloud-manager", digest: `sha256:${digest(`manager-${rel.version}`)}` };
    const plan: ManagerPlan = {
      target: ts.target.id,
      fromVersion: from,
      toVersion: rel.version,
      downgrade: older,
      image,
      signedAs: rel.signedAs ?? null,
      warnings: older ? [{ level: "warn", code: "downgrade", text: "This goes back to an older manager than the one that runs." }] : [],
    };
    return { plan, planSha256: digest(canon({ downgrade: older, release: rel.version, image })) };
  }

  // ---- the call table ------------------------------------------------------------------------------------------------

  async function handle(cmd: string, a: Record<string, unknown>): Promise<unknown> {
    const target = String(a.target ?? "");
    const service = String(a.service ?? "");
    const svc = () => {
      const ts = need(target);
      const s = ts.svcs.find((x) => x.id === service);
      if (!s) throw new Error("not-installed: That service is not installed.");
      return { ts, s };
    };
    const view = (s: Svc): InstalledService => {
      const { volumes: _v, web: _w, logs: _l, backups: _b, ...rest } = s;
      return { ...rest, settings: s.settings.map((x) => (x.secret ? { ...x, value: "" } : { ...x })) };
    };
    switch (cmd) {
      case CMD.targets:
        return targets();
      case CMD.dockerStart: {
        // CM-A7: the OS starts Docker Desktop; it answers a moment later and the page hears "changed".
        if (!dockerOff) return { started: false, running: true };
        setTimeout(() => {
          dockerOff = false;
          emit(EVENT.changed, { target: LOCAL });
        }, stepMs);
        return { started: true, running: false };
      }
      case CMD.list:
        return need(target).svcs.map(view);
      case CMD.catalog: {
        need(target);
        const { all, rejected } = catalog();
        const entries: CatalogEntry[] = all.map(({ web: _w, volumes: _v, "x-mock-fails-health": _f, ...e }) => e);
        return { sources: sources.map((s) => ({ url: s.url, ok: true })), entries, rejected } satisfies Catalog;
      }
      case CMD.catalogProbe:
        return catalogProbe(String(a.url ?? ""));
      case CMD.catalogTrust: {
        // Only a key the catalog named and that verified it can be trusted (the engine checks the same).
        const k = Object.values(known).find((c) => c.signer?.keyId === a.keyId && c.signer?.publicKey && c.signer?.publicKey === a.publicKey);
        if (!k) throw new Error("catalog-untrusted-key: That key is not one this catalog was signed with.");
        trusted.add(String(a.keyId));
        return null;
      }
      case CMD.catalogAdd: {
        const url = String(a.url ?? "");
        const p = await catalogProbe(url);
        if (p.state === "refused") throw new Error(p.error);
        if (p.state === "untrusted") throw new Error("catalog-untrusted-key: This catalog is signed by a key you have not trusted.");
        if (p.state === "unsigned" && a.allowUnsigned !== true) throw new Error("catalog-unsigned: This catalog has no signature (.minisig), so it was not added.");
        const src = await readSource(url);
        sources.push({ url, raw: JSON.parse(src!.text) });
        for (const ts of T.values()) relink(ts);
        emit(EVENT.changed, { target: "" });
        return null;
      }
      case CMD.logs: {
        const { s } = svc();
        const tail = Math.max(1, Math.min(Number(a.tail ?? 200), 1000));
        return s.logs.slice(-tail);
      }
      case CMD.backups:
        return svc().s.backups;
      case CMD.backupRun: {
        const { s } = svc();
        if (busy.has(`${target}/${s.id}`)) throw new Error("busy: Another action is running for this service.");
        if (!s.volumes.length) throw new Error("nothing-to-back-up: This service keeps no data.");
        void run(target, "backup.run", s.id, ["dump: Taking a consistent copy", "write: Writing the snapshot"], () => {
          s.backups.unshift({ id: `b-${s.id}-${Date.now()}`, at: now().toISOString(), version: s.version, sizeBytes: 30_000_000 + s.backups.length * 1_200_000, kind: "manual" });
        });
        return null;
      }
      case CMD.plan: {
        const p = plan(a as unknown as PlanRequest);
        return { plan: p, planSha256: planHash(p) } satisfies PlannedOp;
      }
      case CMD.apply:
        return apply(a as unknown as PlanRequest & { planSha256?: string });
      case CMD.restart:
      case CMD.stop:
      case CMD.start: {
        const { s } = svc();
        if (busy.has(`${target}/${s.id}`)) throw new Error("busy: Another action is running for this service.");
        if (cmd === CMD.stop) {
          Object.assign(s, { state: "stopped", health: "none", memoryMb: 0 });
          emit(EVENT.changed, { target });
          return null;
        }
        s.state = "starting";
        s.health = "starting";
        void run(target, "restart", s.id, ["start: Starting", "health: Waiting until healthy"], () => {
          Object.assign(s, { state: "running", health: "healthy", memoryMb: Math.round((s.memoryLimitMb ?? 256) * 0.4), startedAt: now().toISOString() });
          s.logs.push({ at: now().toISOString(), stream: "stdout", text: "started" });
        });
        return null;
      }
      case CMD.serverProbe:
        return probe(a);
      case CMD.serverTrust:
        return trust(a);
      case CMD.serverInstall:
        return finish(a, "install");
      case CMD.serverPair:
        return finish(a, "code");
      case CMD.adoptable:
        return need(target).adoptable.map((c) => ({ ...c, mounts: c.mounts.map((x) => ({ ...x })) }));
      case CMD.audit: {
        if (a.side === "device") {
          const entries = [...deviceLog].reverse();
          return { entries, chain: checkChain(deviceLog) } satisfies AuditLog;
        }
        const ts = need(target);
        return { entries: [...ts.audit].reverse(), chain: checkChain(ts.audit) } satisfies AuditLog;
      }
      case CMD.devices: {
        const ts = need(target);
        if (!ts.devices) throw new Error("not-a-server: This PC has no device set; devices belong to servers.");
        return { devices: ts.devices.map((d) => ({ ...d })), version: ts.devicesVersion, setHash: ts.setHash, me: ME.id } satisfies DeviceSet;
      }
      case CMD.devicesKnown:
        return KNOWN.map((k) => ({ ...k }));
      case CMD.serverRemove: {
        const ts = T.get(target);
        if (!ts || ts.target.kind !== "ssh") throw new Error("bad_args: This PC is not a server");
        T.delete(target);
        emit(EVENT.changed, { target: "" });
        return { removed: true };
      }
      case CMD.managerPlan:
        return managerPlan(a);
      case CMD.managerUpdate: {
        const planned = managerPlan(a);
        if (planned.planSha256 !== a.planSha256) throw new Error("plan-changed: the release file or the manager changed since the plan was shown; look at the new plan");
        const ts = need(target);
        ts.target.server = { ...ts.target.server!, managerVersion: planned.plan.toVersion };
        audit(target, { at: now().toISOString(), actor: ME.id, op: "manager.update", subject: "battalion-cloud-manager", subjectName: `manager ${planned.plan.toVersion}`, planSha256: planned.planSha256, outcome: "accepted" });
        emit(EVENT.changed, { target: "" });
        return { phase: "handover", version: planned.plan.toVersion };
      }
      default:
        throw new Error(`${cmd}: the OS does not serve that call`);
    }
  }

  return {
    async send(cmd, args) {
      if (opts.latencyMs) await sleep(opts.latencyMs);
      return handle(cmd, args ?? {});
    },
    listen(fn) {
      listeners.add(fn);
      return () => void listeners.delete(fn);
    },
    state: (target = LOCAL) => st(target)?.svcs ?? [],
    /** Tests: flip Docker Desktop on or off. */
    setDockerOff: (v) => void (dockerOff = v),
    /** Tests: a server goes off or comes back. */
    setOnline: (target, v) => {
      const ts = st(target);
      if (ts) ts.target.online = v;
    },
  };
}

/** Semver-ish compare (lives in the store, which views read; re-exported for the mock's callers). */
export { newer };
