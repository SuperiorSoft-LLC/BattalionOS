// SPDX-License-Identifier: MPL-2.0
// SERVER-KIT-1: "Add a server": what the form asks for before anything is sent, the server's identity shown to compare, the steps and
// the refusals of a job, the kit saved by hand, and that the password is sent only when it is the way to sign in.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AddServer, JobView } from "../src/AddServer";
import { allowKeyCommand, EMPTY_FORM, formProblem, kitText, startFields, stepsOf, validName, type ServerForm, type ServerJob, type ServerSetupState } from "../src/serverAdd";

const form = (over: Partial<ServerForm> = {}): ServerForm => ({ ...EMPTY_FORM, address: "203.0.113.5", domain: "os.example.com", ...over });
const state = (over: Partial<ServerSetupState> = {}): ServerSetupState => ({ keystore: "open", key: "ssh-ed25519 AAAA bos", kit: { version: "0.3.0", here: false, size: 27_300_000, olderThan: null }, note: null, job: null, busy: false, ...over });
const job = (over: Partial<ServerJob> = {}): ServerJob => ({ kind: "install", host: "203.0.113.5", port: 22, domain: "os.example.com", step: "sending", percent: 40, lines: [], running: true, canCancel: true, canPair: false, error: null, peer: null, saved: null, ...over });
const key = { address: "203.0.113.5", port: 22, algorithm: "ssh-ed25519", fingerprint: "SHA256:abc" };
const noop = async () => ({});
const sheet = (initial: Parameters<typeof AddServer>[0]["initial"]) => renderToStaticMarkup(h(AddServer, { call: noop, onPaired: () => {}, onClose: () => {}, initial }));

describe("the form", () => {
  it("says what is missing", () => {
    expect(formProblem(form(), state())).toBeNull();
    expect(formProblem(form(), state({ keystore: "locked" }))).toContain("Unlock your keystore");
    expect(formProblem(form(), state({ keystore: "none" }))).toContain("Create your keystore");
    expect(formProblem(form({ address: "a b" }), state())).toContain("address");
    expect(formProblem(form({ port: "0" }), state())).toContain("SSH port");
    expect(formProblem(form({ user: " " }), state())).toContain("user");
    expect(formProblem(form({ domain: "203.0.113.5" }), state())).toContain("cannot have a certificate");
    expect(formProblem(form({ signIn: "password" }), state())).toContain("password");
  });
  it("takes the names the desktop takes", () => {
    for (const d of ["os.example.com", "a-b.c1.io", "OS.Example.com "]) expect(validName(d), d).toBe(true);
    for (const d of ["", "localhost", "203.0.113.5", "a b.c", "a.b;reboot", "-a.b", ".a.b", "a..b", "a.b."]) expect(validName(d), d).toBe(false);
  });
  it("sends the password only when that is how to sign in", () => {
    expect(startFields(form({ signIn: "password", password: "x" }), key)).toMatchObject({ password: "x", fingerprint: "SHA256:abc", port: 22, domain: "os.example.com" });
    expect(startFields(form({ signIn: "agent", password: "x" }), key)).not.toHaveProperty("password");
  });
  it("shows this computer's key with the line that allows it, and cannot go on without a kit", () => {
    const html = sheet({ state: state(), form: form() });
    expect(html).toContain("ssh-ed25519 AAAA bos");
    expect(allowKeyCommand("K")).toContain("echo 'K' >> ~/.ssh/authorized_keys");
    expect(html).toContain("BattalionOS 0.3.0, from your update source");
    expect(html).not.toMatch(/<button[^>]*disabled=""[^>]*data-server-next/);
    const none = sheet({ state: state({ kit: null, note: "there is no server kit on this computer" }), form: form() });
    expect(none).toContain("there is no server kit on this computer");
    expect(none).toMatch(/<button[^>]*disabled=""[^>]*data-server-next|data-server-next[^>]*disabled=""/);
  });
  it("says how big the kit is, and when it is older than this computer (SERVER-KIT-2)", () => {
    const kit = { version: "0.3.0", here: false, size: 28_626_125, olderThan: null };
    expect(kitText(kit)).toBe("Server kit: BattalionOS 0.3.0, from your update source (27.3 MB).");
    expect(kitText({ ...kit, size: 0 })).toBe("Server kit: BattalionOS 0.3.0, from your update source.");
    const old = sheet({ state: state({ kit: { ...kit, olderThan: "0.3.1" } }), form: form() });
    expect(old).toContain("older than this computer&#x27;s BattalionOS 0.3.1");
    expect(old).toMatch(/text-warn[^>]*data-server-kit/);
    // An older kit still works.
    expect(old).not.toMatch(/<button[^>]*disabled=""[^>]*data-server-next/);
  });
  it("says before anything starts that the server needs a name with DNS and the internet", () => {
    const html = sheet({ state: state() });
    expect(html).toContain("set an A record with this server");
    expect(html).toContain("needs the internet, for Docker");
  });
  it("shows the identity to compare before the start", () => {
    const html = sheet({ state: state(), form: form(), key });
    expect(html).toContain("SHA256:abc");
    expect(html).toContain("ssh-keygen -lf");
    expect(html).toContain("https://os.example.com");
  });
});

describe("a job", () => {
  const states = (j: ServerJob) => stepsOf(j).map((s) => s.state).join(" ");
  it("shows where it is", () => {
    expect(states(job())).toBe("done done done now waiting waiting waiting");
    expect(states(job({ step: "installing", error: { code: "install", text: "x" }, running: false }))).toBe("done done done done done failed waiting");
    expect(states(job({ step: "done", running: false }))).toBe("done done done done done done done");
    expect(renderToStaticMarkup(h(JobView, { job: job() }))).toContain("Send the kit 40%");
  });
  it("can be cancelled only until the installer runs, and goes on when the sheet is closed", () => {
    expect(sheet({ state: state({ job: job() }) })).toContain("data-server-cancel");
    const html = sheet({ state: state({ job: job({ step: "installing", canCancel: false, lines: ["Docker is there"] }) }) });
    expect(html).not.toContain("data-server-cancel");
    expect(html).toContain("Close (it goes on)");
    expect(html).toContain("Docker is there");
  });
  it("pairs again when only that failed", () => {
    const j = job({ step: "pairing", running: false, canCancel: false, canPair: true, error: { code: "locked", text: "The server is installed, but pairing did not work" } });
    expect(sheet({ state: state({ job: j }) })).toContain("data-server-pair");
  });
  it("asks before a changed identity is forgotten", () => {
    const j = job({ step: "signing-in", running: false, error: { code: "host-key-changed", text: "another identity" } });
    const html = sheet({ state: state({ job: j }) });
    expect(html).toContain("I set this server up anew…");
    expect(html).not.toContain("data-server-forget");
  });
  it("gives the saved kit with its line", () => {
    const j = job({ kind: "save", step: "done", running: false, saved: { folder: "/x", file: "kit.tar.gz", command: "echo 'sha  kit.tar.gz' | sha256sum -c -" } });
    expect(sheet({ state: state({ job: j }) })).toContain("sha256sum -c -");
  });
});
