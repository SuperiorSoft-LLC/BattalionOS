// SPDX-License-Identifier: MPL-2.0
// WEB-FIX-10: browser sign-out sends the session's CSRF token (a fresh WebAuth reads it from /v1/session first) and a refused
// sign-out is not swallowed: os.exit rejects, so the shell shows it, and the page stays. The keystore's "lock when Windows
// locks" shows only where the host has an OS session lock (`osLock` in os_platform features).
import { describe, expect, it } from "vitest";
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createWebOs } from "../src/os";
import { createWebAuth, type SocketLike, type WebAuth } from "../src/webTransport";
import { KeystoreSettings, LockButton } from "../src/KeystoreSettings";
import { lockLabel, type VaultStatus } from "../src/keystore";
import type { Keystore } from "../src/useKeystore";

type Sent = { path: string; method: string; headers: Record<string, string> };
const fakeFetch = (sent: Sent[], logout: { ok: boolean; code?: string } = { ok: true }) =>
  (async (path: string, init: { method: string; headers: Record<string, string> }) => {
    sent.push({ path, method: init.method, headers: init.headers });
    const body = path === "/v1/session" ? { ok: true, value: { signedIn: true, login: true, csrf: "tok-1" } } : path === "/v1/logout" ? (logout.ok ? { ok: true, value: null } : { ok: false, code: logout.code, error: "refused" }) : { ok: false };
    return { status: logout.ok ? 200 : 403, json: async () => body } as Response;
  }) as unknown as typeof fetch;

class Quiet implements SocketLike {
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  send() {}
  close() {}
}

describe("browser sign-out", () => {
  it("a fresh WebAuth reads the session's CSRF token before POST /v1/logout and sends it", async () => {
    const sent: Sent[] = [];
    await createWebAuth(fakeFetch(sent)).logout();
    const out = sent.find((s) => s.path === "/v1/logout")!;
    expect(out.method).toBe("POST");
    expect(out.headers["x-bos-csrf"]).toBe("tok-1");
  });

  it("os.exit rejects with the server's refusal and leaves the page where it is", async () => {
    const assigned: string[] = [];
    const auth = createWebAuth(fakeFetch([], { ok: false, code: "csrf" }));
    const os = createWebOs({ location: { protocol: "http:", host: "127.0.0.1:9", assign: (u: string) => void assigned.push(u) }, auth, socket: () => new Quiet() });
    await expect(os.exit()).rejects.toMatchObject({ code: "csrf" });
    expect(assigned).toEqual([]);
  });

  it("os.exit signs out, then goes to login.html", async () => {
    const assigned: string[] = [];
    const sent: Sent[] = [];
    const auth: WebAuth = createWebAuth(fakeFetch(sent));
    const os = createWebOs({ location: { protocol: "http:", host: "127.0.0.1:9", assign: (u: string) => void assigned.push(u) }, auth, socket: () => new Quiet() });
    await os.exit();
    expect(sent.find((s) => s.path === "/v1/logout")?.headers["x-bos-csrf"]).toBe("tok-1");
    expect(assigned).toEqual(["login.html"]);
  });
});

const status = (more: Partial<VaultStatus> = {}): VaultStatus => ({ exists: true, unlocked: true, lockAfterMs: 1_800_000, minPassphraseChars: 8, lockOnOsLock: true, ...more });
const ks = (s: VaultStatus): Keystore => ({ available: true, status: s, open: () => {}, lockNow: async () => {}, saveSettings: async () => {} }) as unknown as Keystore;

describe("lock when the OS locks", () => {
  it("a host without an OS session lock (a server) shows no Windows lock text", () => {
    const html = renderToStaticMarkup(h("div", null, h(KeystoreSettings, { ks: ks(status()), osLock: false }), h(LockButton, { ks: ks(status()), osLock: false })));
    expect(html).not.toMatch(/Windows|Win\+L/);
    expect(lockLabel(status(), false)).toBe("Keystore unlocked. Locks after 30 minutes unused. Click to lock now.");
  });
  it("a host with one (the Windows desktop) keeps the switch and the words", () => {
    const html = renderToStaticMarkup(h(KeystoreSettings, { ks: ks(status()), osLock: true }));
    expect(html).toContain("Lock when Windows locks");
    expect(lockLabel(status(), true)).toContain("or when Windows locks");
  });
});
