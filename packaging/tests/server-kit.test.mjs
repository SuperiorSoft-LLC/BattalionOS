// SPDX-License-Identifier: MPL-2.0
// SERVER-KIT-2: gathering a kit's apps, signing with a key that has a password, the feed entry, and publishing into a local repo.
//   node --test packaging/tests/server-kit.test.mjs
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { zip } from "../../templates/page-app/scripts/zip.mjs";
import { gather, inspect, sha256 } from "../server/gather-kit-apps.mjs";
import { openKey, signFiles } from "../server/os-key.mjs";
import { make } from "./throwaway-key.mjs";

const server = fileURLToPath(new URL("../server/", import.meta.url));
const PASSWORD = "only for this test";
const KEY = "linux-x86_64-server";
const json = (f) => JSON.parse(readFileSync(f, "utf8"));

function world() {
  const dir = mkdtempSync(join(tmpdir(), "bos-kit2-"));
  const k = make(PASSWORD);
  writeFileSync(join(dir, "os.key"), k.text);
  writeFileSync(join(dir, "tauri.conf.json"), JSON.stringify({ plugins: { updater: { pubkey: k.pubkey } } }));
  const run = (script, args, password = PASSWORD) => {
    const { BATTALION_UPDATER_KEY_PASSWORD: _, ...env } = process.env;
    const r = spawnSync(process.execPath, [join(server, script), ...args], { encoding: "utf8", env: password ? { ...env, BATTALION_UPDATER_KEY_PASSWORD: password } : env });
    assert.ok(!`${r.stdout}${r.stderr}`.includes(PASSWORD), "the password is never printed");
    return r;
  };
  return { dir, at: (...p) => join(dir, ...p), pubkey: k.pubkey, run };
}

const ELF = Buffer.alloc(64);
ELF.writeUInt32BE(0x7f454c46, 0);
ELF[4] = 2;
ELF.writeUInt16LE(62, 18);

/** A package of `id`; `engine`: the bytes of its Linux engine. */
function app(w, id, platform, { version = "1.2.0-dev.1", engine, manifest = {} } = {}) {
  const m = { id, version, ui: { entry: "ui/index.html" }, ...(engine ? { process: { "linux-x86_64": { library: "lib/e.so" } } } : {}), ...manifest };
  const files = [{ name: "app.json", data: Buffer.from(JSON.stringify(m)) }, { name: "ui/index.html", data: Buffer.from("<h1>hi</h1>") }];
  if (engine) files.push({ name: "lib/e.so", data: engine });
  const f = w.at(`${id}-${version}-${platform}.bosapp`);
  writeFileSync(f, zip(files, 0));
  return f;
}

test("a page-only app's Linux package is the one the desktop has; an app with an engine brings its own", () => {
  const w = world();
  const armory = app(w, "armory", "windows-x86_64");
  const files = app(w, "files", "windows-x86_64", { version: "0.2.2" });
  const services = app(w, "services", "linux-x86_64", { version: "0.5.2", engine: ELF });
  const got = gather(w.at("apps"), [armory, files, services]);
  assert.deepEqual(got.map((a) => a.file), ["armory-1.2.0-dev.1-linux-x86_64.bosapp", "files-0.2.2-linux-x86_64.bosapp", "services-0.5.2-linux-x86_64.bosapp"]);
  assert.deepEqual(readFileSync(w.at("apps", got[0].file)), readFileSync(armory));
  for (const a of json(w.at("apps", "apps.json")).apps) assert.equal(a.sha256, sha256(readFileSync(w.at("apps", a.file))));
  assert.throws(() => gather(w.at("apps"), [armory, files, services]), /holds a list already/);
});

test("a package a server cannot use is refused", () => {
  const w = world();
  const [armory, files] = [app(w, "armory", "windows-x86_64"), app(w, "files", "windows-x86_64")];
  const why = (f) => { try { inspect(f); return ""; } catch (e) { return e.message; } };
  assert.match(why(app(w, "services", "windows-x86_64", { engine: ELF })), /needs its own linux-x86_64 package/);
  assert.match(why(app(w, "services", "linux-x86_64", { engine: Buffer.from("MZ".padEnd(64)) })), /not a linux-x86_64 library/);
  assert.match(why(app(w, "services", "linux-x86_64", { manifest: { process: { "windows-x86_64": { library: "lib/e.dll" } } } })), /none named/);
  assert.match(why(app(w, "services", "linux-x86_64", { manifest: { version: "9.9.9" } })), /it holds services 9.9.9/);
  assert.throws(() => gather(w.at("a"), [armory, files]), /one package of services, found 0/);
  const services = app(w, "services", "linux-x86_64", { engine: ELF });
  assert.throws(() => gather(w.at("a"), [armory, files, services, app(w, "writer", "linux-x86_64")]), /not an app of a server kit.*writer/);
  assert.ok(!existsSync(w.at("a")));
});

test("the key opens with its password only, and only the trusted one signs", () => {
  const w = world();
  const conf = w.at("tauri.conf.json");
  assert.equal(w.run("os-key.mjs", [w.at("os.key"), conf]).status, 0);
  for (const password of ["wrong", null]) {
    const r = w.run("os-key.mjs", [w.at("os.key"), conf], password);
    assert.equal(r.status, 1);
    assert.match(r.stderr, /BATTALION_UPDATER_KEY_PASSWORD/);
  }
  writeFileSync(w.at("f"), "x");
  const other = make(PASSWORD);
  writeFileSync(w.at("other.key"), other.text);
  assert.match(w.run("os-key.mjs", [w.at("other.key"), conf, w.at("f")]).stderr, /not the key this BattalionOS trusts/);
  assert.ok(!existsSync(w.at("f.minisig")));
  assert.throws(() => signFiles(openKey(w.at("os.key"), { BATTALION_UPDATER_KEY_PASSWORD: PASSWORD }), other.pubkey, []));
});

