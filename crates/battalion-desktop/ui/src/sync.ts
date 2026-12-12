// SPDX-License-Identifier: MPL-2.0
// COLL-SYNC-7: Settings > Sync, the phone's consent sheet and the pick sheet. This file is the pure part (types, texts, the field
// diff, the pick request); the calls are `os_sync_*` (sync_cmds.rs) and nothing is kept here. Generic: no app names; every
// title and label comes from the host (the apps' declarations and each collection's collection.json).

export type SyncSide = "phone" | "pc";

/** One link of this device to a paired PC (`pcsync::LinkView`). */
export interface SyncLink {
  pc: string; pcName: string; slug: string; title: string;
  pcSpeaks: boolean | null; consent: string; appId: string; state: string; message: string | null;
  lastSync: number | null; failures: number; conflicts: number;
}
/** One paired phone's consent for one collection, on the PC. */
export interface SyncConsent { deviceId: string; deviceName: string; slug: string; title: string; state: string; records: number; at: number }
/** COLL-SYNC-9: a collection whose one-time migration kept records that still need a pick (the pick sheet's `peer` is "migration"). */
export interface MigrationPick { peer: string; slug: string; title: string; conflicts: number }
/** SYNC-LIVE-1: one paired device on the Connections list: its OS version (client string), last seen, what it is doing now. */
export interface SyncConnection { id: string; name: string; client: string | null; lastSeen: number | null; doing: string | null }
/** SYNC-LIVE-1: one line of logs/sync.log. */
export interface SyncLogLine { at: number; device: string; slug: string; kind: "pull" | "push" | "conflict" | "error"; detail: string }
export interface SyncStatus { enabled?: boolean; connections?: SyncConnection[]; log?: SyncLogLine[]; phone: SyncLink[]; pc: { share: boolean; consents: SyncConsent[] }; migrations: unknown; migrationPicks?: MigrationPick[] }
/** One record that needs a pick: both versions whole, and the field labels of collection.json. */
export interface SyncConflict { id: string; mine: Record<string, unknown> | null; theirs: Record<string, unknown> | null; labels: Record<string, string> }
export interface SyncDeleted { id: string; values: Record<string, unknown> | null }
export interface SyncSheetEntry { pc: string; pcName: string; slug: string; title: string; appId: string; text: string }
export type Pick = "this" | "other" | "both" | "fields";
export type FieldSide = "this" | "other";

export interface SyncApi {
  status(): Promise<SyncStatus>;
  setShare(on: boolean): Promise<unknown>;
  set(side: SyncSide, device: string, slug: string, on: boolean, appId?: string): Promise<{ state: string }>;
  consent(pc: string, slug: string, appId: string, allow: boolean): Promise<{ state: string }>;
  sheet(appId: string, appName: string): Promise<SyncSheetEntry[]>;
  now(slug?: string): Promise<number>;
  conflicts(peer: string, slug: string): Promise<SyncConflict[]>;
  resolve(peer: string, slug: string, id: string, pick: Pick, fields?: Record<string, FieldSide>): Promise<{ copy: string | null }>;
  deleted(slug: string): Promise<SyncDeleted[]>;
  restore(slug: string, id: string): Promise<unknown>;
}

export const OLD_PC_TEXT = "Update BattalionOS on your PC to sync";
export const SHARE_LABEL = "Sync app data with my phone";
export const SHARE_HINT = "Off: no collection is served to any phone. Your records and their history stay on both devices.";

/** The title of the pick notice, and of the sheet it opens. */
export const needPickText = (n: number, noun = "record") => `${n} ${noun}${n === 1 ? "" : "s"} need${n === 1 ? "s" : ""} a pick`;

export const phoneConsentText = (app: string, title: string, pc: string) => `${app} wants your PC's ${title}. Sync ${title} with ${pc}?`;
export const pcConsentText = (device: string, title: string, records: number) => `${device} wants to sync your ${title} (${records} record${records === 1 ? "" : "s"}).`;

