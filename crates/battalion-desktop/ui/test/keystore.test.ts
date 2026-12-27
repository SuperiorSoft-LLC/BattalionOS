// SPDX-License-Identifier: MPL-2.0
// CM-UI3: the keystore in the shell: the create rule and strength hint, the error words, the locked-call retry, the idle lock choices,
// and the create / unlock / locked states rendered (static markup, no window).
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { CreateBody, SheetButtons, UnlockBody, type VaultForm } from "../src/KeystoreSheet";
import { KeystoreSettings, LockButton } from "../src/KeystoreSettings";
import { createCheck, lockAfterLabel, lockAfterOptions, lockLabel, lockState, needsVault, passphraseStrength, retryOnLocked, vaultCode, vaultErrorText, type VaultStatus } from "../src/keystore";
import type { Keystore } from "../src/useKeystore";

const status = (more: Partial<VaultStatus> = {}): VaultStatus => ({ exists: true, unlocked: false, lockAfterMs: 1_800_000, minPassphraseChars: 8, lockOnOsLock: true, ...more });

describe("the create rule", () => {
  it("needs the minimum length from os.json and two equal copies", () => {
    expect(createCheck("", "", 8)).toEqual({ ok: false, problem: null });
    expect(createCheck("short", "", 8)).toEqual({ ok: false, problem: "At least 8 characters (5 so far)." });
    expect(createCheck("long enough", "", 8)).toEqual({ ok: false, problem: null });
    expect(createCheck("long enough", "long enougj", 8).problem).toBe("The two passphrases are not the same.");
    expect(createCheck("long enough", "long enough", 8)).toEqual({ ok: true, problem: null });
    expect(createCheck("long enough", "long enough", 12).ok).toBe(false);
  });
  it("hints the strength: words and variety count, a repeat is very weak", () => {
    expect(passphraseStrength("").score).toBe(0);
    expect(passphraseStrength("aaaaaaaaaaaaaaaaaaaaaaaa").label).toBe("Very weak");
    expect(passphraseStrength("password").tone).toBe("danger");
    expect(passphraseStrength("correct horse battery staple").score).toBe(4);
    expect(passphraseStrength("Tr0ub4dor&3x!").score).toBeGreaterThanOrEqual(2);
  });
});

describe("vault errors", () => {
  it("finds the code at the start or wrapped", () => {
    expect(vaultCode("locked: the keystore is locked; unlock it and try again")).toBe("locked");
    expect(vaultCode("server_install: locked: unlock the keystore first")).toBe("locked");
    expect(vaultCode("no-vault: there is no keystore yet")).toBe("no-vault");
    expect(vaultCode("the door is unlocked")).toBeNull();
    expect(vaultCode(new Error("wrong-passphrase: wrong passphrase"))).toBe("wrong-passphrase");
    expect(needsVault("failed: disk")).toBe(false);
  });
  it("words them for a person", () => {
    expect(vaultErrorText("wrong-passphrase: wrong passphrase")).toMatch(/not right/);
    expect(vaultErrorText("weak-passphrase: the passphrase is too short", 10)).toContain("10 characters");
    expect(vaultErrorText("failed: disk full")).toBe("failed: disk full");
  });
});

describe("a call the locked keystore refused", () => {
  it("asks once, then runs again and gives the second answer", async () => {
    let n = 0;
    const call = vi.fn(async () => (n++ === 0 ? Promise.reject("locked: unlock the keystore first") : "installed"));
    const ask = vi.fn(async () => true);
    await expect(retryOnLocked(call, ask)).resolves.toBe("installed");
    expect(call).toHaveBeenCalledTimes(2);
    expect(ask).toHaveBeenCalledWith("locked: unlock the keystore first");
  });
  it("gives the first error back on Cancel, and never asks for another error", async () => {
    await expect(retryOnLocked(() => Promise.reject("locked: x"), async () => false)).rejects.toBe("locked: x");
    const ask = vi.fn(async () => true);
    await expect(retryOnLocked(() => Promise.reject("failed: no docker"), ask)).rejects.toBe("failed: no docker");
    expect(ask).not.toHaveBeenCalled();
  });
  it("first use: no vault yet asks too (the sheet is Create)", async () => {
    let n = 0;
    const ask = vi.fn(async () => true);
    await expect(retryOnLocked(async () => (n++ ? "ok" : Promise.reject("no-vault: there is no keystore yet")), ask)).resolves.toBe("ok");
  });
});

describe("the idle lock control", () => {
  it("labels and offers the choices, with a hand-set value kept", () => {
    expect(lockAfterLabel(300_000)).toBe("5 minutes");
    expect(lockAfterLabel(3_600_000)).toBe("1 hour");
    expect(lockAfterLabel(14_400_000)).toBe("4 hours");
    expect(lockAfterLabel(86_400_000)).toBe("1 day");
    expect(lockAfterOptions(1_800_000)).toHaveLength(6);
    expect(lockAfterOptions(120_000)[0]).toBe(120_000);
  });
});

