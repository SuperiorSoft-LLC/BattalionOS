// SPDX-License-Identifier: Apache-2.0
// The mock Services engine: a Transport that answers the `os_services_*` calls (src/api.ts CMD) the way CLOUD-MANAGER.md
// section 3.1 says the real engine will, so the page is built and tested against the real call shapes before slice A7 lands.
// It holds This PC's state in memory, reads its catalog from a file (fixtures/catalog.json, the "Catalog: from a file" rule),
// makes plans with a hash, refuses an apply whose plan changed, runs applies step by step with progress events, and rolls
// an update back on its own when the new version fails its health check. Nothing here talks to Docker.
import type { Transport } from "@battalionos/app-api";
import { CMD, EVENT } from "../api";
import type {
  Backup,
  Catalog,
  CatalogEntry,
  CatalogVersion,
  InstalledService,
  LogLine,
  OpDone,
  Plan,
  PlanChange,
  PlannedOp,
  PlanRequest,
  PlanWarning,
  Progress,
  Setting,
  Target,
} from "../types";
import fileCatalog from "../../fixtures/catalog.json";

export const LOCAL = "this-pc";

export interface MockOptions {
  /** ms per apply step (tests pass 0). */
  stepMs?: number;
  /** ms before each answer (shows the loading states). */
  latencyMs?: number;
  /** Docker Desktop is not running: This PC is listed but not reachable. */
  dockerOff?: boolean;
  /** Start with nothing installed. */
  empty?: boolean;
  /** The catalog file to read (default fixtures/catalog.json). */
  catalog?: unknown;
  /** The clock (tests pin it). */
  now?: () => Date;
  /** "Add catalog file…" in a plain browser: the file's text, or null when cancelled. */
  pickCatalogText?: () => Promise<string | null>;
}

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

/** A stable JSON (sorted keys) and a 256-bit hex digest of it. The mock's stand-in for canonical JSON + sha256 (slice A1). */
export function planHash(plan: Plan): string {
  const canon = (v: unknown): string =>
    Array.isArray(v) ? `[${v.map(canon).join(",")}]` : v && typeof v === "object" ? `{${Object.keys(v as object).sort().map((k) => `${JSON.stringify(k)}:${canon((v as Record<string, unknown>)[k])}`).join(",")}}` : JSON.stringify(v);
  const s = canon(plan);
  let out = "";
  for (let seed = 0; seed < 8; seed++) {
    let h = (0x811c9dc5 ^ seed) >>> 0;
    for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 0x01000193) >>> 0;
    out += h.toString(16).padStart(8, "0");
  }
  return out;
}

const mb = (n: number) => (n >= 1024 ? `${(n / 1024).toFixed(1)} GB` : `${n} MB`);

