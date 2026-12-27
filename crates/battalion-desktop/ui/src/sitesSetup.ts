// SPDX-License-Identifier: MPL-2.0
// SERVER-SETUP-1 (docs/pairing.md section 13): "Set up this server for sites" on a paired computer's row. The OS's `setup` capability
// is generic (check, install from that computer's catalogs, turn on an app-served capability, one call of it); this file is the
// one place that says what "ready for sites" means: the Services app, its `services` capability, Docker answering Services, ports
// 80 and 443 for the sites' edge, the keystore Services keeps site keys in, and a public address. The checklist is plain words.

import { errorCode, errorText } from "./peers";
import { SITES } from "./sites";
import { bring, type UpdateCall, type UpdateJob, type UpdateState } from "./peerUpdates";

export { SITES };

/** `os_setup_check` (crates/battalion-host/src/peersetup.rs). */
export interface SetupCheck {
  name: string;
  os: string;
  arch: string;
  apps: { id: string; installed: boolean; version?: string }[];
  ports: { port: number; inUse?: boolean }[];
  keystore: { exists: boolean; unlocked: boolean };
  publicUrl: string;
  /** SERVER-READY-1: what a domain must point at to reach it (an older server does not say). */
  publicAddresses?: string[];
  /** SERVER-SETUP-2: the domain of the installer's front (it holds 80/443 until the edge takes them over), when there is one. */
  front?: string | null;
  grants: Record<string, { on: boolean; write: boolean }>;
}

/** The one call the sheet makes: `os_peer_setup {id, step, ...}`. */
export type SetupCall = (id: string, step: "check" | "install" | "grant" | "call", fields?: Record<string, unknown>) => Promise<unknown>;

/** The probe's outcome: Services answered (its list of services there), or why not. */
export type Probe = { ok: true; services: { id: string; edge?: unknown; role?: string }[] } | { ok: false; text: string } | null;

export type ItemState = "ok" | "todo" | "warn" | "fail";
export interface Item {
  key: "services" | "grant" | "public" | "docker" | "ports" | "keystore" | "address";
  state: ItemState;
  text: string;
}

/** Private, loopback or link-local: a domain on the internet cannot point at it. */
export function isPrivateHost(host: string): boolean {
  const h = host.replace(/^\[|\]$/g, "").toLowerCase();
  if (!h || h === "localhost" || h.endsWith(".localhost") || h.endsWith(".local") || h.endsWith(".internal") || h.endsWith(".test")) return true;
  const m = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(h);
  if (m) {
    const [a, b] = [Number(m[1]), Number(m[2])];
    return a === 10 || a === 127 || a === 0 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 169 && b === 254) || (a === 100 && b >= 64 && b <= 127);
  }
  return h === "::1" || h.startsWith("fc") || h.startsWith("fd") || h.startsWith("fe80");
}

function hostOf(url: string | null | undefined): string | null {
  if (!url) return null;
  try {
    return new URL(url).hostname;
  } catch {
    return null;
  }
}

