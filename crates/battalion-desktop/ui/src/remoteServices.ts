// SPDX-License-Identifier: MPL-2.0
// CM-B8: approve the PC's server changes from the paired phone. The phone's plan sheet (a `pc.services` notice opens it) shows
// the plan the PC's Services app made for a server this phone manages; Approve is signed by the host with this phone's own
// device key and relayed by the PC to the server's manager. Every value comes from the host; nothing is signed here.

/** One server change as the phone's sheet shows it (`os_pc_services`). */
export interface PcServicesRequest {
  pc: string;
  pcName: string;
  rid: string;
  target: string;
  targetName: string;
  instanceId: string;
  op: string;
  subject: string;
  planSha256: string;
  title: string;
  lines: string[];
  at: number;
  /** This phone's id and role on that server. */
  deviceId: string;
  role: "admin" | "member";
}

export interface PcServices {
  enabled: string[];
  requests: PcServicesRequest[];
}

/** The op as the sheet names it. */
export function opText(op: string): string {
  const words: Record<string, string> = {
    install: "Install",
    update: "Update",
    rollback: "Roll back",
    remove: "Remove",
    configure: "Change settings of",
    "backup.restore": "Restore a backup of",
    adopt: "Manage",
    release: "Stop managing",
    "devices.add": "Add a device to",
    "devices.remove": "Remove a device from",
    "devices.role": "Change a device's role on",
    "manager.update": "Update the manager of",
  };
  return words[op] ?? op;
}

/** The sheet's title. */
export const servicesTitle = (r: Pick<PcServicesRequest, "title" | "targetName">): string => `${r.title} on ${r.targetName}?`;

/** The short fingerprint of the plan the phone signs (the first 12 hex of planSha256, grouped). */
export const planFingerprint = (sha: string): string => (sha.slice(0, 12).match(/.{1,4}/g) ?? []).join(" ");

/** After the tap. */
export const servicesSentText = (approve: boolean, r: Pick<PcServicesRequest, "targetName" | "pcName">): string =>
  approve ? `Approved. ${r.pcName} sends it to ${r.targetName}; the server checks this phone's signature before it acts.` : `Declined. Nothing changes on ${r.targetName}.`;