export function mockEngine(opts: MockOptions = {}): Transport & { state(): Svc[] } {
  const stepMs = opts.stepMs ?? 450;
  const now = opts.now ?? (() => new Date());
  const listeners = new Set<(m: Record<string, unknown>) => void>();
  const emit = (event: string, body: object) => listeners.forEach((l) => l({ bos: 1, event, ...body }));
  const sources: { url: string; raw: unknown }[] = [{ url: "file:///BattalionOS/services/catalog/preview.json", raw: opts.catalog ?? fileCatalog }];
  const busy = new Set<string>();
  let dockerOff = opts.dockerOff ?? false;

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

  const make = (id: string, v: string, extra: Partial<Svc> = {}): Svc => {
    const e = entry(id)!;
    const cv = version(id, v)!;
    const settings: Setting[] =
      id === "starbase"
        ? [
            { key: "SITE_NAME", label: "Site name", value: "My site" },
            { key: "PUBLIC_URL", label: "Public address", value: "https://starbase.localhost", hint: "Where people reach the site." },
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
      url: e.web ? `https://${id}.localhost` : undefined,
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

  const svcs: Svc[] = opts.empty
    ? []
    : [
        make("caddy", "2.8.4"),
        make("postgres", "17.0", { backups: [{ id: "b-postgres-1", at: ago(60 * 24 * 2), version: "17.0", sizeBytes: 18_400_000, kind: "manual" }] }),
        make("starbase", "1.0.0", { previous: undefined, backups: [{ id: "b-starbase-1", at: ago(60 * 24 * 2), version: "1.0.0", sizeBytes: 52_700_000, kind: "manual" }] }),
      ];
  const relink = () => {
    for (const s of svcs) s.usedBy = svcs.filter((o) => o.depends.includes(s.id)).map((o) => o.id);
    for (const s of svcs) {
      const latest = version(s.id);
      s.available = latest && latest.version !== s.version && newer(latest.version, s.version) ? latest.version : undefined;
    }
  };
  relink();
  const find = (id: string) => svcs.find((s) => s.id === id);
  const usedMb = () => svcs.reduce((n, s) => n + (s.memoryLimitMb ?? s.memoryMb), 0);

  const view = (s: Svc): InstalledService => {
    const { volumes: _v, web: _w, logs: _l, backups: _b, ...rest } = s;
    return { ...rest, settings: s.settings.map((x) => (x.secret ? { ...x, value: "" } : { ...x })) };
  };

  const targets = (): Target[] => [
    dockerOff
      ? { id: LOCAL, label: "This PC", kind: "local", reachable: false, reason: "Docker Desktop is not running." }
      : { id: LOCAL, label: "This PC", kind: "local", reachable: true, runtime: { engine: "Docker Desktop", version: "4.37.1", os: "linux (WSL 2)", arch: "x86_64", memoryMb: TOTAL_MB } },
    { id: "servers", label: "Your servers", kind: "ssh", reachable: false, comingSoon: true },
  ];

  function plan(req: PlanRequest): Plan {
    if (req.target !== LOCAL) throw new Error("unknown-target: That target is not set up on this device.");
    if (dockerOff) throw new Error("runtime-down: Docker Desktop is not running.");
    const free = TOTAL_MB - usedMb();
    const warnings: PlanWarning[] = [];
    const changes: PlanChange[] = [];
    const s = find(req.service);
    const base = { op: req.op, target: req.target, service: req.service } as const;
    const imgWarn = (v: CatalogVersion) => {
      if (!v.image.signedBy) warnings.push({ level: "warn", text: "This image is not signed by its publisher. The digest is pinned, so it cannot change under you." });
    };
    switch (req.op) {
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
        changes.push({ kind: "create", text: `Start container bos-${req.service}`, detail: e.web ? `Reachable at https://${req.service}.localhost` : "Internal: other services only" });
        if (e.web) changes.push({ kind: "route", text: `Route https://${req.service}.localhost through Caddy` });
        imgWarn(v);
        const fits = need <= free;
        if (!fits) warnings.push({ level: "danger", text: `Needs ${mb(need)} but ${mb(free)} is free. It may run slowly or be stopped by Docker.` });
        return { ...base, serviceName: e.name, toVersion: v.version, changes, images, memory: { needMb: need, freeMb: free, fits }, warnings };
      }
      case "update":
      case "rollback": {
        if (!s) throw new Error("not-installed: That service is not installed.");
        const to = req.op === "update" ? (req.version ?? s.available) : s.previous;
        if (!to) throw new Error(req.op === "update" ? "up-to-date: There is no newer version." : "no-previous: There is no earlier version to go back to.");
        const v = version(s.id, to);
        if (!v) throw new Error("not-in-catalog: That version is not in any catalog.");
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
        return { ...base, serviceName: s.name, fromVersion: s.version, toVersion: to, changes, images: req.op === "update" ? [v.image] : [], memory: { needMb: need, freeMb: free, fits: need <= free }, warnings };
      }
      case "remove": {
        if (!s) throw new Error("not-installed: That service is not installed.");
        const refused = s.usedBy.length ? `${s.usedBy.map((u) => find(u)?.name ?? u).join(", ")} depend${s.usedBy.length === 1 ? "s" : ""} on ${s.name}. Remove ${s.usedBy.length === 1 ? "it" : "them"} first.` : undefined;
        changes.push({ kind: "remove", text: `Stop and remove container bos-${s.id}` });
        if (s.web) changes.push({ kind: "route", text: `Remove the route https://${s.id}.localhost` });
        for (const vol of s.volumes)
          changes.push(req.deleteData ? { kind: "volume", text: `Delete volume bos-${s.id}-${vol}`, detail: "Its data is gone for good.", destructive: true } : { kind: "volume", text: `Keep volume bos-${s.id}-${vol}`, detail: "Install it again to get the data back." });
        if (req.deleteData && s.volumes.length) warnings.push({ level: "danger", text: `All of ${s.name}'s data is deleted. Backups are kept.` });
        return { ...base, serviceName: s.name, fromVersion: s.version, changes, images: [], memory: { needMb: 0, freeMb: free, fits: true }, warnings, ...(refused ? { refused } : {}) };
      }
      case "configure": {
        if (!s) throw new Error("not-installed: That service is not installed.");
        const set = req.settings ?? {};
        for (const [k, val] of Object.entries(set)) {
          const st = s.settings.find((x) => x.key === k);
          if (!st) throw new Error(`unknown-setting: ${k} is not a setting of ${s.name}.`);
          changes.push({ kind: "config", text: st.secret ? `Set ${st.label} (sealed)` : `${st.label}: ${st.value || "(empty)"} → ${val || "(empty)"}` });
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

  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  async function run(op: Progress["op"], service: string, steps: string[], body: () => { ok: boolean; error?: string; rolledBack?: boolean } | void) {
    busy.add(service);
    try {
      for (let i = 0; i < steps.length; i++) {
        const p: Progress = { target: LOCAL, service, op, step: steps[i]!.split(":")[0]!, text: steps[i]!.split(":").slice(1).join(":").trim() || steps[i]!, percent: Math.round(((i + 1) / (steps.length + 1)) * 100) };
        emit(EVENT.progress, p);
        await sleep(stepMs);
      }
      const r = body() ?? { ok: true };
      relink();
      const done: OpDone = { target: LOCAL, service, op, ...r };
      emit(EVENT.done, done);
    } finally {
      busy.delete(service);
      emit(EVENT.changed, { target: LOCAL });
    }
  }

  function apply(req: PlanRequest & { planSha256?: string }): { rid: string } {
    const p = plan(req);
    if (p.refused) throw new Error(`refused: ${p.refused}`);
    if (planHash(p) !== req.planSha256) throw new Error("plan-changed: Something changed since the plan was shown. Look at the new plan and allow it again.");
    if (busy.has(req.service)) throw new Error("busy: Another action is running for this service.");
    const rid = `r-${Math.random().toString(36).slice(2, 10)}`;
    const s = find(req.service);
    switch (req.op) {
      case "install": {
        const e = entry(req.service)!;
        const v = version(req.service, req.version)!;
        const deps = e.depends.filter((d) => !find(d));
        void run("install", req.service, [...deps.map((d) => `deps: Installing ${entry(d)!.name}`), `pull: Downloading ${v.image.ref}`, "verify: Checking the digest and signature", "volumes: Making volumes", "secrets: Generating passwords", "create: Creating the container", "start: Starting", "health: Waiting until healthy", ...(e.web ? ["route: Adding the route"] : [])], () => {
          for (const d of deps) svcs.push(make(d, version(d)!.version, { startedAt: now().toISOString() }));
          svcs.push(make(req.service, v.version, { startedAt: now().toISOString(), logs: logLines(req.service, 12) }));
        });
        break;
      }
      case "update": {
        const to = req.version ?? s!.available!;
        const fails = (entry(s!.id)?.["x-mock-fails-health"] ?? []).includes(to);
        const steps = [`pull: Downloading ${version(s!.id, to)!.image.ref}`, "verify: Checking the digest and signature", ...(s!.volumes.length ? ["backup: Backing up its data"] : []), `stop: Stopping ${s!.version}`, `create: Starting ${to}`, "health: Waiting until healthy"];
        s!.state = "updating";
        if (fails) {
          void run("update", s!.id, [...steps, "rollback: Not healthy: going back"], () => {
            s!.state = "running";
            s!.logs.push({ at: now().toISOString(), stream: "stderr", text: `health check failed for ${to}: rolled back to ${s!.version}` });
            return { ok: false, error: `${to} did not get healthy in time.`, rolledBack: true };
          });
        } else
          void run("update", s!.id, steps, () => {
            const v = version(s!.id, to)!;
            if (s!.volumes.length) s!.backups.unshift({ id: `b-${s!.id}-${Date.now()}`, at: now().toISOString(), version: s!.version, sizeBytes: 40_000_000, kind: "pre-update" });
            Object.assign(s!, { previous: s!.version, version: to, image: v.image, state: "running", health: "healthy", startedAt: now().toISOString() });
          });
        break;
      }
      case "rollback": {
        const to = s!.previous!;
        s!.state = "updating";
        void run("rollback", s!.id, [`stop: Stopping ${s!.version}`, `start: Starting ${to} again`, "health: Waiting until healthy"], () => {
          Object.assign(s!, { version: to, previous: undefined, image: version(s!.id, to)!.image, state: "running", health: "healthy", startedAt: now().toISOString() });
        });
        break;
      }
      case "remove":
        void run("remove", s!.id, ["stop: Stopping", "remove: Removing the container", ...(req.deleteData ? ["volumes: Deleting its data"] : [])], () => {
          svcs.splice(svcs.indexOf(s!), 1);
        });
        break;
      case "configure":
        void run("configure", s!.id, ["create: Recreating with the new settings", "health: Waiting until healthy"], () => {
          for (const [k, val] of Object.entries(req.settings ?? {})) {
            const st = s!.settings.find((x) => x.key === k)!;
            if (st.secret) st.set = val.length > 0;
            else st.value = val;
          }
          s!.startedAt = now().toISOString();
        });
        break;
      case "backup.restore":
        void run("backup.restore", s!.id, ["stop: Stopping", "restore: Restoring the data", "start: Starting", "health: Waiting until healthy"], () => {
          s!.startedAt = now().toISOString();
        });
        break;
    }
    return { rid };
  }

  async function handle(cmd: string, a: Record<string, unknown>): Promise<unknown> {
    const target = String(a.target ?? "");
    const service = String(a.service ?? "");
    const need = () => {
      if (target !== LOCAL) throw new Error("unknown-target: That target is not set up on this device.");
      if (dockerOff) throw new Error("runtime-down: Docker Desktop is not running.");
    };
    const svc = () => {
      need();
      const s = find(service);
      if (!s) throw new Error("not-installed: That service is not installed.");
      return s;
    };
    switch (cmd) {
      case CMD.targets:
        return targets();
      case CMD.list:
        need();
        return svcs.map(view);
      case CMD.catalog: {
        need();
        const { all, rejected } = catalog();
        const entries: CatalogEntry[] = all.map(({ web: _w, volumes: _v, "x-mock-fails-health": _f, ...e }) => e);
        return { sources: sources.map((s) => ({ url: s.url, ok: true })), entries, rejected } satisfies Catalog;
      }
      case CMD.catalogAdd: {
        const text = opts.pickCatalogText ? await opts.pickCatalogText() : null;
        if (text == null) return null;
        let raw: unknown;
        try {
          raw = JSON.parse(text);
        } catch {
          throw new Error("bad-catalog: That file is not JSON.");
        }
        if (readCatalog(raw, String(a.url)).entries.length === 0) throw new Error("bad-catalog: That file lists no service this OS can read.");
        sources.push({ url: String(a.url ?? "file:///picked.json"), raw });
        relink();
        emit(EVENT.changed, { target: LOCAL });
        return null;
      }
      case CMD.logs: {
        const s = svc();
        const tail = Math.max(1, Math.min(Number(a.tail ?? 200), 1000));
        return s.logs.slice(-tail);
      }
      case CMD.backups:
        return svc().backups;
      case CMD.backupRun: {
        const s = svc();
        if (busy.has(s.id)) throw new Error("busy: Another action is running for this service.");
        if (!s.volumes.length) throw new Error("nothing-to-back-up: This service keeps no data.");
        void run("backup.run", s.id, ["dump: Taking a consistent copy", "write: Writing the snapshot"], () => {
          s.backups.unshift({ id: `b-${s.id}-${Date.now()}`, at: now().toISOString(), version: s.version, sizeBytes: 30_000_000 + s.backups.length * 1_200_000, kind: "manual" });
        });
        return null;
      }
      case CMD.plan: {
        const p = plan(a as unknown as PlanRequest);
        return { plan: p, planSha256: planHash(p) } satisfies PlannedOp;
      }
      case CMD.apply:
        need();
        return apply(a as unknown as PlanRequest & { planSha256?: string });
      case CMD.restart:
      case CMD.stop:
      case CMD.start: {
        const s = svc();
        if (busy.has(s.id)) throw new Error("busy: Another action is running for this service.");
        const op = "restart" as const;
        if (cmd === CMD.stop) {
          Object.assign(s, { state: "stopped", health: "none", memoryMb: 0 });
          emit(EVENT.changed, { target: LOCAL });
          return null;
        }
        s.state = "starting";
        s.health = "starting";
        void run(op, s.id, ["start: Starting", "health: Waiting until healthy"], () => {
          Object.assign(s, { state: "running", health: "healthy", memoryMb: Math.round((s.memoryLimitMb ?? 256) * 0.4), startedAt: now().toISOString() });
          s.logs.push({ at: now().toISOString(), stream: "stdout", text: "started" });
        });
        return null;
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
    state: () => svcs,
    /** Tests: flip Docker Desktop on or off. */
    ...{ setDockerOff: (v: boolean) => void (dockerOff = v) },
  };
}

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
