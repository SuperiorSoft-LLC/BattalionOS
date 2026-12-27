// SPDX-License-Identifier: MPL-2.0
// CAL-AGENT-1: the words of an app action's approval prompt. Pure, so they are tested without a window. Generic: the OS names no
// action; it shows the app's own title for it and the exact arguments the agent sent.
import type { PlanPreview, PlanWarning } from "../../../../packages/app-api/src/actions.gen";
import type { ActionOffer } from "./os";

export const actionTitle = (o: ActionOffer): string => `${o.title} in ${o.name}?`;

export const actionLine = (o: ActionOffer): string => `${o.agent} asks ${o.name} to: ${o.title}. Nothing changes until you allow it.`;

/** The items one approval covers: the longest list among the arguments (a week of shifts = 7 items), else 1. */
export function itemCount(args: unknown): number {
  if (Array.isArray(args)) return Math.max(args.length, 1);
  if (args && typeof args === "object") {
    const lists = Object.values(args as Record<string, unknown>).filter(Array.isArray) as unknown[][];
    if (lists.length) return Math.max(1, ...lists.map((l) => l.length));
  }
  return 1;
}

/** One line of an argument value: text as it is, the rest as JSON. */
export const valueText = (v: unknown): string => (typeof v === "string" ? v : JSON.stringify(v));

/** The arguments as rows a person reads: each item of a list is one row of `key: value` pairs; plain fields are one row each. */
export function argRows(args: unknown): { label: string; fields: [string, string][] }[] {
  const fieldsOf = (v: unknown): [string, string][] =>
    v && typeof v === "object" && !Array.isArray(v) ? Object.entries(v as Record<string, unknown>).map(([k, x]) => [k, valueText(x)]) : [["value", valueText(v)]];
  if (Array.isArray(args)) return args.map((v, i) => ({ label: `#${i + 1}`, fields: fieldsOf(v) }));
  if (!args || typeof args !== "object") return args == null ? [] : [{ label: "", fields: [["value", valueText(args)]] }];
  const rows: { label: string; fields: [string, string][] }[] = [];
  const plain: [string, string][] = [];
  for (const [k, v] of Object.entries(args as Record<string, unknown>)) {
    if (Array.isArray(v)) v.forEach((x, i) => rows.push({ label: `${k} #${i + 1}`, fields: fieldsOf(x) }));
    else plain.push([k, valueText(v)]);
  }
  return plain.length ? [{ label: "", fields: plain }, ...rows] : rows;
}

export const allowLabel = (o: ActionOffer): string => {
  const n = itemCount(o.args);
  return n > 1 ? `Allow all ${n}` : "Allow";
};

// ---- CM-UI2: the plan an app answers for a write (its manifest `preview` action), shown on the prompt ----

/** Where the plan of a write stands: no preview declared, coming, in, refused by the app, or the app could not answer it. */
export type PlanState = "none" | "loading" | "ready" | "refused" | "failed";

const text = (v: unknown): string | undefined => (typeof v === "string" && v.trim() ? v : undefined);
const num = (v: unknown): number => (typeof v === "number" && Number.isFinite(v) ? v : 0);
const list = (v: unknown): Record<string, unknown>[] => (Array.isArray(v) ? v.filter((x): x is Record<string, unknown> => !!x && typeof x === "object") : []);
const LEVELS = ["info", "warn", "danger"] as const;

/** The plan as the prompt draws it. The app sent it, so it is read field by field: unknown fields are dropped, a bad item is left
 *  out, never thrown on. `null` = not a plan object. */
export function planOf(v: unknown): Required<Pick<PlanPreview, "changes" | "warnings" | "images">> & Pick<PlanPreview, "summary" | "refused" | "memory"> | null {
  if (!v || typeof v !== "object" || Array.isArray(v)) return null;
  const p = v as Record<string, unknown>;
  const m = p.memory && typeof p.memory === "object" ? (p.memory as Record<string, unknown>) : null;
  return {
    summary: text(p.summary),
    refused: text(p.refused),
    changes: list(p.changes).flatMap((c) => (text(c.text) ? [{ text: c.text as string, kind: text(c.kind), detail: text(c.detail), destructive: c.destructive === true }] : [])),
    warnings: list(p.warnings).flatMap((w) => (text(w.text) ? [{ text: w.text as string, level: LEVELS.includes(w.level as never) ? (w.level as PlanWarning["level"]) : "info" }] : [])),
    images: list(p.images).flatMap((im) => (text(im.ref) ? [{ ref: im.ref as string, digest: text(im.digest), signedBy: text(im.signedBy) }] : [])),
    memory: m && num(m.needMb) > 0 ? { needMb: num(m.needMb), freeMb: num(m.freeMb), fits: m.fits === true } : undefined,
  };
}

export type Plan = NonNullable<ReturnType<typeof planOf>>;

export function planState(o: ActionOffer): PlanState {
  if (!o.previewAction) return "none";
  if (o.previewError) return "failed";
  if (o.preview === undefined || o.preview === null) return "loading";
  return planOf(o.preview)?.refused ? "refused" : "ready";
}

/** Allow is offered unless the plan is still coming or the app refuses it (a refused plan has only Decline). */
export const allowOffered = (o: ActionOffer): boolean => planState(o) !== "refused";
export const allowReady = (o: ActionOffer): boolean => allowOffered(o) && planState(o) !== "loading";

/** ALWAYS-ALLOW-1: "Always allow" is offered next to Allow: the OS allows a rule for this action and the plan loses no data. */
export const alwaysOffered = (o: ActionOffer): boolean => o.alwaysOk === true && allowReady(o) && !allowDestructive(o);

/** The plan loses or overwrites data (a red step): Allow is drawn as destructive. */
export const allowDestructive = (o: ActionOffer): boolean => !!planOf(o.preview)?.changes.some((c) => c.destructive);

/** A size in MB as a person reads it (512 MB, 1.5 GB). */
export const megabytes = (mb: number): string => (mb >= 1024 ? `${(mb / 1024).toFixed(mb % 1024 === 0 ? 0 : 1)} GB` : `${Math.round(mb)} MB`);

/** The share of free memory the plan needs, 0..100 (100 when nothing is free). */
export const memoryShare = (m: { needMb: number; freeMb: number }): number => (m.freeMb > 0 ? Math.min(100, Math.round((m.needMb / m.freeMb) * 100)) : 100);

/** A long image digest, shortened for a row (the full one is the tooltip). */
export const shortDigest = (d: string): string => (d.length > 20 ? `${d.slice(0, 19)}…${d.slice(-6)}` : d);
