// SPDX-License-Identifier: Apache-2.0
// The model's rules: target choice (coming-soon targets never selected), stale answers for another target ignored, a failed
// reload keeps the list, a removed service closes its page, progress and outcomes per service, the sheet's steps.
import { describe, expect, it } from "vitest";
import { allowLabel, catalogStateOf, defaultTarget, initial, reduce, refusalText, type Model } from "../src/store";
import type { InstalledService, Target } from "../src/types";
import { changedSettings } from "../src/ui/panels/Settings";
import { filterLines } from "../src/ui/panels/Logs";
import { healthLook } from "../src/ui/Health";
import { initials } from "../src/ui/ServiceIcon";
import { platformOf } from "../src/platform";
import { darkFromOsTheme, luminance } from "../src/theme";

const T: Target[] = [
  { id: "servers", label: "Your servers", kind: "ssh", reachable: false, comingSoon: true },
  { id: "this-pc", label: "This PC", kind: "local", reachable: true },
];
const svc = (id: string, extra: Partial<InstalledService> = {}): InstalledService => ({ id, name: id, version: "1", state: "running", health: "healthy", memoryMb: 1, usedBy: [], depends: [], image: { ref: "r", digest: "d", signedBy: null }, settings: [], ...extra });
const ready = (m: Model = initial): Model => {
  let s = reduce(m, { type: "targets", load: { status: "ready", data: T } });
  s = reduce(s, { type: "installed", target: "this-pc", load: { status: "ready", data: [svc("a"), svc("b", { available: "2" })] } });
  return s;
};

describe("targets", () => {
  it("picks the first drivable, reachable target; never a coming-soon one", () => {
    expect(defaultTarget(T)).toBe("this-pc");
    const m = ready();
    expect(m.target).toBe("this-pc");
    expect(reduce(m, { type: "select-target", id: "servers" })).toBe(m);
  });
});

describe("lists", () => {
  it("ignores an answer for another target", () => {
    const m = ready();
    expect(reduce(m, { type: "installed", target: "other", load: { status: "ready", data: [] } })).toBe(m);
  });
  it("a failed reload keeps the list on screen", () => {
    const m = ready();
    expect(reduce(m, { type: "installed", target: "this-pc", load: { status: "error", error: "x" } }).installed.status).toBe("ready");
  });
  it("the open page closes when its service is gone", () => {
    let m = reduce(ready(), { type: "open-service", id: "b", tab: "logs" });
    expect([m.service, m.serviceTab]).toEqual(["b", "logs"]);
    m = reduce(m, { type: "installed", target: "this-pc", load: { status: "ready", data: [svc("a")] } });
    expect(m.service).toBeNull();
  });
});

describe("running and outcomes", () => {
  it("progress replaces the last outcome; done replaces the progress", () => {
    let m = reduce(ready(), { type: "done", d: { target: "this-pc", service: "a", op: "restart", ok: false, error: "x" } });
    m = reduce(m, { type: "progress", p: { target: "this-pc", service: "a", op: "update", step: "pull", text: "Downloading", percent: 20 } });
    expect(m.outcome.a).toBeUndefined();
    expect(catalogStateOf(m, "a")).toEqual({ kind: "working", text: "Downloading" });
    m = reduce(m, { type: "done", d: { target: "this-pc", service: "a", op: "update", ok: true } });
    expect(m.running.a).toBeUndefined();
    expect(m.outcome.a!.ok).toBe(true);
  });
  it("catalog state: install, installed with its update", () => {
    const m = ready();
    expect(catalogStateOf(m, "zzz")).toEqual({ kind: "install" });
    expect(catalogStateOf(m, "b")).toEqual({ kind: "installed", version: "1", update: "2" });
  });
});

describe("the plan sheet", () => {
  it("planning -> ready -> applying; applying only from ready", () => {
    const req = { op: "remove" as const, target: "this-pc", service: "a" };
    let m = reduce(ready(), { type: "sheet-applying" });
    expect(m.sheet).toBeNull();
    m = reduce(m, { type: "sheet-planning", req });
    m = reduce(m, { type: "sheet-applying" });
    expect(m.sheet!.status).toBe("planning");
    const planned = { plan: { op: "remove" as const, target: "this-pc", service: "a", serviceName: "a", changes: [], images: [], memory: { needMb: 0, freeMb: 1, fits: true }, warnings: [] }, planSha256: "h" };
    m = reduce(m, { type: "sheet-ready", planned });
    m = reduce(m, { type: "sheet-applying" });
    expect(m.sheet!.status).toBe("applying");
    m = reduce(m, { type: "sheet-error", error: "no" });
    expect(m.sheet).toMatchObject({ status: "error", error: "no", planned });
  });
  it("destructive verbs are red", () => {
    expect(allowLabel({ op: "remove", target: "t", service: "s", deleteData: true })).toEqual({ text: "Allow and delete data", destructive: true });
    expect(allowLabel({ op: "install", target: "t", service: "s" }).destructive).toBe(false);
  });
  it("engine codes stay out of the text", () => {
    expect(refusalText("plan-changed: Something changed.")).toBe("Something changed.");
    expect(refusalText("plain text")).toBe("plain text");
  });
});

describe("view helpers", () => {
  it("settings: only changed fields; a secret only when typed", () => {
    const st = [
      { key: "A", label: "A", value: "1" },
      { key: "S", label: "S", value: "", secret: true, set: true },
    ];
    expect(changedSettings(st, { A: "1", S: "" })).toEqual({});
    expect(changedSettings(st, { A: "2", S: "pw" })).toEqual({ A: "2", S: "pw" });
  });
  it("logs filter ignores case", () => {
    expect(filterLines([{ at: "", stream: "stdout", text: "GET /Admin" }, { at: "", stream: "stdout", text: "x" }], "admin")).toHaveLength(1);
  });
  it("health look", () => {
    expect(healthLook({ state: "running", health: "healthy" }).text).toBe("Healthy");
    expect(healthLook({ state: "running", health: "unhealthy" }).tone).toBe("amber");
    expect(healthLook({ state: "failed", health: "none" }).tone).toBe("red");
  });
  it("initials", () => {
    expect(initials("StarbaseCMS")).toBe("SC");
    expect(initials("Infantry runner")).toBe("IR");
    expect(initials("caddy")).toBe("Ca");
  });
  it("platform: phone by Android or a narrow window", () => {
    expect(platformOf(1200, "?platform=android")).toBe("phone");
    expect(platformOf(390, "")).toBe("phone");
    expect(platformOf(1024, "")).toBe("desktop");
    expect(platformOf(390, "?platform=desktop")).toBe("desktop");
  });
  it("theme: dark from the OS window background", () => {
    expect(luminance("#ffffff")).toBeCloseTo(1);
    expect(darkFromOsTheme({ bos: 1, event: "os_theme", tokens: { "--bos-win-bg": "#0e0f12" } })).toBe(true);
    expect(darkFromOsTheme({ bos: 1, event: "os_theme", tokens: { "--bos-win-bg": "#f4f5f7" } })).toBe(false);
    expect(darkFromOsTheme({ bos: 1, event: "other" })).toBeNull();
  });
});
