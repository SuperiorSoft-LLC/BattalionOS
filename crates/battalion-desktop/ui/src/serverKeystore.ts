// SPDX-License-Identifier: MPL-2.0
// SERVER-READY-1: a server runs alone, and its keystore locks itself (a restart, an update, not used for a while). Its sites go on, and
// SERVER-UNATTENDED-1: so do its backups and its sites' keys, once the keystore was unlocked with a Services that can do that (from
// here it cannot be told whether it was, so the words name it). What a person does there waits: changing a site. So it is said where the owner looks: on the server's row in Settings > Paired computers, as a notice on the paired desktop, and on the server's own
// desktop. Nothing here unlocks anything: the passphrase is typed on the server's desktop only.
import { useEffect, useRef, useState } from "react";
import type { OsNoticeIn } from "./os";
import type { PeersApi } from "./peers";
import { SITES, type SetupCall, type SetupCheck } from "./sitesSetup";

/** How often a paired server is asked (one small call over the link). */
export const KEYSTORE_ASK_MS = 5 * 60_000;
/** The notice's route: a click opens Settings. */
export const ROUTE_SETTINGS = "settings";

/** Changing the sites waits for this keystore: there is one, it is locked, and Services keeps its keys in it. */
export const keystoreWaits = (c: Pick<SetupCheck, "keystore" | "apps">): boolean => c.keystore.exists && !c.keystore.unlocked && c.apps.some((a) => a.id === SITES.app && a.installed);

/** What waits and what does not, in the row's words. */
export const waitsText = (name: string): string =>
  `The keystore on ${name} is locked. Until you unlock it, you cannot edit what its sites say, add a site or restore a backup there. The sites, their https certificates and their backups go on; after an update of Services, backups may need you to unlock it once. Unlock it on its desktop: Start > Computers > ${name}, then the lock at the bottom right.`;

/** The notice, for a paired server or (`null`) the server this desktop is. One per server: its tag replaces the last one. */
export function waitsNotice(id: string | null, name: string): OsNoticeIn {
  return {
    id: "", app: name, tag: `keystore-${id ?? "own"}`, route: ROUTE_SETTINGS,
    title: "Its sites cannot be edited until its keystore is unlocked",
    text: id === null ? "Click the lock at the bottom right. The sites and their backups go on meanwhile." : `Unlock it on its desktop: Start > Computers > ${name}. The sites and their backups go on meanwhile.`,
  };
}

/** The check of one paired computer; null when it does not answer or does not let this one look. */
async function ask(call: SetupCall, id: string): Promise<SetupCheck | null> {
  return call(id, "check", { apps: [SITES.app], ports: [] }).then((c) => c as SetupCheck, () => null);
}

/** The online servers this computer is paired with and whether work waits there; a server that did not answer is left out. */
export async function lookAtServers(api: Pick<PeersApi, "list" | "setup">): Promise<{ id: string; name: string; waits: boolean }[]> {
  if (!api.setup) return [];
  const peers = (await api.list().catch(() => null))?.peers.filter((p) => p.side === "dialer" && p.status === "online") ?? [];
  const call = api.setup.bind(api);
  const all = await Promise.all(peers.map(async (p) => ({ p, c: await ask(call, p.id) })));
  return all.flatMap(({ p, c }) => (c ? [{ id: p.id, name: p.name, waits: keystoreWaits(c) }] : []));
}

/** Which notices to post and to take back, given who was told before: once per time it locks, so a dismissed one stays away. */
export function tell(told: ReadonlySet<string>, seen: { id: string; waits: boolean }[]): { post: string[]; retract: string[] } {
  return { post: seen.filter((s) => s.waits && !told.has(s.id)).map((s) => s.id), retract: seen.filter((s) => !s.waits && told.has(s.id)).map((s) => s.id) };
}

/** The notices on this desktop. `own`: this desktop is a server's and its own keystore waits (null: not known yet, or no server). */
export function useServerKeystores(api: PeersApi | undefined, own: boolean | null, post: (n: OsNoticeIn) => void, retract: (tag: string) => void, everyMs = KEYSTORE_ASK_MS): void {
  const told = useRef(new Set<string>());
  useEffect(() => {
    if (!api?.setup) return;
    let live = true;
    const look = () => void lookAtServers(api).then((seen) => {
      if (!live) return;
      const t = tell(told.current, seen);
      for (const id of t.post) (told.current.add(id), post(waitsNotice(id, seen.find((s) => s.id === id)!.name)));
      for (const id of t.retract) (told.current.delete(id), retract(waitsNotice(id, "").tag!));
    });
    look();
    const timer = setInterval(look, everyMs);
    return () => (void (live = false), clearInterval(timer));
  }, [api, post, retract, everyMs]);
  useEffect(() => {
    if (own === null) return;
    if (own) post(waitsNotice(null, "This server"));
    else retract(waitsNotice(null, "").tag!);
  }, [own, post, retract]);
}

/** Whether work waits on the paired computer `id` (its row), asked when the row shows and every `everyMs`. */
export function useWaits(call: SetupCall | undefined, id: string, everyMs = 30_000): boolean {
  const [waits, setWaits] = useState(false);
  useEffect(() => {
    if (!call) return;
    let live = true;
    const look = () => void ask(call, id).then((c) => live && c && setWaits(keystoreWaits(c)));
    look();
    const t = setInterval(look, everyMs);
    return () => (void (live = false), clearInterval(t));
  }, [call, id, everyMs]);
  return waits;
}
