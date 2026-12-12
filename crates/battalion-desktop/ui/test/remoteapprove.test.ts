// SPDX-License-Identifier: MPL-2.0
// REMOTE-APPROVE-1: the shell's words for approving installs from the paired phone: the route a tapped "Approve install"
// notice carries (untrusted text from the PC), the PC's "Approved from <phone>" notice, the per-phone switch hint, the audit
// lines, and the phone sheet's title, permission diff and after-tap text.
import { describe, expect, it } from "vitest";
import { parseRoute } from "../src/phoneNotices";
import { approveHint, auditText, permissionDiff, remoteAnswerText, sentText, sheetTitle, type ApprovalAudit } from "../src/remoteApprove";

describe("approve from the phone", () => {
  it("a tapped approval notice opens the sheet for its request; anything odd opens nothing", () => {
    expect(parseRoute("approve:r-123")).toEqual({ kind: "approve", rid: "r-123" });
    expect(parseRoute("approve:")).toEqual({ kind: "none" });
    expect(parseRoute("approve:../x")).toEqual({ kind: "none" });
    expect(parseRoute("approve:R1")).toEqual({ kind: "none" });
  });

  it("the PC prompt closes with who answered", () => {
    expect(remoteAnswerText({ rid: "r", id: "a", state: "approved", by: "Pixel", message: "the user approved; 'Todo' 1.0.0 is installed" })).toEqual({ text: "Approved from Pixel: the user approved; 'Todo' 1.0.0 is installed", tone: "ok" });
    expect(remoteAnswerText({ rid: "r", id: "a", state: "declined", by: "", message: "nothing was installed" }).text).toBe("Declined from your phone: nothing was installed");
    expect(remoteAnswerText({ rid: "r", id: "a", state: "failed", by: "Pixel", message: "request 'r' was answered already" }).tone).toBe("danger");
  });

  it("the switch hint says off, needs a key, or on", () => {
    expect(approveHint({ approveInstalls: false, hasKey: true })).toMatch(/^Off/);
    expect(approveHint({ approveInstalls: true, hasKey: false })).toMatch(/Open BattalionOS on the phone/);
    expect(approveHint({ approveInstalls: true, hasKey: true })).toMatch(/always need a tap/);
  });

  it("audit lines name who did what", () => {
    const e = (o: Partial<ApprovalAudit>): ApprovalAudit => ({ at: 0, rid: "r", appId: "todo", version: "1.0.0", decision: "approve", by: "phone", deviceId: "d", deviceName: "Pixel", outcome: "installed", ...o });
    expect(auditText(e({}))).toBe("todo 1.0.0: installed (approved on Pixel)");
    expect(auditText(e({ by: "pc", outcome: "declined", decision: "decline" }))).toBe("todo 1.0.0: declined on this PC, nothing installed");
    expect(auditText(e({ outcome: "refused:bad-signature" }))).toBe("todo 1.0.0: answer from Pixel refused (bad signature)");
    expect(auditText(e({ outcome: "dropped:revoked" }))).toBe("todo 1.0.0: answer from Pixel dropped (phone revoked)");
  });

  it("the sheet shows every permission of a new app, only the change for an update", () => {
    const base = { permissions: ["network"], addedPermissions: [], removedPermissions: [] };
    expect(permissionDiff({ kind: "new", ...base })).toEqual({ asks: ["network"], removed: [] });
    expect(permissionDiff({ kind: "update", permissions: [], addedPermissions: ["notifications"], removedPermissions: ["network"] })).toEqual({ asks: ["notifications"], removed: ["network"] });
    expect(sheetTitle({ kind: "update", name: "Todo", version: "1.0.1", from: "1.0.0" })).toBe("Update Todo 1.0.0 → 1.0.1?");
    expect(sheetTitle({ kind: "new", name: "Todo", version: "1.0.0", from: null })).toBe("Install Todo 1.0.0?");
    expect(sentText(false, "Todo", "DESKTOP")).toBe("Declined. DESKTOP installs nothing.");
  });
});