/** The checklist from what the server said (`check`), what its Services said (`probe`) and the pairing's address. */
export function checklist(name: string, check: SetupCheck, probe: Probe, pairingUrl: string | null, set: SitesState = null): Item[] {
  const items: Item[] = [];
  const app = check.apps.find((a) => a.id === SITES.app);
  items.push(app?.installed
    ? { key: "services", state: "ok", text: `${SITES.appName} is installed on ${name}${app.version ? ` (${app.version})` : ""}.` }
    : { key: "services", state: "todo", text: `${SITES.appName} is not installed on ${name} yet.` });
  const g = check.grants[SITES.capability];
  items.push(g?.on
    ? { key: "grant", state: "ok", text: `This computer may manage sites on ${name}${g.write ? "" : " (look only: changes are off there)"}.` }
    : { key: "grant", state: "todo", text: `${name} does not let this computer manage its sites yet.` });
  if (set) items.push(publicLeft(check, set)
    ? { key: "public", state: "todo", text: `The sites of ${name} are not open to the internet yet: the setup was not finished.` }
    : { key: "public", state: "ok", text: `The sites of ${name} are open to the internet, with https.` });
  if (!probe) items.push({ key: "docker", state: "todo", text: `Docker on ${name}: asked once ${SITES.appName} is installed and allowed.` });
  else if (probe.ok) items.push({ key: "docker", state: "ok", text: `Docker answers ${SITES.appName} on ${name}.` });
  else items.push({ key: "docker", state: "fail", text: `Docker does not answer on ${name}: ${probe.text} Install and start Docker there (the server installer does it: sudo sh install.sh), then check again.` });
  const edge = probe && probe.ok && probe.services.some((s) => s.edge !== undefined || s.role === "edge");
  const used = check.ports.filter((p) => p.inUse).map((p) => p.port);
  const unknown = check.ports.some((p) => p.inUse === undefined);
  if (used.length && edge) items.push({ key: "ports", state: "ok", text: `Ports ${used.join(" and ")} are held by the sites' edge (Caddy) of ${SITES.appName}.` });
  else if (used.length && check.front) items.push({ key: "ports", state: "ok", text: `Ports ${used.join(" and ")} hold ${name}'s own https address (the installer's front): ${SITES.appName}'s edge takes them over, with the same address.` });
  // PAIR-FIX-1: Services is there but has not been asked yet (not allowed): the ports are most likely its own web server's. Never tell
  // anyone to stop it; once allowed, Services says whether it is.
  else if (used.length && app?.installed && !probe) items.push({ key: "ports", state: "warn", text: `Ports ${used.join(" and ")} are in use on ${name}. If sites already run there, that is ${SITES.appName}' own web server (Caddy): leave it running. This is checked once ${SITES.appName} is allowed.` });
  else if (used.length) items.push({ key: "ports", state: "fail", text: `Port${used.length > 1 ? "s" : ""} ${used.join(" and ")} ${used.length > 1 ? "are" : "is"} in use by another program on ${name}. The sites' edge needs ${SITES.ports.join(" and ")}: stop that program there.` });
  else if (unknown) items.push({ key: "ports", state: "warn", text: `Whether ports ${SITES.ports.join(" and ")} are free on ${name} is not known (${check.os}).` });
  else items.push({ key: "ports", state: "ok", text: `Ports ${SITES.ports.join(" and ")} are free on ${name}.` });
  items.push(check.keystore.unlocked
    ? { key: "keystore", state: "ok", text: `The keystore on ${name} is unlocked (${SITES.appName} keeps site keys there). It locks again after a restart or when it is not used for a while: ${name} then takes no backups by itself until you unlock it. This computer tells you when that happens.` }
    : { key: "keystore", state: "todo", text: `${check.keystore.exists ? "Unlock" : "Create"} the keystore on ${name}: open its desktop (Start > Computers), then Settings > Keystore. ${SITES.appName} keeps site keys there.` });
  const addr = check.publicUrl || pairingUrl;
  const host = hostOf(addr);
  const ips = check.publicAddresses ?? [];
  if (ips.length) items.push({ key: "address", state: "ok", text: `Public address: ${ips.join(", ")}. Point your domain's DNS at it.` });
  else if (!host) items.push({ key: "address", state: "warn", text: `${name} has no address set for others to reach it. A domain needs this server's public address in its DNS.` });
  else if (isPrivateHost(host)) items.push({ key: "address", state: "warn", text: `${host} is a private address: only this network reaches it. A domain on the internet needs ${name}'s public address in its DNS.` });
  else items.push({ key: "address", state: "ok", text: `Public address: ${host}. Point your domain's DNS at it.` });
  return items;
}

/** Ready for sites: nothing to do and nothing failed (warnings are said, not blocking). */
export function ready(items: Item[]): boolean {
  return items.every((i) => i.state === "ok" || i.state === "warn");
}

/** A refusal from the server, in plain words. */
export function setupRefusal(name: string, e: unknown): string {
  const text = errorText(e).replace(/\s*\[[a-z_]+\]\s*$/, "");
  switch (errorCode(e)) {
    case "permission":
      return `${name} does not let this computer set it up: ${text}.`;
    case "unreachable":
    case "timeout":
      return `${name} did not answer. Check that it is on and its link is Online, then try again.`;
    case "unsupported":
      return `${name} runs an older BattalionOS that cannot be set up from here. Update it, then try again.`;
    case "not_found":
      return `${text}. Add the catalog that has ${SITES.appName} for a Linux server to this computer's Armory or to ${name}'s, then try again.`;
    default:
      return text;
  }
}

async function probe(call: SetupCall, id: string): Promise<Probe> {
  try {
    const v = await call(id, "call", { cmd: SITES.probe.cmd, args: SITES.probe.args });
    const list = Array.isArray(v) ? v : Array.isArray((v as { services?: unknown })?.services) ? (v as { services: unknown[] }).services : [];
    return { ok: true, services: list as { id: string }[] };
  } catch (e) {
    return { ok: false, text: errorText(e).replace(/\s*\[[a-z_]+\]\s*$/, "").replace(/\.?$/, ".") };
  }
}

/** Read the state: the server's check, and (once Services is there and allowed) the Docker probe. */
export async function inspect(call: SetupCall, id: string, name: string, pairingUrl: string | null): Promise<{ check: SetupCheck; items: Item[] }> {
  const check = (await call(id, "check", { apps: [SITES.app], ports: [...SITES.ports] })) as SetupCheck;
  const can = check.apps.some((a) => a.id === SITES.app && a.installed) && !!check.grants[SITES.capability]?.on;
  const p = can ? await probe(call, id) : null;
  return { check, items: checklist(name, check, p, pairingUrl, can ? await sitesState(call, id) : null) };
}

/** SETUP-GAP-1: what the last steps set on the server; null: not known (an older Services, or it did not answer). */
export type SitesState = { servesPublic: boolean; publicAddresses: string[] } | null;

