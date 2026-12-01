// SPDX-License-Identifier: MPL-2.0
// PCREPO-3: the PC side of "Share My apps with my phone" in desktop Settings. The host owns the state (os_pc_repo_* commands,
// PCREPO-1/2); this file holds the wire types and the pure text the Settings section shows, so it is tested without a window.
import qrcode from "qrcode-generator";

/** `os_pc_repo_status` / `os_pc_repo_set` / `os_pc_repo_reset` (battalion-host pcrepo::Status). */
export interface PcRepoStatus {
  enabled: boolean;
  lan: boolean;
  port: number;
  listening: string | null;
  error: string | null;
  certPin: string | null;
  publisherKey: string | null;
  devices: number;
  pairCodeUntil: number | null;
}

/** `os_pc_repo_pair` (pcrepo::PairOffer): the QR payload, the one-time code and its expiry (ms since the epoch). */
export interface PcRepoPairOffer {
  payload: string;
  code: string;
  expiresAt: number;
  endpoints: string[];
  certPin: string;
  publisherKey: string;
  name: string;
}

/** `os_pc_repo_devices` (pcrepo::DeviceView). */
export interface PcRepoDevice {
  id: string;
  name: string;
  pairedAt: number;
  lastSeen: number | null;
}

/** What the Settings section calls; the host implements it in os.ts. */
export interface PcRepoApi {
  status(): Promise<PcRepoStatus>;
  set(enabled: boolean, lan: boolean): Promise<PcRepoStatus>;
  pair(): Promise<PcRepoPairOffer>;
  pairCancel(): Promise<void>;
  devices(): Promise<PcRepoDevice[]>;
  revoke(deviceId: string): Promise<boolean>;
  reset(): Promise<PcRepoStatus>;
}

/** The status line under the switch: off, listening (address and port), or why it is not listening. */
export function statusLine(s: PcRepoStatus): { tone: "off" | "ok" | "error"; text: string } {
  if (!s.enabled) return { tone: "off", text: "Off. Nothing is listening." };
  if (s.error) return { tone: "error", text: `Not listening on port ${s.port}: ${s.error}` };
  if (s.listening) return { tone: "ok", text: `Listening on ${s.listening}${s["lan"] ? " (home network)" : " (this PC only)"}` };
  return { tone: "error", text: `Not listening on port ${s.port}` };
}

/** The pairing countdown, "m:ss", never below 0:00. */
export function countdown(expiresAt: number, now: number): string {
  const s = Math.max(0, Math.ceil((expiresAt - now) / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

/** A date for the device list ("Mar 3, 2026"); null is "never". */
export function dateText(ms: number | null | undefined): string {
  if (!ms) return "never";
  return new Date(ms).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

/** The QR code of `text` as an SVG path (dark modules) and its size in modules, with a 4-module quiet zone. */
export function qrPath(text: string): { size: number; d: string } {
  const qr = qrcode(0, "M");
  qr.addData(text, "Byte");
  qr.make();
  const n = qr.getModuleCount();
  const q = 4;
  let d = "";
  for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (qr.isDark(r, c)) d += `M${c + q} ${r + q}h1v1h-1z`;
  return { size: n + 2 * q, d };
}
