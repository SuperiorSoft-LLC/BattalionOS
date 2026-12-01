// SPDX-License-Identifier: MPL-2.0
// CAL-AGENT-1: the words of an app action's approval prompt. Pure, so they are tested without a window. Generic: the OS names no
// action; it shows the app's own title for it and the exact arguments the agent sent.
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
