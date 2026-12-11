// SPDX-License-Identifier: MPL-2.0
// UR-8: the Users section of Settings: the people (owner first), add with a name and a role (the id is made from the name, so there
// is nothing else to type), change a role, remove (their data is kept unless the person ticks "Also delete their data"), and the
// switches for login and guest sign-in. A guest's data is wiped by the host at sign-out. Every call is gated by the host
// (`os.users.manage`); a refusal shows as the card's error.
import { useCallback, useEffect, useState } from "react";
import { Button, Chip, ConfirmBlock, Field, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from "../kit";
import { ASSIGNABLE_ROLES, canEdit, isOwner, roleChoices, sortUsers, uniqueId, type UserRow, type UsersApi } from "./users";

export function UsersSettings({ api }: { api: UsersApi }) {
  const [rows, setRows] = useState<UserRow[] | null>(null);
  const [me, setMe] = useState("");
  const [login, setLogin] = useState(false);
  const [guest, setGuest] = useState<boolean | null>(null);
  const [name, setName] = useState("");
  const [role, setRole] = useState<string>("user");
  const [removing, setRemoving] = useState<UserRow | null>(null);
  const [wipe, setWipe] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = (p: Promise<unknown>) => p.then(() => (setError(null), load()), (e) => setError(String(e)));
  const load = useCallback(() => {
    void api.list().then((r) => setRows(sortUsers(r)), (e) => setError(String(e)));
    void api.loginStatus().then((s) => (setLogin(s.enabled), setMe(s.user), s.guestEnabled !== undefined && setGuest(s.guestEnabled)), () => {});
  }, [api]);
  useEffect(load, [load]);
  if (!rows) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const id = uniqueId(name, rows.map((r) => r.id));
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
      <Field id="users-add" label="Add a person" hint="They sign in with their own name; set their password at first sign-in.">
        <div className="flex flex-wrap items-center gap-2">
          <Input id="users-add" value={name} placeholder="Name" aria-label="Name" className="w-40" onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && add()} />
          <Select value={role} onValueChange={setRole}>
            <SelectTrigger size="sm" aria-label="Role" className="w-28"><SelectValue /></SelectTrigger>
            <SelectContent>{ASSIGNABLE_ROLES.map((r) => <SelectItem key={r} value={r}>{r}</SelectItem>)}</SelectContent>
          </Select>
          <Button size="sm" disabled={!id} onClick={add} data-user-add>Add</Button>
        </div>
      </Field>
      <Field id="users-login" label="Ask for a sign-in" hint="Off: the OS opens straight to the owner.">
        <Switch id="users-login" checked={login} onCheckedChange={(on) => void api.setLogin(on).then((s) => (setLogin(s.enabled), setError(null)), (e) => setError(String(e)))} aria-label="Ask for a sign-in" />
      </Field>
      <Field id="users-guest" label="Allow guests" hint="A guest signs in with no password; their data is deleted when they sign out.">
        <Switch id="users-guest" checked={guest === true} onCheckedChange={(on) => void api.setGuest(on).then((g) => (setGuest(g), setError(null)), (e) => setError(String(e)))} aria-label="Allow guests" />
      </Field>
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}
