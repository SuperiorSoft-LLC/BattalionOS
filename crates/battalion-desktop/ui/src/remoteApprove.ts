// SPDX-License-Identifier: MPL-2.0
// REMOTE-APPROVE-1: approve or decline personal app installs and updates from the paired phone. The PC side (Settings > Your
// phone: the per-phone switch and the audit list; the prompt closing with "Approved from <phone>") and the phone side (the
// approval sheet a `pc.approval` notice opens). Every value comes from the host; the phone's decision is signed by the host
// (its own OS device key), never here.

/** One install request as the phone's sheet shows it (`os_pc_approvals`). */
export interface PcApproval {
  pc: string;
  pcName: string;
  rid: string;
  appId: string;
  name: string;
  /** COLL-SYNC-2: titles of the collections the app declares. */
  uses?: string[];
  agent: string;
  version: string;
  kind: "new" | "update";
  from?: string | null;
  permissions: string[];
  addedPermissions: string[];
  removedPermissions: string[];
  sha256: string;
  at: number;
}

export interface PcApprovals {
  enabled: string[];
  requests: PcApproval[];
}

/** One line of the PC's audit log (`os_pc_repo_approvals`). */
export interface ApprovalAudit {
  at: number;
  rid: string;
  appId: string;
  version: string;
  decision: string;
  by: "phone" | "pc";
  deviceId: string;
  deviceName: string;
  outcome: string;
  detail?: string;
}

/** `os://personal-answered`: a phone answered a PC prompt. */
export interface RemoteAnswered {
  rid: string;
  id: string;
  state: string;
  by: string;
  message: string;
}

/** The notice on the PC after a phone answered: "Approved from Pixel: ...". */
export function remoteAnswerText(e: RemoteAnswered): { text: string; tone: "ok" | "danger" } {
  const by = e.by || "your phone";
  if (e.state === "approved") return { text: `Approved from ${by}: ${e.message}`, tone: "ok" };
  if (e.state === "declined") return { text: `Declined from ${by}: ${e.message}`, tone: "ok" };
  return { text: `${by} answered, but: ${e.message}`, tone: "danger" };
}

/** The line under a paired phone's "Approve installs from this phone" switch. */
export function approveHint(d: { approveInstalls?: boolean; hasKey?: boolean }): string {
  if (!d.approveInstalls) return "Off: install requests wait for you on this PC.";
  if (!d.hasKey) return "On. Open BattalionOS on the phone once so it can sign its answers.";
  return "On: install and update requests also go to this phone. New apps and new permissions always need a tap.";
}

/** One audit line, as Settings lists it. */
export function auditText(e: ApprovalAudit): string {
  const who = e.by === "pc" ? "this PC" : e.deviceName || "a phone";
  const what = `${e.appId || e.rid}${e.version ? ` ${e.version}` : ""}`;
  const o = e.outcome;
  if (o === "offered") return `${what}: sent to ${e.detail ?? "your phones"}`;
  if (o === "accepted") return `${what}: ${e.decision === "approve" ? "approved" : "declined"} on ${who}`;
  if (o === "installed") return `${what}: installed (approved on ${who})`;
  if (o === "declined") return `${what}: declined on ${who}, nothing installed`;
  if (o.startsWith("refused:")) return `${what}: answer from ${who} refused (${o.slice(8).replace(/-/g, " ")})`;
  if (o.startsWith("dropped:")) return `${what}: answer from ${who} dropped (${o.slice(8) === "revoked" ? "phone revoked" : "switch turned off"})`;
  return `${what}: ${o} (${who})`;
}

/** The permissions the sheet lists: all of them for a new app, only the change for an update (`personal.ts` describes each). */
export function permissionDiff(r: Pick<PcApproval, "kind" | "permissions" | "addedPermissions" | "removedPermissions">): { asks: string[]; removed: string[] } {
  return r.kind === "new" ? { asks: r.permissions, removed: [] } : { asks: r.addedPermissions, removed: r.removedPermissions };
}

/** The sheet's title. */
export const sheetTitle = (r: Pick<PcApproval, "kind" | "name" | "version" | "from">): string =>
  r.kind === "update" ? `Update ${r.name} ${r.from ? `${r.from} → ` : ""}${r.version}?` : `Install ${r.name} ${r.version}?`;

/** After the tap. */
export const sentText = (approve: boolean, name: string, pcName: string): string =>
  approve ? `Approved. ${pcName} installs ${name} now; it shows in Your PC in a moment.` : `Declined. ${pcName} installs nothing.`;
