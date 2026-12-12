// SPDX-License-Identifier: MPL-2.0
// PERSONAL-APPS-1: the approval prompt names the app, the agent and every manifest permission; My apps lists personal apps only.
import { describe, expect, it } from "vitest";
import type { InstalledApp, PersonalOffer } from "../src/os";
import { answerTone, exportLines, installLabel, otherAgentNote, permissionLines, personalIds, promptLine, promptTitle, SHARE_URL } from "../src/personal";

const offer = (o: Partial<PersonalOffer> = {}): PersonalOffer => ({ rid: "r1", id: "todo-me", name: "My Todo", version: "1.0.0", builtVersion: "1.0.0", agent: "fullstack agent", permissions: [], kind: "new", sha256: "x", ...o });

describe("the personal app prompt", () => {
  it("OS-ENV-1: lists the variables the app exports, with where each points", () => {
    expect(exportLines(offer())).toEqual([]);
    expect(exportLines(offer({ envExports: { BOS_TODO_ME_HOME: ".", BOS_TODO_ME_DB: "db/x.sqlite" } }))).toEqual([
      { name: "BOS_TODO_ME_DB", text: "db/x.sqlite in its data folder" },
      { name: "BOS_TODO_ME_HOME", text: "its data folder" },
    ]);
  });

  it("lists exactly the manifest permissions, each with what it allows", () => {
    const lines = permissionLines(offer({ permissions: ["files.read", "notifications", "future.thing"] }));
    expect(lines.map((l) => l.name)).toEqual(["files.read", "notifications", "future.thing"]);
    expect(lines[1]!.text).toBe("show desktop notices");
    expect(lines[2]!.text).toContain("checks like any other");
    expect(permissionLines(offer())).toEqual([]);
  });
  it("names the app and the agent; an update says what it replaces and that rollback exists", () => {
    expect(promptTitle(offer())).toBe("Install My Todo?");
    expect(promptLine(offer())).toBe("fullstack agent made this app for you (version 1.0.0).");
    const u = offer({ kind: "update", version: "1.0.1", from: "1.0.0", previousAgent: "agent A" });
    expect(promptTitle(u)).toBe("Update My Todo?");
    expect(installLabel(u)).toBe("Update");
    expect(promptLine(u)).toContain("replaces 1.0.0");
    expect(promptLine(u)).toContain("roll back");
    expect(otherAgentNote(u)).toBe("The installed version was made by agent A, not fullstack agent.");
    expect(otherAgentNote(offer())).toBeNull();
  });
});

describe("My apps", () => {
  const app = (id: string, personal?: InstalledApp["personal"]): InstalledApp => ({ id, version: "1.0.0", state: "stopped", channel: "stable", personal });
  it("lists the personal apps only", () => {
    expect(personalIds([app("a"), app("b", { agent: "x", repo: "My apps" }), app("c", null)])).toEqual(["b"]);
  });
  it("share is a pointer to CONTRIBUTING, not a publish", () => {
    expect(SHARE_URL).toMatch(/CONTRIBUTING\.md$/);
  });
});

// PERSONAL-UPDATE-HANG-1: "the user approved; 'Float Test' updated 1.0.6 -> 1.0.7" is news, not an error.
describe("the answer notice", () => {
  it("is green for approved and declined, red only for a failed install", () => {
    expect(answerTone("approved")).toBe("ok");
    expect(answerTone("declined")).toBe("ok");
    expect(answerTone("failed")).toBe("danger");
  });
});