/** What release-kit.ps1 leaves in its folder. */
function released(w, version, text = `kit ${version}`) {
  const d = w.at(`run-${version}`);
  const name = `bos-server-${version}-linux-x86_64.tar.gz`;
  mkdirSync(d, { recursive: true });
  writeFileSync(join(d, name), text);
  const r = w.run("feed-entry.mjs", [join(d, "latest.json"), join(d, name), w.at("os.key"), "--kit-json", join(d, "kit.json")]);
  assert.equal(r.status, 0, r.stderr);
  return { d, name };
}
/** The OS itself, as local-os-repo.ps1 publishes it. */
function offer(w, version) {
  const os = w.at("repo", "os");
  mkdirSync(join(os, version), { recursive: true });
  const feed = (base) => JSON.stringify({ version, notes: "n", platforms: { "windows-x86_64": { signature: "S", url: `${base}${version}/os.msi` } }, modules: [{ id: "notices" }] });
  writeFileSync(join(os, version, "os.msi"), "msi");
  writeFileSync(join(os, version, "latest.json"), feed(""));
  writeFileSync(join(os, "latest-http.json"), feed("http://127.0.0.1:18999/os/"));
  writeFileSync(join(os, "latest.json"), `﻿${feed("")}`);
  return os;
}

test("the feed entry names the hash and the size, also of a kit in a folder below the feed", () => {
  const w = world();
  const { d, name } = released(w, "0.3.0-dev.4");
  const e = json(join(d, "latest.json")).platforms[KEY];
  assert.deepEqual([e.url, e.size, e.sha256], [name, 15, sha256(readFileSync(join(d, name)))]);
  assert.equal(json(join(d, "kit.json")).sigs.signature, e.signature);
  const os = offer(w, "0.3.0-dev.4");
  writeFileSync(join(os, "0.3.0-dev.4", name), "x");
  writeFileSync(join(os, "latest.json"), readFileSync(join(os, "latest.json"), "utf8").slice(1));
  assert.equal(w.run("feed-entry.mjs", [join(os, "latest.json"), join(os, "0.3.0-dev.4", name), w.at("os.key")]).status, 0);
  assert.equal(json(join(os, "latest.json")).platforms[KEY].url, `0.3.0-dev.4/${name}`);
  assert.match(w.run("feed-entry.mjs", [join(d, "latest.json"), join(os, "0.3.0-dev.4", name), w.at("os.key")]).stderr, /beside the feed or below it/);
});

test("a kit is published beside its BattalionOS, and only the newest is kept", () => {
  const w = world();
  const conf = ["--conf", w.at("tauri.conf.json")];
  for (const v of ["0.3.0-dev.4", "0.3.0-dev.5"]) {
    const os = offer(w, v);
    const { d, name } = released(w, v);
    const r = w.run("publish-kit.mjs", [d, w.at("repo"), ...conf]);
    assert.equal(r.status, 0, r.stderr);
    const feed = json(join(os, "latest.json"));
    assert.equal(feed.platforms[KEY].url, `${v}/${name}`);
    assert.deepEqual([feed.platforms["windows-x86_64"].url, feed.modules, feed.notes], [`${v}/os.msi`, [{ id: "notices" }], "n"]);
    assert.equal(json(join(os, "latest-http.json")).platforms[KEY].url, `http://127.0.0.1:18999/os/${v}/${name}`);
    assert.equal(sha256(readFileSync(join(os, v, name))), feed.platforms[KEY].sha256);
  }
  const os = w.at("repo", "os");
  assert.deepEqual(readdirSync(join(os, "0.3.0-dev.4")).sort(), ["latest.json", "os.msi"]);
  assert.equal(json(join(os, "0.3.0-dev.4", "latest.json")).platforms[KEY], undefined);
  assert.deepEqual(readdirSync(join(os, "0.3.0-dev.5")).sort(), ["bos-server-0.3.0-dev.5-linux-x86_64.tar.gz", "latest.json", "os.msi"]);
});

test("nothing is published when anything is wrong", () => {
  const w = world();
  const os = offer(w, "0.3.0");
  const before = readFileSync(join(os, "latest.json"), "utf8");
  const no = (d, why, conf = w.at("tauri.conf.json")) => {
    const r = w.run("publish-kit.mjs", [d, w.at("repo"), "--conf", conf]);
    assert.equal(r.status, 1);
    assert.match(r.stderr, why);
    assert.equal(readFileSync(join(os, "latest.json"), "utf8"), before);
    assert.deepEqual(readdirSync(join(os, "0.3.0")).sort(), ["latest.json", "os.msi"]);
  };
  no(released(w, "0.3.1").d, /offers BattalionOS 0.3.0, the kit is 0.3.1: publish BattalionOS 0.3.1 first/);
  const { d, name } = released(w, "0.3.0");
  writeFileSync(w.at("other.json"), JSON.stringify({ plugins: { updater: { pubkey: make("x").pubkey } } }));
  no(d, /signed with another key/, w.at("other.json"));
  writeFileSync(join(d, name), "changed");
  no(d, /SHA-256/);
});
