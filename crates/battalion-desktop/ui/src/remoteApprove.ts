// SPDX-License-Identifier: MPL-2.0
// REMOTE-APPROVE-1: approve or decline personal app installs and updates from the paired phone. The PC side (Settings > Your
// phone: the per-phone switch and the audit list; the prompt closing with "Approved from <phone>") and the phone side (the
// approval sheet a `pc.approval` notice opens; OS-APPROVE-REMOTE-1: every kind of request, not only installs). Every value comes from the host; the phone's decision is signed by the host
// (its own OS device key), never here.
import type { ActionOffer, NetOriginRequest } from "./os";

/** One request of the PC as the phone's sheet shows it (`os_pc_approvals`): an install or update, or (OS-APPROVE-REMOTE-1) an
 * agent's app action (`action`: `version` is the action, `args` the exact arguments, `plan` the app's plan) or a capability
 * grant (`grant`, such as a connection to a server). */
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
  kind: "new" | "update" | "action" | "grant" | (string & {});
  from?: string | null;
  permissions: string[];
  addedPermissions: string[];
  removedPermissions: string[];
  sha256: string;
  at: number;
  expiresAt?: number;
  title?: string;
  args?: unknown;
  plan?: unknown;
  planError?: string | null;
  planPending?: boolean;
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

// ---- OS-APPROVE-REMOTE-1: every kind of PC approval on the phone ----------------------------------------------------------

/** An install or update (the REMOTE-APPROVE-1 sheet); anything else is an app request. */
export const isInstall = (r: Pick<PcApproval, "kind">): boolean => r.kind === "new" || r.kind === "update";

/** An action request as the PC's own action prompt reads it (ActionPrompt.tsx), so the phone shows the same text. */
export function actionOfferOf(r: PcApproval): ActionOffer {
  const hasPlan = r.plan !== undefined && r.plan !== null;
  return {
    rid: r.rid,
    id: r.appId,
    name: r.name,
    icon: null,
    action: r.version,
    title: r.title || r.version,
    write: true,
    agent: r.agent,
    args: r.args ?? null,
    previewAction: r.planPending || hasPlan || r.planError ? "plan" : null,
    preview: hasPlan ? r.plan : undefined,
    previewError: r.planError ?? null,
  };
}

/** A grant request as the PC's origin sheet reads it (NetOriginSheet.tsx). */
export function originRequestOf(r: PcApproval): NetOriginRequest {
  const a = (r.args ?? {}) as { origin?: string; localNet?: boolean; insecure?: boolean; reason?: string | null };
  return { rid: r.rid, id: r.appId, name: r.name, origin: String(a.origin ?? ""), localNet: !!a.localNet, insecure: !!a.insecure, reason: a.reason ?? null };
}

/** The sheet's title for any kind. */
export function requestTitle(r: PcApproval): string {
  if (isInstall(r)) return sheetTitle(r);
  if (r.kind === "action") return `${r.title || r.version} in ${r.name}?`;
  if (r.kind === "grant" && r.version === "net.request_origin") return `${r.name} wants to connect to a server`;
  return `${r.name}: ${r.title || r.version}?`;
}

/** One line of the phone's Approvals list. */
export function listLine(r: PcApproval): string {
  if (isInstall(r)) return `${r.kind === "update" ? "Update" : "Install"} ${r.name} ${r.version}`;
  if (r.kind === "action") return `${r.title || r.version} in ${r.name} (${r.agent})`;
  return `${r.name}: ${r.title || r.version}`;
}

/** After the tap, for any kind. */
export function requestSentText(r: PcApproval, approve: boolean, pcName: string): string {
  if (isInstall(r)) return sentText(approve, r.name, pcName);
  if (r.kind === "action") return approve ? `Allowed. ${pcName} hands it to ${r.name} now.` : `Declined. ${r.name} is never asked.`;
  return approve ? `Allowed on ${pcName}.` : `Not allowed. ${pcName} tells ${r.name}.`;
}

/** The line under a paired phone's "Approve app requests from this phone" switch. */
export function requestsHint(d: { approveRequests?: boolean; hasKey?: boolean }): string {
  if (d.approveRequests === false) return "Off: agents' app requests and plans wait for you on this PC.";
  if (!d.hasKey) return "On. Open BattalionOS on the phone once so it can sign its answers.";
  return "On: agents' app actions, Services plans and connection requests also go to this phone, with the exact details.";
}
