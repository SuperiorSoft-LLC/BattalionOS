// SPDX-License-Identifier: MPL-2.0
// KEYS-UI-1 (docs/signing-keys.md): the Signing keys section of Settings, in words for someone who never saw a terminal: the keys as
// facts, make / add / back up / remove, and the signatures release jobs wait for. The host checks the keystore passphrase on every
// backup, removal and Allow; what is typed here goes into that one call and is cleared.
import { FileSignature, KeyRound, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { Button, Chip, Field, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../kit";
import { createCheck, DEFAULT_MIN_CHARS, lockState, retryOnLocked } from "./keystore";
import { backupText, INTRO, isNoRight, keyErrorText, kindOf, KINDS, madeText, MAKE_NOTE, REMOVE_WARNING, suggestedKey, usedText, type KeyKind, type SigningKey, type SigningKeysApi, type SignRequest } from "./signingKeys";
import type { Keystore } from "./useKeystore";
import { formatSize } from "./users";

/** How often the page looks for new requests while it is open. */
const POLL_MS = 3000;

type Doing = { what: "make" | "add" } | { what: "backup" | "remove"; key: SigningKey } | null;

function Secret({ id, label, hint, value, set, fresh, disabled }: { id: string; label: string; hint?: string; value: string; set: (v: string) => void; fresh?: boolean; disabled?: boolean }) {
  return (
    <Field id={id} label={label} hint={hint}>
      <Input id={id} type="password" autoComplete={fresh ? "new-password" : "off"} value={value} disabled={disabled} onChange={(e) => set(e.target.value)} />
    </Field>
  );
}

function Warning({ children }: { children: ReactNode }) {
  return (
    <div role="note" className="flex gap-2 rounded-lg border border-warn/50 bg-warn/10 p-3 text-sm text-warn [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0">
      <TriangleAlert />
      <span>{children}</span>
    </div>
  );
}

/** One key, as facts. */
export function KeyCard({ k, busy, onBackup, onRemove }: { k: SigningKey; busy: boolean; onBackup: () => void; onRemove: () => void }) {
  const b = backupText(k);
  return (
    <li className="flex flex-col gap-2 rounded-lg border p-3 text-sm" data-signing-key={k.id}>
      <div className="flex flex-wrap items-center gap-2">
        <KeyRound className="size-4 shrink-0" />
        <span className="min-w-0 font-medium break-words">{k.name}</span>
        <Chip tone="neutral">{kindOf(k.kind).label}</Chip>
        <Chip tone={b.ok ? "green" : "amber"}>{b.ok ? "Backed up" : k.backup ? "Backup not found" : "No backup"}</Chip>
      </div>
      <p>{kindOf(k.kind).what}</p>
      <ul className="flex flex-col gap-0.5 text-xs text-muted-foreground">
        <li>Kept in your keystore on this computer</li>
        <li>{madeText(k)}</li>
        <li>{usedText(k)}</li>
        <li className="break-all" data-key-backup>{b.text}</li>
      </ul>
      <div className="flex flex-wrap gap-2">
        <Button size="sm" variant={b.ok ? "outline" : "default"} disabled={busy} onClick={onBackup} aria-label={`Make a backup of ${k.name}`}>Make a backup</Button>
        <Button size="sm" variant="ghost" disabled={busy} onClick={onRemove} aria-label={`Remove ${k.name}`}>Remove…</Button>
      </div>
    </li>
  );
}

/** A job asks for a signature: what would be signed, the key, the passphrase, and the two answers. */
export function RequestCard({ r, keys, busy, locked = false, onAllow, onRefuse }: { r: SignRequest; keys: SigningKey[]; busy: boolean; /** The keystore is locked: no key can be chosen. Saying no needs none. */ locked?: boolean; onAllow: (key: string, passphrase: string) => void; onRefuse: () => void }) {
  const [key, setKey] = useState("");
  const [pass, setPass] = useState("");
  const chosen = key || suggestedKey(r, keys);
  const can = keys.filter((k) => k.canSign);
  return (
    <li className="flex flex-col gap-3 rounded-lg border border-primary/50 bg-card p-3 text-sm" data-sign-request={r.rid}>
      <div className="flex items-center gap-2">
        <FileSignature className="size-4 shrink-0" />
        <span className="font-medium">Sign {r.name} {r.version}?</span>
      </div>
      <p>“{r.agent}” asks for your signature. It says this is {r.name}, version {r.version}. Allow it only if you are releasing this now. It gets the signature, never your key.</p>
      <ul className="flex flex-col gap-0.5 text-xs text-muted-foreground">
        <li className="break-all">File: {r.file} ({formatSize(r.size)})</li>
        <li className="break-all">Checksum (SHA-256): {r.sha256} (the file&apos;s fingerprint; it must match what your release shows)</li>
      </ul>
      {locked ? (
        <p className="text-sm text-muted-foreground">To allow it, unlock the keystore first.</p>
      ) : can.length === 0 ? (
        <Warning>You have no key here that can sign. Add or make one below first.</Warning>
      ) : (
        <Field id={`sign-key-${r.rid}`} label="Sign with">
          <Select value={chosen} onValueChange={setKey}>
            <SelectTrigger id={`sign-key-${r.rid}`} size="sm" aria-label="Sign with" className="w-full"><SelectValue placeholder="Choose a key" /></SelectTrigger>
            <SelectContent>{can.map((k) => <SelectItem key={k.id} value={k.id}>{k.name}</SelectItem>)}</SelectContent>
          </Select>
        </Field>
      )}
      <Secret id={`sign-pass-${r.rid}`} label="Your keystore passphrase" hint="Asked every time, so that only you can allow this." value={pass} set={setPass} disabled={busy || locked} />
      <div className="flex gap-2">
        <Button size="sm" disabled={busy || locked || !chosen || !pass} onClick={() => { const p = pass; setPass(""); onAllow(chosen, p); }} data-sign-allow>Allow</Button>
        <Button size="sm" variant="ghost" disabled={busy} onClick={onRefuse} data-sign-refuse>Don&apos;t allow</Button>
      </div>
    </li>
  );
}

/** Make a new key, or add one from a file. */
function NewKey({ what, busy, go, cancel }: { what: "make" | "add"; busy: boolean; go: (kind: KeyKind, name: string, password: string) => void; cancel: () => void }) {
  const [kind, setKind] = useState<KeyKind>("os");
  const [name, setName] = useState("");
  const [password, setPassword] = useState("");
  const add = what === "add";
  const kinds = add ? KINDS : KINDS.filter((k) => k.id !== "android");
  const called = name.trim() || (kind === "program" ? "" : kindOf(kind).label);
  return (
    <div className="flex flex-col gap-3 rounded-lg border p-3" data-key-form={what}>
      <Field id="key-kind" label="What is it for?" hint={kindOf(kind).what}>
        <Select value={kind} onValueChange={(v) => setKind(v as KeyKind)}>
          <SelectTrigger id="key-kind" size="sm" aria-label="What is it for?" className="w-56"><SelectValue /></SelectTrigger>
          <SelectContent>{kinds.map((k) => <SelectItem key={k.id} value={k.id}>{k.label}</SelectItem>)}</SelectContent>
        </Select>
      </Field>
      <Field id="key-name" label={kind === "program" ? "Name of the program" : "Name"}>
        <Input id="key-name" value={name} maxLength={60} placeholder={kind === "program" ? "For example the app's name" : kindOf(kind).label} disabled={busy} onChange={(e) => setName(e.target.value)} />
      </Field>
      {add && <Secret id="key-password" label="Password of the key file" hint="Leave it empty if the file has none. For a backup made here (.boskey), type the backup passphrase." value={password} set={setPassword} disabled={busy} />}
      {add && kind === "android" && <p className="text-xs text-muted-foreground">BattalionOS keeps an Android key and its password, but cannot check here that the password is right.</p>}
      {add ? <p className="text-xs text-muted-foreground">The file stays where it is. Once your key is here and backed up, you decide what happens to the old file.</p> : <Warning>{MAKE_NOTE}</Warning>}
      <div className="flex gap-2">
        {/* A backup carries its own name, so "add" asks for none. */}
        <Button size="sm" disabled={busy || (!called && !add)} onClick={() => { const p = password; setPassword(""); go(kind, called, p); }} data-key-go>{add ? "Choose the file…" : "Make the key"}</Button>
        <Button size="sm" variant="ghost" disabled={busy} onClick={cancel}>Cancel</Button>
      </div>
    </div>
  );
}

function BackupForm({ k, min, busy, go, cancel }: { k: SigningKey; min: number; busy: boolean; go: (passphrase: string, own: string) => void; cancel: () => void }) {
  const [own, setOwn] = useState("");
  const [again, setAgain] = useState("");
  const [pass, setPass] = useState("");
  const check = createCheck(own, again, min);
  return (
    <div role="group" aria-label={`Back up ${k.name}`} className="flex flex-col gap-3 rounded-lg border p-3" data-key-form="backup">
      <p className="text-sm">Make a backup of {k.name}. It is one file, locked with a passphrase you choose now. Keep it away from this computer, for example on a USB stick, and write the passphrase down somewhere safe: without it the backup cannot be opened.</p>
      <Secret id="backup-own" label="Passphrase for the backup" hint={`At least ${min} characters.`} value={own} set={setOwn} fresh disabled={busy} />
      <Secret id="backup-again" label="Type it again" value={again} set={setAgain} fresh disabled={busy} />
      {check.problem && <p className="text-xs text-danger" role="status">{check.problem}</p>}
      <Secret id="backup-pass" label="Your keystore passphrase" hint="To be sure it is you." value={pass} set={setPass} disabled={busy} />
      <div className="flex gap-2">
        <Button size="sm" disabled={busy || !check.ok || !pass} onClick={() => { const p = pass; setPass(""); go(p, own); }} data-key-go>Choose where to keep it…</Button>
        <Button size="sm" variant="ghost" disabled={busy} onClick={cancel}>Cancel</Button>
      </div>
    </div>
  );
}

/** The clear warning before a key goes. */
export function RemoveForm({ k, busy, go, cancel }: { k: SigningKey; busy: boolean; go: (passphrase: string) => void; cancel: () => void }) {
  const [pass, setPass] = useState("");
  return (
    <div role="alertdialog" aria-label={`Remove ${k.name}`} className="flex flex-col gap-3 rounded-lg border border-danger/50 p-3" data-key-form="remove">
      <Warning>
        Remove {k.name}? {REMOVE_WARNING} {backupText(k).ok ? "Your backup file will then be the only copy: keep it safe." : "There is no backup of it that we can see, and nobody can bring it back, us included. Make a backup first."}
      </Warning>
      <Secret id="remove-pass" label="Your keystore passphrase" hint="To be sure it is you." value={pass} set={setPass} disabled={busy} />
      <div className="flex gap-2">
        <Button size="sm" variant="destructive" disabled={busy || !pass} onClick={() => { const p = pass; setPass(""); go(p); }} data-key-go>Remove this key for good</Button>
        <Button size="sm" variant="ghost" disabled={busy} onClick={cancel}>Keep it</Button>
      </div>
    </div>
  );
}

export function SigningKeysSettings({ api, ks }: { api: SigningKeysApi; ks: Keystore }) {
  const [keys, setKeys] = useState<SigningKey[] | null>(null);
  const [requests, setRequests] = useState<SignRequest[]>([]);
  const [doing, setDoing] = useState<Doing>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const [noRight, setNoRight] = useState(false);
  const st = lockState(ks.status);
  const min = ks.status?.minPassphraseChars ?? DEFAULT_MIN_CHARS;

  const failed = useCallback((e: unknown) => (isNoRight(e) ? setNoRight(true) : setError(keyErrorText(e, min))), [min]);
  const loadRequests = useCallback(() => void api.requests().then(setRequests, (e) => isNoRight(e) && setNoRight(true)), [api]);
  const loadKeys = useCallback(() => void api.list().then(setKeys, failed), [api, failed]);

  useEffect(() => {
    if (st === "unlocked") loadKeys();
    else setKeys(null);
  }, [st, loadKeys]);
  useEffect(() => {
    loadRequests();
    const off = api.onRequest(loadRequests);
    const t = setInterval(loadRequests, POLL_MS);
    return () => (off(), clearInterval(t));
  }, [api, loadRequests]);

  /** Run one call (the unlock sheet opens when the keystore locked meanwhile); `said` is what to tell when it did something. */
  const run = <T,>(call: () => Promise<T>, said: (r: T) => string | null) => {
    setBusy(true);
    setError(null);
    setDone(null);
    retryOnLocked(call, ks.askUnlock)
      .then((r) => {
        const s = said(r);
        if (s) (setDone(s), setDoing(null));
      }, failed)
      .finally(() => (setBusy(false), st === "unlocked" && loadKeys(), loadRequests()));
  };

  if (noRight) return <p className="text-sm text-muted-foreground">Only the owner or an administrator of this computer can see the signing keys.</p>;
  return (
    <div className="flex flex-col gap-4" aria-label="Signing keys" data-signing-keys={st}>
      <p className="text-sm text-muted-foreground">{INTRO}</p>
      {requests.length > 0 && (
        <ul className="flex flex-col gap-3" aria-label="Waiting for your signature">
          {requests.map((r) => (
            <RequestCard key={r.rid} r={r} keys={keys ?? []} busy={busy} locked={st !== "unlocked"}
              onAllow={(key, passphrase) => run(() => api.allow({ rid: r.rid, key, sha256: r.sha256, passphrase }), () => `Signed ${r.name} ${r.version}.`)}
              onRefuse={() => run(() => api.refuse(r.rid), () => `${r.name} ${r.version} was not signed.`)} />
          ))}
        </ul>
      )}
      {st !== "unlocked" ? (
        <div className="flex flex-col items-start gap-2 text-sm">
          <p>{st === "none" ? "Your keys are kept in your keystore. Choose its passphrase first." : "Your keys are locked away. Unlock the keystore to see them."}</p>
          <Button size="sm" onClick={() => ks.open(st === "none" ? "create" : "unlock")} data-keys-unlock>{st === "none" ? "Create passphrase" : "Unlock"}</Button>
        </div>
      ) : keys === null ? (
        !error && <p className="text-sm text-muted-foreground" role="status">Reading…</p>
      ) : (
        <>
          {keys.length === 0 && <p className="text-sm">No signing keys yet.</p>}
          {keys.length > 0 && (
            <ul className="flex flex-col gap-3">
              {keys.map((k) => <KeyCard key={k.id} k={k} busy={busy} onBackup={() => (setError(null), setDoing({ what: "backup", key: k }))} onRemove={() => (setError(null), setDoing({ what: "remove", key: k }))} />)}
            </ul>
          )}
          {!doing && (
            <div className="flex flex-wrap gap-2">
              <Button size="sm" variant="outline" disabled={busy} onClick={() => (setError(null), setDoing({ what: "add" }))} data-key-add>Add a key from a file</Button>
              <Button size="sm" variant="outline" disabled={busy} onClick={() => (setError(null), setDoing({ what: "make" }))} data-key-make>Make a new key</Button>
            </div>
          )}
          {(doing?.what === "make" || doing?.what === "add") && (
            <NewKey key={doing.what} what={doing.what} busy={busy} cancel={() => setDoing(null)}
              go={(kind, name, password) => (doing.what === "make" ? run(() => api.make(kind, name), (k) => `${k.name} is ready. Make a backup of it now.`) : run(() => api.add(kind, name, password), (k) => k && `${k.name} is in your keystore now.`))} />
          )}
          {doing?.what === "backup" && (
            <BackupForm key={doing.key.id} k={doing.key} min={min} busy={busy} cancel={() => setDoing(null)}
              go={(passphrase, own) => run(() => api.backup(doing.key.id, passphrase, own), (k) => k && `Backup made and checked: ${k.backup?.path ?? ""}`)} />
          )}
          {doing?.what === "remove" && (
            <RemoveForm key={doing.key.id} k={doing.key} busy={busy} cancel={() => setDoing(null)}
              go={(passphrase) => run(() => api.remove(doing.key.id, passphrase), () => `${doing.key.name} was removed.`)} />
          )}
        </>
      )}
      {done && <p className="text-sm break-all" role="status" data-keys-done>{done}</p>}
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}
