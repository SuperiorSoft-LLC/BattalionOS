// SPDX-License-Identifier: MPL-2.0
// SERVER-KIT-2: the Linux packages of a server kit's apps (kit-apps.json), gathered in one folder with a list of what they are.
//
//   node packaging/server/gather-kit-apps.mjs <out folder> <package.bosapp> ...
//
// One package per app. A page-only app (no `process` in its app.json: the Armory, Files) is the same on every platform, so the
// windows-x86_64 package the OS itself carries is taken as it is: the server gets the very app the desktop has, and nothing is built.
// An app with an engine (Services) needs its own linux-x86_64 package with that engine in it, built in its own repository.
// Writes <out>/<id>-<version>-linux-x86_64.bosapp and <out>/apps.json (file, sha256, and where each came from). No signature is taken
// over or made: release-kit.ps1 checks the hashes and signs.
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { inflateRawSync } from "node:zlib";

export const PLATFORM = "linux-x86_64";
export const LIST = "apps.json";
export const kitApps = () => JSON.parse(readFileSync(fileURLToPath(new URL("./kit-apps.json", import.meta.url)), "utf8")).apps;
export const sha256 = (b) => createHash("sha256").update(b).digest("hex");

/** The files of a .bosapp (a zip as templates/page-app/scripts/zip.mjs writes it), read by name. */
export function unzip(b) {
  let end = b.length - 22;
  while (end >= 0 && b.readUInt32LE(end) !== 0x06054b50) end--;
  if (end < 0) throw new Error("not a zip file");
  const files = new Map();
  for (let i = 0, at = b.readUInt32LE(end + 16); i < b.readUInt16LE(end + 10); i++) {
    if (b.readUInt32LE(at) !== 0x02014b50) throw new Error("a broken zip file");
    const [method, packed, name, extra, note, local] = [b.readUInt16LE(at + 10), b.readUInt32LE(at + 20), b.readUInt16LE(at + 28), b.readUInt16LE(at + 30), b.readUInt16LE(at + 32), b.readUInt32LE(at + 42)];
    files.set(b.toString("utf8", at + 46, at + 46 + name), () => {
      const from = local + 30 + b.readUInt16LE(local + 26) + b.readUInt16LE(local + 28);
      const data = b.subarray(from, from + packed);
      return method === 0 ? data : inflateRawSync(data);
    });
    at += 46 + name + extra + note;
  }
  return files;
}

/** What a package is, or why a server cannot use it. */
export function inspect(file) {
  const bytes = readFileSync(file);
  const named = /^(.+?)-(\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?)-(windows-x86_64|linux-x86_64)\.bosapp$/.exec(basename(file));
  const no = (why) => new Error(`${basename(file)}: ${why}`);
  if (!named) throw no("not named <id>-<version>-<platform>.bosapp");
  const files = unzip(bytes);
  if (!files.has("app.json")) throw no("no app.json");
  const m = JSON.parse(files.get("app.json")().toString("utf8"));
  if (m.id !== named[1] || m.version !== named[2]) throw no(`it holds ${m.id} ${m.version}`);
  if (m.process) {
    if (named[3] !== PLATFORM) throw no(`this app has an engine, so it needs its own ${PLATFORM} package`);
    const lib = m.process[PLATFORM]?.library;
    if (!lib || !files.has(lib)) throw no(`its ${PLATFORM} engine (${lib ?? "none named in app.json"}) is not in it`);
    const elf = files.get(lib)();
    // ELF, 64 bit, little endian, machine 62 (x86_64).
    if (elf.readUInt32BE(0) !== 0x7f454c46 || elf[4] !== 2 || elf.readUInt16LE(18) !== 62) throw no(`${lib} is not a ${PLATFORM} library`);
  }
  return { id: m.id, version: m.version, engine: !!m.process, bytes };
}

export function gather(out, packages, want = kitApps()) {
  const found = packages.map((p) => ({ ...inspect(p), from: resolve(p) }));
  for (const id of want) {
    const n = found.filter((f) => f.id === id).length;
    if (n !== 1) throw new Error(`expected one package of ${id}, found ${n}`);
  }
  const extra = found.filter((f) => !want.includes(f.id)).map((f) => f.id);
  if (extra.length) throw new Error(`not an app of a server kit (kit-apps.json): ${extra.join(", ")}`);
  if (existsSync(join(out, LIST))) throw new Error(`${out} holds a list already; give a new folder`);
  mkdirSync(out, { recursive: true });
  const apps = found.map(({ id, version, engine, bytes, from }) => {
    const file = `${id}-${version}-${PLATFORM}.bosapp`;
    writeFileSync(join(out, file), bytes);
    return { file, sha256: sha256(bytes), from, kind: engine ? "engine" : "page only: the same package on every platform" };
  });
  writeFileSync(join(out, LIST), `${JSON.stringify({ apps }, null, 2)}\n`);
  return apps;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [out, ...packages] = process.argv.slice(2);
  try {
    if (!out || !packages.length) throw new Error("usage: gather-kit-apps.mjs <out folder> <package.bosapp> ...");
    for (const a of gather(out, packages)) console.log(`${a.file}  ${a.sha256}  (${a.kind})`);
  } catch (e) {
    console.error(`gather-kit-apps: ${e.message}`);
    process.exit(1);
  }
}
