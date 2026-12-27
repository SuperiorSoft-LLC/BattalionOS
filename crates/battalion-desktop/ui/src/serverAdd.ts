// SPDX-License-Identifier: MPL-2.0
// SERVER-KIT-1 (docs/server-install.md, "From your desktop"): "Add a server". What `os_server_setup` answers and the plain rules and
// words of the sheet (AddServer.tsx). The desktop does the work; this side never sees the pairing link and keeps no password.

import { formatSize } from "./users";

export type SignIn = "key" | "agent" | "password";
export type SetupStep = "kit" | "signing-in" | "looking" | "sending" | "checking" | "installing" | "pairing" | "done";

export interface ServerJob {
  kind: "install" | "save";
  host: string;
  port: number;
  domain: string;
  step: SetupStep;
  percent: number | null;
  lines: string[];
  running: boolean;
  canCancel: boolean;
  /** Installed, only the pairing is missing. */
  canPair: boolean;
  error: { code: string; text: string } | null;
  peer: { id: string; name: string } | null;
  saved: { folder: string; file: string; command: string } | null;
}

/** `step: "state"`. `kit` is read only with `check`. */
export interface ServerSetupState {
  keystore: "none" | "open" | "locked";
  /** This computer's own public key for servers (made on first use, with the keystore open). */
  key: string | null;
  kit: ServerKit | null;
  note: string | null;
  job: ServerJob | null;
  /** Another person of this computer is at it. */
  busy: boolean;
}

/** The kit there is. It is downloaded only when a server is added or the kit is saved. */
export interface ServerKit {
  version: string;
  /** On this computer already, not in the update source. */
  here: boolean;
  /** In bytes; 0: the source does not say. */
  size: number;
  /** This computer's BattalionOS, when the kit is of an older one. */
  olderThan: string | null;
}

export interface ServerKey {
  address: string;
  port: number;
  algorithm: string;
  fingerprint: string;
}

/** `os_server_setup` with its step. */
export type ServerSetupCall = (step: "state" | "key" | "start" | "cancel" | "pair" | "forget" | "save", fields?: Record<string, unknown>) => Promise<unknown>;

export interface ServerForm {
  address: string;
  port: string;
  user: string;
  domain: string;
  signIn: SignIn;
  password: string;
}

export const EMPTY_FORM: ServerForm = { address: "", port: "22", user: "root", domain: "", signIn: "key", password: "" };

/** What is still missing, as a sentence, or null. The desktop checks it all again. */
export function formProblem(f: ServerForm, state: Pick<ServerSetupState, "keystore">): string | null {
  if (state.keystore === "none") return "Create your keystore first (Settings > Keystore): the pairing secret is kept there.";
  if (state.keystore === "locked") return "Unlock your keystore first (Settings > Keystore): the pairing secret is kept there.";
  if (!/^[A-Za-z0-9:][A-Za-z0-9.:-]*$/.test(f.address.trim())) return "Give the server's address: a name or an IP address.";
  const port = Number(f.port);
  if (!Number.isInteger(port) || port < 1 || port > 65535) return "The SSH port is a number from 1 to 65535. It is 22 unless your provider says otherwise.";
  if (!f.user.trim() || /\s/.test(f.user.trim())) return "Give the user to sign in as (often root).";
  if (!validName(f.domain)) return "Give the server's own name, like os.example.com. An IP address cannot have a certificate.";
  if (f.signIn === "password" && !f.password) return "Type the password of that user on the server.";
  return null;
}

/** A DNS name, as the installer takes it. */
export function validName(name: string): boolean {
  const d = name.trim().toLowerCase();
  return d.length <= 253 && /^[a-z0-9][a-z0-9-]*(\.[a-z0-9-]+)+$/.test(d) && !/\.\d+$/.test(d);
}

/** The sheet's line about the kit. */
export const kitText = (k: ServerKit): string =>
  `Server kit: BattalionOS ${k.version}, ${k.here ? "on this computer" : "from your update source"}${k.size > 0 ? ` (${formatSize(k.size)})` : ""}.` +
  (k.olderThan ? ` It is older than this computer's BattalionOS ${k.olderThan}: the server gets ${k.version}. You can update it later in Settings > Paired computers.` : "");

/** The fields of `key` and `forget`. */
export const addressFields = (f: ServerForm) => ({ address: f.address.trim(), port: Number(f.port) });

/** The fields of `start`. */
export const startFields = (f: ServerForm, key: ServerKey) => ({
  ...addressFields(f),
  user: f.user.trim(),
  domain: f.domain.trim().toLowerCase(),
  fingerprint: key.fingerprint,
  signIn: f.signIn,
  ...(f.signIn === "password" ? { password: f.password } : {}),
});

/** The steps a person follows, in order. */
const STEPS: { step: SetupStep; text: string }[] = [
  { step: "kit", text: "Get the server kit and check its signature" },
  { step: "signing-in", text: "Sign in to the server" },
  { step: "looking", text: "Look at the server" },
  { step: "sending", text: "Send the kit" },
  { step: "checking", text: "Check the kit on the server" },
  { step: "installing", text: "Install (this takes a few minutes)" },
  { step: "pairing", text: "Pair with this computer" },
];

export interface StepView {
  step: SetupStep;
  text: string;
  state: "done" | "now" | "failed" | "waiting";
}

export function stepsOf(job: ServerJob): StepView[] {
  const at = job.step === "done" ? STEPS.length : STEPS.findIndex((s) => s.step === job.step);
  return STEPS.map((s, i) => ({ ...s, state: i < at ? "done" : i > at ? "waiting" : job.error ? "failed" : "now" }));
}

/** The line this computer's key goes in with, for a server that does not have it yet. */
export const allowKeyCommand = (key: string) => `mkdir -p ~/.ssh && echo '${key}' >> ~/.ssh/authorized_keys && chmod 700 ~/.ssh && chmod 600 ~/.ssh/authorized_keys`;
