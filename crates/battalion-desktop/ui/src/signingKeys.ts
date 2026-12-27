// SPDX-License-Identifier: MPL-2.0
// KEYS-UI-1 (docs/signing-keys.md): Settings > Signing keys: what the host answers (`os_signing_*`: facts, never a key or a password)
// and the plain words for it. The host enforces every rule again; nothing here keeps what the person types.

import { DEFAULT_MIN_CHARS, vaultCode, vaultErrorText } from "./keystore";

export type KeyKind = "os" | "apps" | "android" | "program";

export interface SigningKey {
  id: string;
  kind: KeyKind;
  name: string;
  /** Null for a key added from a file: key files carry no date. */
  made: number | null;
  added: number;
  lastUsed: number | null;
  backup: { at: number; path: string } | null;
  /** The backup file is where it was written now. */
  backupThere: boolean;
  /** The public half: what an update is checked with. Not a secret. */
  public: string | null;
  canSign: boolean;
}

/** A release job that waits for a signature: `name`, `version` and `agent` are the job's words; the rest the OS measured. */
export interface SignRequest {
  rid: string;
  name: string;
  version: string;
  agent: string;
  key?: string;
  file: string;
  size: number;
  sha256: string;
}

export interface SigningKeysApi {
  list(): Promise<SigningKey[]>;
  make(kind: KeyKind, name: string): Promise<SigningKey>;
  /** The host opens its own file dialog; null when the person cancels it. */
  add(kind: KeyKind, name: string, password: string): Promise<SigningKey | null>;
  backup(id: string, passphrase: string, backupPassphrase: string): Promise<SigningKey | null>;
  remove(id: string, passphrase: string): Promise<void>;
  requests(): Promise<SignRequest[]>;
  allow(r: { rid: string; key: string; sha256: string; passphrase: string }): Promise<void>;
  refuse(rid: string): Promise<void>;
  /** `os://signing-request`: a job asks; returns the unsubscribe. */
  onRequest(cb: () => void): () => void;
}

export const KINDS: { id: KeyKind; label: string; what: string }[] = [
  { id: "os", label: "BattalionOS updates", what: "Proves that a BattalionOS update really comes from you." },
  { id: "apps", label: "Apps", what: "Proves that an app, or its update, really comes from you." },
  { id: "android", label: "Android", what: "Proves that an Android app really comes from you. Phones refuse an update signed with another key." },
  { id: "program", label: "Another program", what: "Proves that an update of this program really comes from you." },
];
export const kindOf = (k: KeyKind) => KINDS.find((x) => x.id === k) ?? KINDS[3]!;

export const INTRO = "A signing key is like your personal seal. Programs check it, so nobody else can send out an update in your name. Your keys and their passwords are kept here, in your keystore. They are never shown.";
export const MAKE_NOTE = "A program that is already out there only accepts updates signed with the key it knows. Make a new key only for something you have not released yet.";
export const REMOVE_WARNING = "Without this key no update can ever be signed again.";
export const NO_BACKUP = "No backup yet. If this computer breaks, the key is gone.";

const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" });

export const madeText = (k: SigningKey) => (k.made ? `Made ${day(k.made)}` : `Made: not known (added here ${day(k.added)})`);
export const usedText = (k: SigningKey) => (!k.canSign ? "Kept safe here. BattalionOS cannot sign with this kind yet." : k.lastUsed ? `Last used ${day(k.lastUsed)}` : "Not used here yet");
export function backupText(k: SigningKey): { ok: boolean; text: string } {
  if (!k.backup) return { ok: false, text: NO_BACKUP };
  return k.backupThere
    ? { ok: true, text: `Backup made ${day(k.backup.at)}: ${k.backup.path}` }
    : { ok: false, text: `Backup made ${day(k.backup.at)}, but it is not at ${k.backup.path} now. If it is on a stick, plug it in; if it is gone, make a new one.` };
}

/** The key the page offers first for a request: the one the job named, else the only one that can sign. */
export function suggestedKey(r: SignRequest, keys: SigningKey[]): string {
  const can = keys.filter((k) => k.canSign);
  const named = can.find((k) => k.name.toLowerCase() === r.key?.toLowerCase());
  return named?.id ?? (can.length === 1 ? can[0]!.id : "");
}

export const isNoRight = (e: unknown) => /needs the right os\.keys\.manage/.test(String(e));

/** A person's words for a refusal: the host says `code: words`. */
export function keyErrorText(e: unknown, min = DEFAULT_MIN_CHARS): string {
  const text = (e instanceof Error ? e.message : String(e)).trim();
  if (vaultCode(text) === "wrong-passphrase") return "That is not your keystore passphrase. Try again.";
  if (vaultCode(text)) return vaultErrorText(text, min);
  if (text.startsWith("weak-backup-passphrase")) return `The backup passphrase must be at least ${min} characters.`;
  const m = /^[a-z]+(?:-[a-z]+)*: (.+)$/s.exec(text);
  const words = m ? m[1]! : text;
  return words.charAt(0).toUpperCase() + words.slice(1) + (/[.!?\])]$/.test(words) ? "" : ".");
}

/** KEYS-UI-2: the key to sign with when the person need not choose: the one the job named, else the only one that can sign. */
export const pickKey = (r: SignRequest, keys: SigningKey[]): string => suggestedKey(r, keys);

/** KEYS-UI-2: what stops Allow, in one line; null when nothing does. `blocks` is whether the button waits for it. */
export function signMissing(a: { passphrase: string; state: "none" | "locked" | "unlocked" | "unknown"; keys: SigningKey[] | null; chosen: string }): { text: string; blocks: boolean } | null {
  if (a.state === "none") return { text: "You have no keystore yet. Open Settings > Signing keys to create one.", blocks: true };
  if (a.state === "unknown") return { text: "Reading the keystore…", blocks: true };
  if (a.state === "unlocked" && a.keys && !a.keys.some((k) => k.canSign)) return { text: "You have no key here that can sign. Add or make one in Settings > Signing keys.", blocks: true };
  if (a.state === "locked" && !a.passphrase) return { text: "Type your BattalionOS passphrase to allow.", blocks: true };
  if (a.state === "unlocked" && a.keys && !a.chosen) return { text: "Choose which key to sign with.", blocks: true };
  return null;
}
