// SPDX-License-Identifier: MPL-2.0
// UR-7: the login page offers the people who have a password, the session's person first (the one a lock screen expects).
import { describe, expect, it } from "vitest";
import { offersGuest, signInChoices, type LoginState } from "../src/login";

const state = (more: Partial<LoginState> = {}): LoginState => ({
  enabled: true,
  locked: false,
  current: "sam",
  users: [
    { id: "owner", name: "Owner", methods: ["password"] },
    { id: "sam", name: "Sam", methods: ["password"] },
    { id: "kid", name: "Kid", methods: [] },
  ],
  ...more,
});

describe("login page", () => {
  it("lists only people with a password, the current one first", () => {
    expect(signInChoices(state()).map((u) => u.id)).toEqual(["sam", "owner"]);
  });
  it("keeps the order when the current person has no password", () => {
    expect(signInChoices(state({ current: "kid" })).map((u) => u.id)).toEqual(["owner", "sam"]);
  });
  it("is empty when nobody can sign in", () => {
    expect(signInChoices(state({ users: [{ id: "owner", name: "Owner", methods: [] }] }))).toEqual([]);
  });
});

describe("UR-FIX-1: the Guest button", () => {
  it("shows only while guest sign-in is on", () => {
    expect(offersGuest(state({ guestEnabled: true }))).toBe(true);
    expect(offersGuest(state({ guestEnabled: false }))).toBe(false);
    expect(offersGuest(state())).toBe(false);
  });
});
