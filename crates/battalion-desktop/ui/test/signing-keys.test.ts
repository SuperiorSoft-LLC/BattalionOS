// SPDX-License-Identifier: MPL-2.0
// KEYS-UI-1: Settings > Signing keys: the words for someone who never saw a terminal, the warning before a key goes, the request
// card (what would be signed, and no Allow without the passphrase), and who is offered the section.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { hostOs } from "../src/os";
import { KeyCard, RemoveForm, RequestCard, SigningKeysSettings } from "../src/SigningKeysSettings";
import { backupText, keyErrorText, madeText, suggestedKey, usedText, type SigningKey, type SigningKeysApi, type SignRequest } from "../src/signingKeys";
import type { Keystore } from "../src/useKeystore";

const key = (p: Partial<SigningKey> = {}): SigningKey => ({ id: "k1", kind: "os", name: "My updates", made: null, added: 1_760_000_000_000, lastUsed: null, backup: null, backupThere: false, public: "PUB", canSign: true, ...p });
const req: SignRequest = { rid: "r1", name: "BattalionOS", version: "0.3.0", agent: "release job", file: "C:\\out\\BattalionOS_0.3.0.msi", size: 1536, sha256: "ab".repeat(32) };
const none = () => {};
const never = new Promise<never>(() => {});
const api: SigningKeysApi = { list: () => never, make: () => never, add: () => never, backup: () => never, remove: () => never, requests: () => never, allow: () => never, refuse: () => never, onRequest: () => none };
const ks = (exists: boolean, unlocked: boolean): Keystore => ({ available: true, status: { exists, unlocked, lockAfterMs: 60000 }, sheet: null, askUnlock: async () => true, unlock: async () => {}, create: async () => {}, cancel: none, lockNow: async () => {}, saveSettings: async () => {}, open: none });

describe("the words", () => {
  it("say what is known, and do not make up a date", () => {
    expect(madeText(key())).toMatch(/^Made: not known \(added here .*2025\)$/);
    expect(madeText(key({ made: 1_760_000_000_000 }))).toMatch(/^Made .*2025$/);
    expect(usedText(key())).toBe("Not used here yet");
    expect(usedText(key({ kind: "android", canSign: false }))).toContain("cannot sign with this kind yet");
  });
  it("tell a backup that is there from one that is not", () => {
    expect(backupText(key()).ok).toBe(false);
    const backup = { at: 1_760_000_000_000, path: "E:\\k.boskey" };
    expect(backupText(key({ backup, backupThere: true }))).toMatchObject({ ok: true });
    const gone = backupText(key({ backup }));
    expect(gone.ok).toBe(false);
    expect(gone.text).toContain("not at E:\\k.boskey now");
  });
  it("turn the host's refusals into plain sentences", () => {
    expect(keyErrorText("wrong-passphrase: wrong passphrase")).toBe("That is not your keystore passphrase. Try again.");
    expect(keyErrorText("wrong-key-password: that password does not open this key file")).toBe("That password does not open this key file.");
    expect(keyErrorText(new Error('already-here: this key is here already, as "A"'))).toBe('This key is here already, as "A".');
    expect(keyErrorText("weak-backup-passphrase: x", 10)).toContain("at least 10 characters");
  });
  it("offer the key a job named, else the only one that can sign, else none", () => {
    const a = key({ id: "a", name: "A" }), b = key({ id: "b", name: "B" }), droid = key({ id: "c", name: "C", canSign: false });
    expect(suggestedKey({ ...req, key: "b" }, [a, b])).toBe("b");
    expect(suggestedKey(req, [a, droid])).toBe("a");
    expect(suggestedKey(req, [a, b])).toBe("");
  });
});

describe("the page", () => {
  it("shows what a key is for, where it is and that it has no backup", () => {
    const html = renderToStaticMarkup(h(KeyCard, { k: key(), busy: false, onBackup: none, onRemove: none }));
    for (const t of ["My updates", "really comes from you", "Kept in your keystore on this computer", "No backup yet"]) expect(html).toContain(t);
  });
  it("warns before a key goes, and waits for the passphrase", () => {
    const html = renderToStaticMarkup(h(RemoveForm, { k: key(), busy: false, go: none, cancel: none }));
    expect(html).toContain("Without this key no update can ever be signed again.");
    expect(html).toContain("There is no backup of it");
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*data-key-go/);
    expect(html).toContain('type="password"');
  });
  it("shows what would be signed; Allow waits for the passphrase, Don't allow does not", () => {
    const html = renderToStaticMarkup(h(RequestCard, { r: req, keys: [key()], busy: false, onAllow: none, onRefuse: none }));
    for (const t of ["Sign BattalionOS 0.3.0?", "release job", "BattalionOS_0.3.0.msi", "1.5 KB", req.sha256]) expect(html).toContain(t);
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*data-sign-allow/);
    expect(html).not.toMatch(/<button[^>]*disabled=""[^>]*data-sign-refuse/);
  });
  it("a locked keystore stops Allow, never Don't allow", () => {
    const html = renderToStaticMarkup(h(RequestCard, { r: req, keys: [], busy: false, locked: true, onAllow: none, onRefuse: none }));
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*data-sign-allow/);
    expect(html).not.toMatch(/<button[^>]*disabled=""[^>]*data-sign-refuse/);
    expect(html).toContain("unlock the keystore first");
  });
  it("asks for the keystore first", () => {
    expect(renderToStaticMarkup(h(SigningKeysSettings, { api, ks: ks(true, false) }))).toContain(">Unlock<");
    expect(renderToStaticMarkup(h(SigningKeysSettings, { api, ks: ks(false, false) }))).toContain("Create passphrase");
  });
});

describe("the host calls", () => {
  it("send a secret only in the one call that needs it, and the checksum that was shown", async () => {
    const calls: [string, unknown][] = [];
    vi.stubGlobal("__TAURI__", { core: { invoke: async (c: string, a: unknown) => (calls.push([c, a]), { keys: [], requests: [] }) }, event: { listen: async () => none }, window: {} });
    try {
      const k = hostOs.signingKeys!;
      await k.list();
      await k.requests();
      await k.allow({ rid: "r1", key: "k1", sha256: req.sha256, passphrase: "p" });
      await k.refuse("r2");
      await k.remove("k1", "p");
      await k.backup("k1", "p", "own");
      await k.add("os", "N", "pw");
    } finally {
      vi.unstubAllGlobals();
    }
    expect(calls).toEqual([
      ["os_signing_keys", undefined],
      ["os_signing_requests", undefined],
      ["os_signing_answer", { rid: "r1", key: "k1", sha256: req.sha256, passphrase: "p", allow: true }],
      ["os_signing_answer", { rid: "r2", allow: false }],
      ["os_signing_key_remove", { id: "k1", passphrase: "p" }],
      ["os_signing_key_backup", { id: "k1", passphrase: "p", backupPassphrase: "own" }],
      ["os_signing_key_add", { kind: "os", name: "N", password: "pw" }],
    ]);
  });
});
