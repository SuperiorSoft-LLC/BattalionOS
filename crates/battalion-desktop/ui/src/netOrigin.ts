// SPDX-License-Identifier: MPL-2.0
// OS-GAP-NET-1: the words and rules of the OS's own origin prompt ("<app> wants to connect to <origin>") and of Settings' list of
// allowed origins. Pure, so they are tested without a window; NetOriginSheet.tsx draws them, useNetOrigins.ts owns the queue.
import type { NetGrant, NetOriginRequest } from "./os";

/** The sheet's title. */
export const originTitle = (r: NetOriginRequest): string => `${r.name} wants to connect to a server`;

/** The warnings the person must accept before Allow works: a local network address, a connection that is not encrypted. */
export function originWarnings(r: Pick<NetOriginRequest, "localNet" | "insecure">): string[] {
  const w: string[] = [];
  if (r.localNet) w.push("This is an address on this computer or your local network. Allow it only if you run this server yourself or trust it.");
  if (r.insecure) w.push("This connection is not encrypted (http). Anyone on the network between you and the server can read and change what is sent, passwords included.");
  return w;
}

/** Allow works at once for a public https origin; with a warning, only once the person ticked "I understand". */
export const allowReady = (r: Pick<NetOriginRequest, "localNet" | "insecure">, accepted: boolean): boolean => originWarnings(r).length === 0 || accepted;

/** A grant's kind in words (Settings). */
export function grantLabel(g: Pick<NetGrant, "localNet" | "insecure">): string {
  const parts = [g.localNet ? "local network" : null, g.insecure ? "not encrypted" : null].filter((p): p is string => !!p);
  return parts.length ? parts.join(", ") : "encrypted";
}

/** The waiting requests after the host's event: a new one is added once (by rid); an answer or a timeout removes it. */
export function addRequest(q: readonly NetOriginRequest[], r: NetOriginRequest): NetOriginRequest[] {
  return q.some((x) => x.rid === r.rid) ? [...q] : [...q, r];
}
export const dropRequest = (q: readonly NetOriginRequest[], rid: string): NetOriginRequest[] => q.filter((x) => x.rid !== rid);
