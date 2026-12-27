// SPDX-License-Identifier: MPL-2.0
// SETUP-2: no setup link or token, ever. A fresh server goes straight to "Create your account", the setup sends only the person's
// own user name and password, and a failed sign-in reads as plain text.
import { describe, expect, it } from "vitest";
import { pickOs } from "../src/os";
import { signInError, WRONG_SIGN_IN } from "../src/login";
import { CallError, createWebAuth, type WebAuth } from "../src/webTransport";

const auth = (s: { login?: boolean; setup?: boolean; signedIn: boolean }): WebAuth => ({ session: async () => s, login: async () => ({ signedIn: true }), setup: async () => {}, logout: async () => {}, csrf: () => undefined });
const loc = (assigned: string[], search = "") => ({ protocol: "http:", host: "127.0.0.1:9", search, assign: (u: string) => void assigned.push(u) });

describe("SETUP-2 first run", () => {
  it("a fresh server opens straight to the create screen, with no token or link carried", async () => {
    const assigned: string[] = [];
    expect(await pickOs({ location: loc(assigned), auth: auth({ setup: true, login: true, signedIn: false }) })).toBeNull();
    expect(await pickOs({ location: loc(assigned, "?setup=old-link"), auth: auth({ setup: true, login: true, signedIn: false }) })).toBeNull();
    expect(assigned).toEqual(["login.html", "login.html"]);
  });

  it("a set-up server's sign-in page gets no query", async () => {
    const assigned: string[] = [];
    expect(await pickOs({ location: loc(assigned, "?setup=old"), auth: auth({ login: true, signedIn: false }) })).toBeNull();
    expect(assigned).toEqual(["login.html"]);
  });

  it("the setup posts only user and password and keeps the session's CSRF token (signed straight in)", async () => {
    const sent: { path: string; body: unknown }[] = [];
    const f = (async (path: string, init?: RequestInit) => {
      sent.push({ path, body: init?.body ? JSON.parse(String(init.body)) : undefined });
      return new Response(JSON.stringify({ ok: true, value: { signedIn: true, user: "owner", name: "anthony-test", csrf: "c1" } }));
    }) as typeof fetch;
    const a = createWebAuth(f);
    await a.setup("anthony-test", "a-password-1");
    expect(sent).toEqual([{ path: "/v1/setup", body: { user: "anthony-test", password: "a-password-1" } }]);
    expect(a.csrf()).toBe("c1");
  });

  it("a wrong name or password reads as plain text, never 'CallError: ...'", () => {
    expect(signInError(new CallError("sign_in_failed", "the password did not match"))).toBe(WRONG_SIGN_IN);
    expect(WRONG_SIGN_IN).toBe("That name or password is wrong.");
    const other = signInError(new CallError("rate_limited", "too many tries; wait 30s"));
    expect(other).toBe("too many tries; wait 30s");
    expect(other).not.toContain("CallError");
  });
});
