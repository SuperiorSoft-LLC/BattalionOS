// SPDX-License-Identifier: MPL-2.0
// KEYS-UI-2: Allow is never grey without a line saying why; the key is picked for the person when there is no real choice.
import { describe, expect, it } from "vitest";
import { pickKey, signMissing, type SigningKey, type SignRequest } from "../src/signingKeys";

const k = (id: string, name: string): SigningKey => ({ id, kind: "os", name, made: null, added: 0, lastUsed: null, backup: null, backupThere: false, public: null, canSign: true });
const req = { rid: "r", name: "BattalionOS", version: "1", agent: "a", file: "f", size: 1, sha256: "x" } as SignRequest;

describe("sign pop-up", () => {
  it("says what is missing, one line each", () => {
    expect(signMissing({ passphrase: "", state: "locked", keys: null, chosen: "" })?.text).toMatch(/passphrase/);
    expect(signMissing({ passphrase: "p", state: "locked", keys: null, chosen: "" })).toBeNull();
    expect(signMissing({ passphrase: "", state: "unlocked", keys: [k("1", "a")], chosen: "1" })).toBeNull(); // unlocked: one click, no passphrase
    expect(signMissing({ passphrase: "p", state: "none", keys: null, chosen: "" })?.text).toMatch(/no keystore/);
    expect(signMissing({ passphrase: "", state: "unlocked", keys: [], chosen: "" })?.text).toMatch(/no key/);
    expect(signMissing({ passphrase: "", state: "unlocked", keys: [k("1", "a"), k("2", "b")], chosen: "" })?.text).toMatch(/Choose/);
  });
  it("picks the only key, or the one named", () => {
    expect(pickKey(req, [k("1", "a")])).toBe("1");
    expect(pickKey(req, [k("1", "a"), k("2", "b")])).toBe("");
    expect(pickKey({ ...req, key: "B" }, [k("1", "a"), k("2", "b")])).toBe("2");
  });
});
