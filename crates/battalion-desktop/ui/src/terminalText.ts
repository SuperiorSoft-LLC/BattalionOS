// SPDX-License-Identifier: MPL-2.0
// BOS-TERM-1: the pure parts of the terminal page (src/terminal.tsx): the bytes of an `os://term` chunk and the line it writes when
// the program ends.

/** The bytes of a base64 chunk (raw: a UTF-8 character or an escape sequence may be split between chunks; xterm joins them). */
export function fromBase64(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

/** What the terminal shows once the program ended; the window stays open until the person closes it. */
export function exitLine(code: number | null): string {
  const how = code === null ? "ended" : `exited with code ${code}`;
  return `\r\n\x1b[0m\x1b[90m[the program ${how}; close this window to dismiss it]\x1b[0m\r\n`;
}
