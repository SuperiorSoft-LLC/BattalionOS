// SPDX-License-Identifier: MPL-2.0
// UR-8: the Users section of Settings: the people (owner first), add with a name and a role (the id is made from the name, so there
// is nothing else to type), change a role, remove (their data is kept unless the person ticks "Also delete their data"), and the
// switches for login and guest sign-in. A guest's data is wiped by the host at sign-out. Every call is gated by the host
// (`os.users.manage`); a refusal shows as the card's error.
import { useCallback, useEffect, useState } from "react";
import { Button, Chip, ConfirmBlock, Field, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from "../kit";
import { errText } from "./os";
import { ASSIGNABLE_ROLES, canEdit, canSetPassword, isOwner, roleChoices, signInSwitches, sortUsers, uniqueId, formatSize, type BackupRow, type UserRow, type UsersApi } from "./users";

export function UsersSettings({ api }: { api: UsersApi }) {
  const [rows, setRows] = useState<UserRow[] | null>(null);
  const [me, setMe] = useState("");
  const [login, setLogin] = useState(false);
  const [guest, setGuest] = useState<boolean | null>(null);
  const [server, setServer] = useState(false);
  const [name, setName] = useState("");
  const [role, setRole] = useState<string>("user");
  const [removing, setRemoving] = useState<UserRow | null>(null);
  const [wipe, setWipe] = useState(false);
  const [pwFor, setPwFor] = useState<UserRow | null>(null);
  const [pw, setPw] = useState("");
  const [backups, setBackups] = useState<BackupRow[]>([]);
  const [deleting, setDeleting] = useState<BackupRow | null>(null);
  const [error, setError] = useState<string | null>(null);
  const run = (p: Promise<unknown>) => p.then(() => (setError(null), load()), (e) => setError(errText(e)));
  const load = useCallback(() => {
    void api.list().then((r) => setRows(sortUsers(r)), (e) => setError(errText(e)));
    void api.backups().then(setBackups, () => {});
    void api.loginStatus().then((s) => (setLogin(s.enabled), setServer(s.alwaysSignIn === true), setMe(s.user), s.guestEnabled !== undefined && setGuest(s.guestEnabled)), () => {});
  }, [api]);
  useEffect(load, [load]);
  if (!rows) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const id = uniqueId(name, rows.map((r) => r.id));
  const switches = signInSwitches({ enabled: login, user: me, alwaysSignIn: server });
  const setPassword = () => {
    const u = pwFor, p = pw;
    if (!u || !p) return;
    setPw("");
    setPwFor(null);
    void run(api.setPassword(u.id, p));
  };
  const add = () => id && void run(api.add(id, name.trim(), role).then(() => setName("")));
  return (
    <div className="flex flex-col gap-4" aria-label="Users" data-users-settings>
      <ul className="flex flex-col gap-2" role="list">
        {rows.map((u) => (
          <li key={u.id} className="flex flex-wrap items-center justify-between gap-2 rounded-lg border p-2" data-user={u.id}>
            <span className="flex min-w-0 items-center gap-2 text-sm">
              <span className="truncate">{u.name}</span>
              {u.id === me && <Chip tone="neutral">You</Chip>}
              {isOwner(u) && <Chip tone="neutral">Owner</Chip>}
            </span>
            {canEdit(u, me) ? (
              <span className="flex shrink-0 items-center gap-1">
                <Select value={u.role} onValueChange={(v) => v !== u.role && void run(api.setRole(u.id, v))}>
                  <SelectTrigger size="sm" aria-label={`Role of ${u.name}`} className="w-28"><SelectValue /></SelectTrigger>
                  <SelectContent>{roleChoices(u.role).map((r) => <SelectItem key={r} value={r}>{r}</SelectItem>)}</SelectContent>
                </Select>
                {canSetPassword(u, me) && <Button size="sm" variant="outline" onClick={() => (setPw(""), setPwFor(u))} aria-label={`Set password of ${u.name}`} data-user-password>{u.hasPassword ? "Reset password" : "Set password"}</Button>}
                <Button size="sm" variant="outline" onClick={() => (setWipe(false), setRemoving(u))} aria-label={`Remove ${u.name}`} data-user-remove>Remove</Button>
              </span>
            ) : (
              !isOwner(u) && <Chip tone="neutral">{u.role}</Chip>
            )}
          </li>
        ))}
      </ul>
      {removing && (
        <ConfirmBlock label="Remove person" confirm="Remove" destructive onCancel={() => setRemoving(null)}
          onConfirm={() => { const u = removing; setRemoving(null); void run(api.remove(u.id, wipe)); }}
          text={<span className="flex flex-col gap-2">Remove {removing.name}? They can no longer sign in.
            <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={wipe} onChange={(e) => setWipe(e.target.checked)} data-user-wipe /> Also delete their data</label></span>} />
      )}
      {pwFor && (
        <ConfirmBlock label="Set password" confirm="Set password" onCancel={() => (setPw(""), setPwFor(null))}
          onConfirm={setPassword}
          text={<span className="flex flex-col gap-2">New password for {pwFor.name}. They use it at their next sign-in.
            <Input type="password" value={pw} aria-label="New password" autoComplete="new-password" autoFocus data-user-password-field onKeyDown={(e) => e.key === "Enter" && setPassword()} onChange={(e) => setPw(e.target.value)} /></span>} />
      )}
      <Field id="users-add" label="Add a person" hint="They sign in with their own name. An owner or admin sets their password with Set password on their row.">
        <div className="flex flex-wrap items-center gap-2">
          <Input id="users-add" value={name} placeholder="Name" aria-label="Name" className="w-40" onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && add()} />
          <Select value={role} onValueChange={setRole}>
            <SelectTrigger size="sm" aria-label="Role" className="w-28"><SelectValue /></SelectTrigger>
            <SelectContent>{ASSIGNABLE_ROLES.map((r) => <SelectItem key={r} value={r}>{r}</SelectItem>)}</SelectContent>
          </Select>
          <Button size="sm" disabled={!id} onClick={add} data-user-add>Add</Button>
        </div>
      </Field>
      {switches.login && <Field id="users-login" label="Ask for a sign-in" hint={server ? "Turn it on, then restart this server: until then anyone who opens its address is its owner." : "Off: the OS opens straight to the owner."}>
        <Switch id="users-login" checked={login} onCheckedChange={(on) => void api.setLogin(on).then((s) => (setLogin(s.enabled), setError(null)), (e) => setError(errText(e)))} aria-label="Ask for a sign-in" />
      </Field>}
      {switches.guests && <Field id="users-guest" label="Allow guests" hint="A guest signs in with no password; their data is deleted when they sign out.">
        <Switch id="users-guest" checked={guest === true} onCheckedChange={(on) => void api.setGuest(on).then((g) => (setGuest(g), setError(null)), (e) => setError(errText(e)))} aria-label="Allow guests" />
      </Field>}
      {backups.length > 0 && (
        <Field id="users-backups" label="Migration backups" hint="Copies made when your data moved to a per-person folder. Nothing deletes them for you.">
          <ul className="flex flex-col gap-2" role="list" id="users-backups">
            {backups.map((b) => (
              <li key={b.name} className="flex flex-wrap items-center justify-between gap-2 rounded-lg border p-2" data-backup={b.name}>
                <span className="min-w-0 truncate text-sm">{b.timestamp ? new Date(b.timestamp).toLocaleString() : b.name} · {formatSize(b.size)}</span>
                <Button size="sm" variant="outline" onClick={() => setDeleting(b)} aria-label={`Delete backup ${b.name}`} data-backup-delete>Delete</Button>
              </li>
            ))}
          </ul>
        </Field>
      )}
      {deleting && (
        <ConfirmBlock label="Delete backup" confirm="Delete" destructive onCancel={() => setDeleting(null)}
          onConfirm={() => { const b = deleting; setDeleting(null); void run(api.deleteBackup(b.name)); }}
          text={<span>Delete this backup ({formatSize(deleting.size)})? It cannot be restored afterwards.</span>} />
      )}
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}
