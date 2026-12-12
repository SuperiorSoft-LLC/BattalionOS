// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
// APP-API-1: typed errors. The OS answers a refused call with a message that ends in its stable code, `... [leaves_root]`
// (docs/commands.md). `toError` turns that message into one of these classes, so an app writes `if (e instanceof NotFoundError)`.

/** Every error of an OS call. `code` is the stable name (the schema's FsErrorCode / StoreErrorCode, or one of the client's). */
export class BosError extends Error {
  readonly code: string;
  readonly call: string;
  constructor(message: string, code: string, call: string) {
    super(message);
    this.name = "BosError";
    this.code = code;
    this.call = call;
  }
}

/** The app's app.json lacks the permission the call needs (the message names it, e.g. `files.read`). */
export class PermissionError extends BosError {
  readonly permission: string | null;
  constructor(message: string, call: string, permission: string | null) {
    super(message, "permission", call);
    this.name = "PermissionError";
    this.permission = permission;
  }
}
/** A path that would leave the OS root (`..`, an absolute path, a link out). */
export class LeavesRootError extends BosError {
  constructor(m: string, call: string) { super(m, "leaves_root", call); this.name = "LeavesRootError"; }
}
/** REF-PATH-1: a path the OS's path rules refuse (`..`, `.`, an absolute path, `\`, `:`, an empty name, a device name,
 * a character Windows does not allow, a name ending in a dot or a space, a control character, too long). */
export class BadPathError extends BosError {
  constructor(m: string, call: string) { super(m, "bad_path", call); this.name = "BadPathError"; }
}
export class NotFoundError extends BosError {
  constructor(m: string, call: string) { super(m, "not_found", call); this.name = "NotFoundError"; }
}
/** The name is taken (write with `overwrite: false`, mkdir, rename, copy). */
export class ExistsError extends BosError {
  constructor(m: string, call: string) { super(m, "exists", call); this.name = "ExistsError"; }
}
/** Over a limit the OS settings set (`fs.writeMaxBytes`, `store.maxBytes`, ...). */
export class TooLargeError extends BosError {
  constructor(m: string, call: string) { super(m, "too_large", call); this.name = "TooLargeError"; }
}
/** Wrong or missing arguments. */
export class BadArgsError extends BosError {
  constructor(m: string, call: string) { super(m, "bad_args", call); this.name = "BadArgsError"; }
}
/** The call is not served here (this device, this OS version, or the local backend). */
export class NotAvailableError extends BosError {
  constructor(m: string, call: string) { super(m, "not_available", call); this.name = "NotAvailableError"; }
}
/** FS-REMOTE-4: a file service refused the token (missing or wrong). */
export class UnauthorizedError extends BosError {
  constructor(m: string, call: string) { super(m, "unauthorized", call); this.name = "UnauthorizedError"; }
}
/** FS-REMOTE-4: a file service that cannot be reached (down, wrong url, or this page's origin not allowed). */
export class UnreachableError extends BosError {
  constructor(m: string, call: string) { super(m, "unreachable", call); this.name = "UnreachableError"; }
}
/** No answer from the OS in time. */
export class TimeoutError extends BosError {
  constructor(m: string, call: string) { super(m, "timeout", call); this.name = "TimeoutError"; }
}

/** REF-ERR-1: the one refusal the client backends (local, remote) throw: the message with its stable code appended,
 * `message [code]`, the same form the OS answers in, so `toError` reads both the same way. */
export class Refusal extends Error {
  constructor(message: string, code: string) {
    super(`${message} [${code}]`);
  }
}

const BY_CODE: Record<string, new (m: string, call: string) => BosError> = {
  leaves_root: LeavesRootError,
  bad_path: BadPathError,
  not_found: NotFoundError,
  exists: ExistsError,
  too_large: TooLargeError,
  bad_args: BadArgsError,
  unauthorized: UnauthorizedError,
  unreachable: UnreachableError,
};

/** The OS's refusal text for `call` as a typed error. REF-ERR-5: the stable `... [code]` suffix decides first; the English
 * text is only read for an older OS build whose refusal carries no code. */
export function toError(call: string, raw: unknown): BosError {
  if (raw instanceof BosError) return raw;
  const text = raw instanceof Error ? raw.message : typeof raw === "string" ? raw : "the OS refused the call";
  const m = /\s*\[([a-z_-]+)\]\s*$/.exec(text);
  if (m) {
    // OS-GAP-NET-1: the OS capabilities' codes are written with `-` (`bad-args`, `local-address`); the client's with `_`.
    const code = m[1]!.replace(/-/g, "_");
    const message = text.slice(0, m.index);
    if (code === "permission") return new PermissionError(message, call, PERMISSION_NAME.exec(message)?.[1] ?? null);
    if (code === "not_available") return new NotAvailableError(message, call);
    if (code === "timeout") return new TimeoutError(message, call);
    const Cls = BY_CODE[code];
    return Cls ? new Cls(message, call) : new BosError(message, code, call);
  }
  // The fallback for refusals without a code.
  const perm = PERMISSION_NAME.exec(text);
  if (perm) return new PermissionError(text, call, perm[1] ?? null);
  if (/not available|is not available to an app's page|not on a phone yet/.test(text)) return new NotAvailableError(text, call);
  if (/no answer from the OS/.test(text)) return new TimeoutError(text, call);
  return new BosError(text, "unknown", call);
}

const PERMISSION_NAME = /has no '([^']+)' permission/;
