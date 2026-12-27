// SPDX-License-Identifier: MPL-2.0
// UR-8: Settings > Users: the people of etc/users.json as `os_users_list` gives them, and the rules the card applies before it
// calls `os_users_add` / `os_users_remove` / `os_users_set_role` / `os_guest_set` / `os_login_set`. The host enforces every rule
// again (rights, the owner, the last person who can manage users); these keep the card from offering what would be refused.

export interface UserRow { id: string; name: string; role: string; hasPassword: boolean }
/** `os_login_status`, what Settings reads of it. `alwaysSignIn`: a server, whose sign-in the host never turns off. */
export interface LoginStatus {
  enabled: boolean;
  user: string;
  guestEnabled?: boolean;
  alwaysSignIn?: boolean;
}

/** BUG-HUNT-2: the switches that can do something here. A server's sign-in stays on (the switch is there only to turn it back on in an
 *  older home), and it takes no guest over the network. */
export function signInSwitches(s: LoginStatus): { login: boolean; guests: boolean } {
  return { login: !s.alwaysSignIn || !s.enabled, guests: !s.alwaysSignIn };
}

export interface UsersApi {
  list(): Promise<UserRow[]>;
  add(id: string, name: string, role: string): Promise<UserRow>;
  /** Their data is kept unless `wipe`. */
  remove(id: string, wipe?: boolean): Promise<void>;
  setRole(id: string, role: string): Promise<void>;
  /** `os_users_password_set`: set or reset another person's password (UR-FIX-1). */
  setPassword(id: string, password: string): Promise<void>;
  /** Returns whether guest sign-in is now on. */
  setGuest(enabled: boolean): Promise<boolean>;
  /** `os_login_status`: login on/off and who is signed in; `guestEnabled` when the host reports it. */
  loginStatus(): Promise<LoginStatus>;
  setLogin(enabled: boolean): Promise<{ enabled: boolean }>;
  /** `os_users_backups_list`: the migration's backups, newest first. */
  backups(): Promise<BackupRow[]>;
  /** `os_users_backup_delete`: one backup by folder name. */
  deleteBackup(name: string): Promise<void>;
}
export interface BackupRow { name: string; timestamp: number; size: number }

/** "1.5 MB" for a byte count. */
export function formatSize(bytes: number): string {
  const u = ["B", "KB", "MB", "GB", "TB"];
  let n = bytes, i = 0;
  while (n >= 1024 && i < u.length - 1) (n /= 1024, i++);
  return `${i === 0 ? n : n.toFixed(1)} ${u[i]}`;
}

/** The roles a person can be given (never `owner`): the shipped ones; the host refuses a role etc/roles.json does not have. */
export const ASSIGNABLE_ROLES = ["admin", "user", "guest"] as const;

export const isOwner = (u: UserRow): boolean => u.role === "owner" || u.id === "owner";

/** A user id slug from a display name: lowercase letters, digits and dashes. Empty when nothing usable is left. */
export function slugFor(name: string): string {
  return name.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 32);
}

/** The id a new person gets: the name's slug, made unique with -2, -3, … against the people already there. */
export function uniqueId(name: string, taken: string[]): string {
  const base = slugFor(name);
  if (!base) return "";
  let id = base;
  for (let n = 2; taken.includes(id); n++) id = `${base}-${n}`;
  return id;
}

/** Roles for one row's picker: never `owner`; the person's current role stays listed even if it is not a shipped one. */
export const roleChoices = (current: string): string[] => (ASSIGNABLE_ROLES.includes(current as never) ? [...ASSIGNABLE_ROLES] : [...ASSIGNABLE_ROLES, current]);

/** Whether the row may be removed or have its role changed: never the owner's, and never the signed-in person's own row. */
export const canEdit = (u: UserRow, me: string): boolean => !isOwner(u) && u.id !== me;

/** Whether the row offers "Set password": anyone the card can edit except a guest (a guest signs in without a password). */
export const canSetPassword = (u: UserRow, me: string): boolean => canEdit(u, me) && u.role !== "guest";

/** Owner first, then by name. */
export const sortUsers = (rows: UserRow[]): UserRow[] => [...rows].sort((a, b) => Number(isOwner(b)) - Number(isOwner(a)) || a.name.localeCompare(b.name));
