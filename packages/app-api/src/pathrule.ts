// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// REF-PATH-2: the OS's lexical path rules (battalion-fs `check_rel`, crates/battalion-fs/src/lib.rs) for the local backend,
// so a path the OS refuses is refused here too, with the same `bad_path` code. Both are checked against ONE case table,
// fixtures/path-cases.json (Rust: crates/battalion-host/tests/fs.rs; TS: test/pathcases.test.ts). Change both together.

/** The OS default of `fs.maxPathChars`. */
export const MAX_PATH_CHARS = 1024;

const RESERVED = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"];
const DIGITISH = new Set(["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "¹", "²", "³"]);

/** A Windows device name (`CON`, `nul.txt`, `COM1`, `lpt9.log`...), whatever the case, with or without an extension. */
export function deviceName(seg: string): boolean {
  const stem = (seg.split(".")[0] ?? "").replace(/\s+$/, "").replace(/[a-z]/g, (c) => c.toUpperCase());
  if (RESERVED.includes(stem)) return true;
  return (stem.startsWith("COM") || stem.startsWith("LPT")) && DIGITISH.has(stem.slice(3));
}

/** Why `path` is refused (the OS's message, code `bad_path`), or its segments. `""` is the root itself. */
export function checkRel(path: string, maxChars = MAX_PATH_CHARS): { segs: string[] } | { refused: string } {
  if ([...path].length > maxChars) return { refused: `longer than ${maxChars} characters (fs.maxPathChars)` };
  if (path === "") return { segs: [] };
  // Unicode Cc, as Rust's char::is_control.
  if (/[\u0000-\u001f\u007f-\u009f]/.test(path)) return { refused: "control characters" };
  if (path.startsWith("/") || path.startsWith("\\")) return { refused: "absolute paths are not allowed; paths are relative to the OS root" };
  if (path.includes(":")) return { refused: "':' (a drive or a stream) is not allowed" };
  if (path.includes("\\")) return { refused: "use '/' between names, not '\'" };
  const segs: string[] = [];
  for (const seg of path.split("/")) {
    if (seg === "") return { refused: "empty name (a doubled or trailing '/')" };
    if (seg === "." || seg === "..") return { refused: `'${seg}' is not allowed` };
    if (/[<>"|?*]/.test(seg)) return { refused: `'${seg}' holds a character Windows does not allow` };
    if (seg.endsWith(".") || seg.endsWith(" ")) return { refused: `'${seg}' ends with a dot or a space` };
    if (deviceName(seg)) return { refused: `'${seg}' is a device name` };
    segs.push(seg);
  }
  return { segs };
}