const form = (more: Partial<VaultForm>): VaultForm => ({
  kind: "create", min: 8, stayOpen: false, setStayOpen: () => {}, pass: "", setPass: () => {}, confirm: "", setConfirm: () => {}, busy: false, error: null, clearError: () => {},
  check: { ok: false, problem: null }, ready: false, submit: () => {}, ...more,
});
const ks = (s: VaultStatus | null): Keystore => ({
  available: s !== null, status: s, sheet: null, askUnlock: async () => true, unlock: async () => {}, create: async () => {}, cancel: () => {},
  lockNow: async () => {}, saveSettings: async () => {}, open: () => {},
});

describe("rendered states", () => {
  it("create: the rule, the strength hint, confirm and the lost-passphrase warning; Create waits for a valid pair", () => {
    const f = form({ pass: "short", check: createCheck("short", "", 8) });
    const html = renderToStaticMarkup(h("div", null, h(CreateBody, { f, why: null }), h(SheetButtons, { f, cancel: () => {} })));
    expect(html).toContain('data-keystore-sheet="create"');
    expect(html).toContain("At least 8 characters. A few unrelated words");
    expect(html).toContain("At least 8 characters (5 so far).");
    expect(html).toContain('id="ks-confirm"');
    expect(html).toContain("data-strength=");
    expect(html).toContain("cannot be opened by anyone");
    expect(html).not.toMatch(/Remember on this device/);
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*data-keystore-submit[^>]*>Create keystore<\/button>/);
  });
  it("unlock: the stay-open box is there, off or on as remembered; create has none; the label says it stays open", () => {
    const off = renderToStaticMarkup(h(UnlockBody, { f: form({ kind: "unlock" }), why: null }));
    expect(off).toContain("data-keystore-stay-open");
    expect(off).toContain("Stay open until I lock it or close BattalionOS");
    expect(off).not.toMatch(/checked=""/);
    expect(renderToStaticMarkup(h(UnlockBody, { f: form({ kind: "unlock", stayOpen: true }), why: null }))).toMatch(/checked=""/);
    expect(renderToStaticMarkup(h(CreateBody, { f: form({}), why: null }))).not.toContain("data-keystore-stay-open");
    expect(lockLabel(status({ unlocked: true, stayOpen: true }))).toContain("staying open until you lock it or close");
    expect(renderToStaticMarkup(h(KeystoreSettings, { ks: ks(status({ unlocked: true, stayOpen: true })) }))).toContain("Unlocked, staying open");
  });
  it("unlock: why it was asked, one field, and the wrong-passphrase answer", () => {
    const f = form({ kind: "unlock", pass: "x", ready: true, error: vaultErrorText("wrong-passphrase: wrong passphrase") });
    const html = renderToStaticMarkup(h("div", null, h(UnlockBody, { f, why: "locked: unlock the keystore first" }), h(SheetButtons, { f, cancel: () => {} })));
    expect(html).toContain('data-keystore-sheet="unlock"');
    expect(html).toContain("This needs your keystore. Unlock it and the action goes on.");
    expect(html).toMatch(/type="password"[^>]*id="ks-pass"/);
    // The error banner sits outside the form, so its Dismiss never submits the passphrase.
    expect(html.indexOf("That passphrase is not right.")).toBeGreaterThan(html.indexOf("</form>"));
    expect(html).toContain("That passphrase is not right.");
    expect(html).toMatch(/data-keystore-submit[^>]*>Unlock<\/button>/);
  });
  it("locked: the indicator, the Settings section and the label", () => {
    const s = status();
    expect(lockState(s)).toBe("locked");
    const html = renderToStaticMarkup(h("div", null, h(LockButton, { ks: ks(s) }), h(KeystoreSettings, { ks: ks(s) })));
    expect(html).toContain('data-keystore-indicator="locked"');
    expect(html).toContain('data-keystore-settings="locked"');
    expect(html).toContain(">Locked<");
    expect(html).toContain("Lock when Windows locks");
    expect(lockLabel(s)).toBe("Keystore locked. Click to unlock.");
  });
  it("unlocked shows Lock now; none offers Create; no host vault shows no indicator", () => {
    const on = renderToStaticMarkup(h(KeystoreSettings, { ks: ks(status({ unlocked: true })) }));
    expect(on).toContain("data-keystore-lock-now");
    expect(lockLabel(status({ unlocked: true }))).toContain("Locks after 30 minutes unused or when Windows locks");
    const none = renderToStaticMarkup(h("div", null, h(LockButton, { ks: ks(status({ exists: false })) }), h(KeystoreSettings, { ks: ks(status({ exists: false })) })));
    expect(none).toContain('data-keystore-indicator="none"');
    expect(none).toContain("Create passphrase");
    expect(renderToStaticMarkup(h(LockButton, { ks: ks(null) }))).toBe("");
  });
});
