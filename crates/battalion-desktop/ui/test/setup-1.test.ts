// SPDX-License-Identifier: MPL-2.0
// SETUP-1: first run that just works. The setup sends the person's own user name, the setup link's token survives the way to
// the setup screen, and a pasted link (or a bare token) gives the token.
import { describe, expect, it } from "vitest";
import { pickOs } from "../src/os";
import { tokenFromLink } from "../src/login";
import { createWebAuth, type WebAuth } from "../src/webTransport";

const auth = (s: { login?: boolean; setup?: boolean; signedIn: boolean }): WebAuth => ({ session: async () => s, login: async () => ({ signedIn: true }), setup: async () => {}, logout: async () => {}, csrf: () => undefined });
const loc = (assigned: string[], search = "") => ({ protocol: "http:", host: "127.0.0.1:9", search, assign: (u: string) => void assigned.push(u) });

describe("SETUP-1 first run", () => {
  it("the setup link keeps its token on the way to the setup screen", async () => {
    const assigned: string[] = [];
    expect(await pickOs({ location: loc(assigned, "?setup=abc123"), auth: auth({ setup: true, login: true, signedIn: false }) })).toBeNull();
    expect(assigned).toEqual(["login.html?setup=abc123"]);
  });

  it("a set-up server's sign-in page gets no query", async () => {
    const assigned: string[] = [];
    expect(await pickOs({ location: loc(assigned, "?setup=old"), auth: auth({ login: true, signedIn: false }) })).toBeNull();
    expect(assigned).toEqual(["login.html"]);
  });

  it("a pasted setup link or a bare token gives the token", () => {
    expect(tokenFromLink("  http://localhost:8080/?setup=AbC-123_x  ")).toBe("AbC-123_x");
    expect(tokenFromLink("http://h/login.html?x=1&setup=t0k#frag")).toBe("t0k");
    expect(tokenFromLink(" t0k ")).toBe("t0k");
  });

  it("the setup posts token, user and password and keeps the session's CSRF token (signed straight in)", async () => {
    const sent: { path: string; body: unknown }[] = [];
    const f = (async (path: string, init?: RequestInit) => {
      sent.push({ path, body: init?.body ? JSON.parse(String(init.body)) : undefined });
      return new Response(JSON.stringify({ ok: true, value: { signedIn: true, user: "owner", name: "anthony-test", csrf: "c1" } }));
    }) as typeof fetch;
    const a = createWebAuth(f);
    await a.setup("tok", "anthony-test", "a-password-1");
    expect(sent).toEqual([{ path: "/v1/setup", body: { token: "tok", user: "anthony-test", password: "a-password-1" } }]);
    expect(a.csrf()).toBe("c1");
  });
});