async function sitesState(call: SetupCall, id: string): Promise<SitesState> {
  try {
    const v = (await call(id, "call", { cmd: SITES.state.cmd, args: SITES.state.args })) as { servesPublic?: unknown; publicAddresses?: unknown } | null;
    if (typeof v?.servesPublic !== "boolean") return null;
    return { servesPublic: v.servesPublic, publicAddresses: Array.isArray(v.publicAddresses) ? (v.publicAddresses as string[]) : [] };
  } catch {
    return null;
  }
}

const publicLeft = (check: SetupCheck, set: NonNullable<SitesState>): boolean =>
  !set.servesPublic || (set.publicAddresses.length === 0 && !!check.publicAddresses?.length);

/** SETUP-GAP-1: "Set up for sites" was begun on this server and broke off, at whichever step: the app without the permission, the
 *  permission without the app, or both with the public side not set. A desktop or phone is never set up for sites, and what cannot
 *  be known is not called unfinished. */
export async function unfinished(call: SetupCall, id: string): Promise<boolean> {
  const check = (await call(id, "check", { apps: [SITES.app], ports: [] })) as SetupCheck;
  if (check.os !== "linux") return false;
  const app = !!check.apps?.some((a) => a.id === SITES.app && a.installed);
  const allowed = !!check.grants?.[SITES.capability]?.on;
  if (app !== allowed) return true;
  const set = app ? await sitesState(call, id) : null;
  return !!set && publicLeft(check, set);
}

/** The "Set up" button, from wherever the last one stopped: each step looks at what is there and can run again. `ask`: the owner has
 *  to allow it first ([`allowSites`] does the rest). */
export async function setUpSites(call: SetupCall, id: string, name: string, url: string | null, check: SetupCheck, update?: UpdateCall, onJob?: (j: UpdateJob) => void, onInstalled?: () => void): Promise<{ state: { check: SetupCheck; items: Item[] }; ask: boolean }> {
  await installApp(call, id, check, update, onJob);
  onInstalled?.();
  const state = await inspect(call, id, name, url);
  // The grant is the owner's to give: asked every time, never assumed.
  if (!state.check.grants[SITES.capability]?.on) return { state, ask: true };
  await publicEdge(call, id, state.check.publicUrl || url, state.check.publicAddresses);
  return { state: await inspect(call, id, name, url), ask: false };
}

/** Install Services there when missing (the owner pressed "Set up"). PEER-UPDATE-1: this computer sends the newest one its own
 *  catalogs have for that server (signed; the server checks it); without one, the server installs it from its own catalogs. */
export async function installApp(call: SetupCall, id: string, check: SetupCheck, update?: UpdateCall, onJob: (j: UpdateJob) => void = () => {}, everyMs?: number): Promise<void> {
  if (check.apps.some((a) => a.id === SITES.app && a.installed)) return;
  if (update) {
    // An older server, or one that takes no updates from here, still installs from its own catalogs.
    const s = (await update(id, "state", { apps: [SITES.app], check: true }).catch(() => null)) as UpdateState | null;
    if (s?.apps?.some((a) => a.id === SITES.app && a.offer)) {
      await bring(update, id, SITES.app, onJob, everyMs);
      return;
    }
  }
  await call(id, "install", { app: SITES.app });
}

/** Turn on `services` (with changes) for this computer there, then set its edge to serve the public: only after the owner said yes
 *  in the sheet. */
export async function allowSites(call: SetupCall, id: string, address?: string | null, known?: string[]): Promise<void> {
  await call(id, "grant", { capability: SITES.capability, write: true });
  await publicEdge(call, id, address, known);
}

/** The server's public IP when its address is one (domains must point at it); null for a name or a private address. */
export function publicIp(address: string | null | undefined): string | null {
  const host = hostOf(address)?.replace(/^\[|\]$/g, "") ?? null;
  if (!host || isPrivateHost(host)) return null;
  return /^\d+\.\d+\.\d+\.\d+$/.test(host) || host.includes(":") ? host : null;
}

/** Services there serves its sites to the internet (automatic HTTPS, edge on 80/443), and connected domains must point at its
 *  public address: the ones the server says it has (`known`, SERVER-READY-1), else the address it is paired at when that is a public IP.
 *  Without one Services could only name 127.0.0.1 in the DNS records it shows. Setting the same value again is harmless. */
export async function publicEdge(call: SetupCall, id: string, address?: string | null, known: string[] = []): Promise<void> {
  for (const s of SITES.publicEdge) await call(id, "call", { cmd: s.cmd, args: s.args });
  const ip = publicIp(address);
  const value = known.length ? known : ip ? [ip] : [];
  if (value.length) await call(id, "call", { cmd: "os_services_settings_set", args: { target: "this-pc", key: "publicAddresses", value } });
}

/** SETUP-GAP-1: the row's words while the setup is not finished. */
export const unfinishedText = (name: string): string => `${name} is not fully set up for sites. Press Finish setup before you make a site there.`;