/** "Last sync 5 min ago", "Never synced". */
export function lastSyncText(at: number | null | undefined, now: number): string {
  if (!at) return "Never synced";
  const s = Math.max(0, Math.round((now - at) / 1000));
  if (s < 60) return "Last sync just now";
  if (s < 3600) return `Last sync ${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `Last sync ${Math.floor(s / 3600)} h ago`;
  return `Last sync ${Math.floor(s / 86400)} d ago`;
}

/** Is a collection syncing right now: on (granted or waiting for the PC's answer). */
export const linkOn = (l: Pick2<SyncLink, "consent">) => l.consent === "granted" || l.consent === "pending";
type Pick2<T, K extends keyof T> = { [P in K]: T[P] };
export const consentOn = (c: Pick2<SyncConsent, "state">) => c.state === "granted";

/** The one line under a phone link: why it is idle, or what the last round did. */
export function linkLine(l: SyncLink, now: number): string {
  if (l.pcSpeaks === false || l.state === "old-pc") return OLD_PC_TEXT;
  if (l.consent === "pending") return "Waiting for your PC to allow it";
  if (l.consent === "declined") return "Your PC declined; turn it on to ask again";
  if (l.consent === "off") return "Off. Both copies stay";
  if (l.consent === "not-now" || l.consent === "") return "Not syncing";
  return l.message ?? lastSyncText(l.lastSync, now);
}

/** The field keys of a record pair, `id` aside, in a stable order: the keys of this device's version first. */
export function fieldKeys(c: SyncConflict): string[] {
  const keys: string[] = [];
  for (const side of [c.mine, c.theirs]) for (const k of Object.keys(side ?? {})) if (k !== "id" && !keys.includes(k)) keys.push(k);
  return keys;
}
const same = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);
/** One row of the side by side view: the label, both values as text, and whether the two differ. */
export interface FieldRow { key: string; label: string; mine: string; theirs: string; changed: boolean }
export const valueText = (v: unknown): string => (v === undefined || v === null ? "" : typeof v === "string" ? v : JSON.stringify(v));
export function fieldRows(c: SyncConflict): FieldRow[] {
  return fieldKeys(c).map((key) => {
    const m = c.mine?.[key];
    const t = c.theirs?.[key];
    return { key, label: c.labels[key] ?? key, mine: valueText(m), theirs: valueText(t), changed: !same(m, t) };
  });
}
/** A record's name in a list: its title-ish field, else its id. */
export const recordName = (v: Record<string, unknown> | null | undefined, id: string): string => {
  for (const k of ["title", "name", "label", "summary"]) if (typeof v?.[k] === "string" && v[k]) return v[k] as string;
  return id;
};

/** The four choices of the pick sheet (DESIGN 3.4), in order. */
export const PICK_CHOICES: { pick: Pick; label: string; hint: string }[] = [
  { pick: "this", label: "Keep this one", hint: "This device's version stays; the other is kept in history." },
  { pick: "other", label: "Keep the other", hint: "The other device's version replaces it; this one is kept in history." },
  { pick: "both", label: "Keep both", hint: "This version stays; the other becomes a new record." },
  { pick: "fields", label: "Pick per field", hint: "Choose, field by field, which side's value to keep." },
];

/** The per-field choice as sent: only the fields the person moved to the other side (a field not named keeps this device's). */
export function fieldPicks(rows: FieldRow[], chosen: Record<string, FieldSide>): Record<string, FieldSide> {
  const out: Record<string, FieldSide> = {};
  for (const r of rows) if (r.changed) out[r.key] = chosen[r.key] ?? "this";
  return out;
}

/** The pick-sheet call for a choice. */
export function pickCall(c: SyncConflict, peer: string, slug: string, pick: Pick, chosen: Record<string, FieldSide> = {}): [string, string, string, Pick, Record<string, FieldSide> | undefined] {
  return [peer, slug, c.id, pick, pick === "fields" ? fieldPicks(fieldRows(c), chosen) : undefined];
}

/** The total that needs a pick on this device, for the notice "N need a pick". */
export const totalConflicts = (s: SyncStatus): number => s.phone.reduce((n, l) => n + l.conflicts, 0) + (s.migrationPicks ?? []).reduce((n, m) => n + m.conflicts, 0);

/** "online" within two minutes of the last request, else "last seen 5 min ago" / "never seen". */
export function seenText(at: number | null | undefined, now: number): string {
  if (!at) return "never seen";
  const s = Math.max(0, Math.round((now - at) / 1000));
  if (s < 120) return "online";
  if (s < 3600) return `last seen ${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `last seen ${Math.floor(s / 3600)} h ago`;
  return `last seen ${Math.floor(s / 86400)} d ago`;
}
