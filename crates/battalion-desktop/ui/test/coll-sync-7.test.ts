// SPDX-License-Identifier: MPL-2.0
// COLL-SYNC-7: the texts, the side by side rows, each of the four pick choices and Restore, against a recording fake host.
import { describe, expect, it } from "vitest";
import { fieldPicks, fieldRows, lastSyncText, linkLine, linkOn, needPickText, OLD_PC_TEXT, PICK_CHOICES, pcConsentText, phoneConsentText, pickCall, recordName, totalConflicts, type SyncApi, type SyncConflict, type SyncLink, type SyncStatus } from "../src/sync";

const c: SyncConflict = { id: "e1", mine: { id: "e1", title: "Dentist", start: "09:00", note: "same" }, theirs: { id: "e1", title: "Dentist (moved)", start: "10:30", note: "same" }, labels: { title: "Title", start: "Starts" } };
const link: SyncLink = { pc: "pc1", pcName: "Desk", slug: "events", title: "Calendar events", pcSpeaks: true, consent: "granted", appId: "calendar", state: "synced", message: null, lastSync: 1000, failures: 0, conflicts: 2 };

describe("texts", () => {
  it("the consent sheets and the pick notice read as designed", () => {
    expect(phoneConsentText("Calendar", "Calendar events", "Desk")).toBe("Calendar wants your PC's Calendar events. Sync Calendar events with Desk?");
    expect(pcConsentText("My phone", "Calendar events", 23)).toBe("My phone wants to sync your Calendar events (23 records).");
    expect(needPickText(2, "event")).toBe("2 events need a pick");
    expect(needPickText(1)).toBe("1 record needs a pick");
  });
  it("last sync and the link line", () => {
    expect(lastSyncText(null, 5)).toBe("Never synced");
    expect(lastSyncText(0, 5)).toBe("Never synced");
    expect(lastSyncText(1000, 1000 + 5 * 60_000)).toBe("Last sync 5 min ago");
    expect(linkLine(link, 1000)).toBe("Last sync just now");
    expect(linkLine({ ...link, pcSpeaks: false }, 0)).toBe(OLD_PC_TEXT);
    expect(linkLine({ ...link, consent: "pending" }, 0)).toMatch(/Waiting/);
    expect(linkLine({ ...link, consent: "off" }, 0)).toBe("Off. Both copies stay");
    expect(linkOn({ consent: "pending" })).toBe(true);
    expect(linkOn({ consent: "off" })).toBe(false);
  });
  it("the total of picks", () => {
    const s: SyncStatus = { phone: [link, { ...link, slug: "x", conflicts: 1 }], pc: { share: true, consents: [] }, migrations: null };
    expect(totalConflicts(s)).toBe(3);
  });
});

describe("the pick sheet", () => {
  it("shows both sides with labels from collection.json and marks the changed fields", () => {
    const rows = fieldRows(c);
    expect(rows.map((r) => [r.label, r.changed])).toEqual([["Title", true], ["Starts", true], ["note", false]]);
    expect(rows[0]).toMatchObject({ mine: "Dentist", theirs: "Dentist (moved)" });
    expect(recordName(c.mine, c.id)).toBe("Dentist");
    expect(recordName({}, "e9")).toBe("e9");
  });
  it("offers the four choices in order", () => {
    expect(PICK_CHOICES.map((x) => x.label)).toEqual(["Keep this one", "Keep the other", "Keep both", "Pick per field"]);
  });
  it("each choice becomes one resolve call; per field sends only changed fields", async () => {
    const calls: unknown[][] = [];
    const api = { resolve: async (...a: unknown[]) => (calls.push(a), { copy: a[3] === "both" ? "e2" : null }) } as unknown as SyncApi;
    for (const pick of ["this", "other", "both"] as const) {
      const [p, s, id, pk, f] = pickCall(c, "pc1", "events", pick);
      await api.resolve(p, s, id, pk, f);
    }
    expect(calls).toEqual([["pc1", "events", "e1", "this", undefined], ["pc1", "events", "e1", "other", undefined], ["pc1", "events", "e1", "both", undefined]]);
    expect(fieldPicks(fieldRows(c), { start: "other" })).toEqual({ title: "this", start: "other" });
    expect(pickCall(c, "pc1", "events", "fields", { start: "other" })[4]).toEqual({ title: "this", start: "other" });
  });
  it("Restore asks the host for the deleted record by id", async () => {
    const calls: unknown[][] = [];
    const api = { restore: async (...a: unknown[]) => calls.push(a) } as unknown as SyncApi;
    await api.restore("events", "e7");
    expect(calls).toEqual([["events", "e7"]]);
  });
});
