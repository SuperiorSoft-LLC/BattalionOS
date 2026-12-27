// SPDX-License-Identifier: MPL-2.0
// KEYS-UI-2 (BattalionOS dev.6): a job asks for a signature and the person sees ONE pop-up about that request, over whatever they were
// doing (not the Settings page). One field: the keystore passphrase. Locked, that same passphrase unlocks and allows in one click.
// The key is chosen for them (the one named, or the only one); the picker shows only when there is a real choice. Nothing is greyed
// without a line saying what is missing; a wrong passphrase says so here.
import { FileSignature } from "lucide-react";
import { useCallback, useEffect, useState, type FormEvent } from "react";
import { Button, Field, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../kit";
import { PromptWindow } from "./PromptWindow";
import { lockState } from "./keystore";
import { isNoRight, keyErrorText, pickKey, signMissing, type SigningKey, type SigningKeysApi, type SignRequest } from "./signingKeys";
import type { Keystore } from "./useKeystore";
import { formatSize } from "./users";

const POLL_MS = 3000;

export function SignRequestDialog({ api, ks }: { api: SigningKeysApi; ks: Keystore }) {
  const [requests, setRequests] = useState<SignRequest[]>([]);
  const [keys, setKeys] = useState<SigningKey[] | null>(null);
  const [key, setKey] = useState("");
  const [pass, setPass] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const st = lockState(ks.status);
  const r = requests[0];

  const load = useCallback(() => void api.requests().then(setRequests, (e) => (isNoRight(e) ? setRequests([]) : undefined)), [api]);
  useEffect(() => {
    load();
    const off = api.onRequest(load);
    const t = setInterval(load, POLL_MS);
    return () => (off(), clearInterval(t));
  }, [api, load]);
  useEffect(() => {
    if (st === "unlocked" && r) void api.list().then(setKeys, () => setKeys(null));
    else setKeys(null);
  }, [st, r?.rid, api]); // eslint-disable-line react-hooks/exhaustive-deps

  if (!r) return null;
  const chosen = key || (keys ? pickKey(r, keys) : "");
  const missing = signMissing({ passphrase: pass, state: st, keys, chosen });
  const can = (keys ?? []).filter((k) => k.canSign);

  const allow = async (e?: FormEvent) => {
    e?.preventDefault();
    if (busy || (missing && missing.blocks)) return;
    setBusy(true);
    setError(null);
    const p = pass;
    try {
      if (st !== "unlocked") await ks.unlock(p, false);
      const list = keys ?? (await api.list());
      setKeys(list);
      const k = key || pickKey(r, list);
      if (!k) return setError(list.some((x) => x.canSign) ? "Choose which key to sign with." : "You have no key here that can sign. Add or make one in Settings > Signing keys.");
      await api.allow({ rid: r.rid, key: k, sha256: r.sha256, passphrase: p });
      setPass("");
      setKey("");
      load();
    } catch (err) {
      setError(keyErrorText(err));
      setPass("");
    } finally {
      setBusy(false);
    }
  };
  const refuse = () => {
    setBusy(true);
    setError(null);
    api.refuse(r.rid).then(() => (setPass(""), load()), (err) => setError(keyErrorText(err))).finally(() => setBusy(false));
  };

  return (
    <PromptWindow
      id={r.rid}
      title={`Sign ${r.name} ${r.version}?`}
      description={requests.length > 1 ? `Request 1 of ${requests.length}` : "A program asks for your signature"}
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" disabled={busy} onClick={refuse} data-sign-refuse>Don&apos;t allow</Button>
          <Button type="submit" form="sign-request-form" disabled={busy || !!missing?.blocks} data-sign-allow>{busy ? "Working…" : "Allow"}</Button>
        </div>
      }
    >
      <form id="sign-request-form" onSubmit={allow} className="flex flex-col gap-3 text-sm" data-sign-request={r.rid} data-sign-popup>
        <p className="flex items-start gap-2"><FileSignature className="mt-0.5 size-4 shrink-0" /><span>“{r.agent}” asks for your signature. It says this is {r.name}, version {r.version}. Allow it only if you are releasing this now. It gets the signature, never your key.</span></p>
        <ul className="flex flex-col gap-0.5 text-xs text-muted-foreground">
          <li className="break-all">File: {r.file} ({formatSize(r.size)})</li>
          <li className="break-all">Checksum (SHA-256): {r.sha256}</li>
        </ul>
        {can.length > 1 && !pickKey(r, can) && (
          <Field id="sign-key" label="Sign with">
            <Select value={chosen} onValueChange={setKey}>
              <SelectTrigger id="sign-key" size="sm" aria-label="Sign with" className="w-full"><SelectValue placeholder="Choose a key" /></SelectTrigger>
              <SelectContent>{can.map((k) => <SelectItem key={k.id} value={k.id}>{k.name}</SelectItem>)}</SelectContent>
            </Select>
          </Field>
        )}
        {st === "locked" && (
        <Field id="sign-pass" label="Your BattalionOS passphrase" hint="The keystore passphrase you chose in BattalionOS, not your Windows password.">
          <Input id="sign-pass" type="password" autoComplete="off" value={pass} disabled={busy} onChange={(e) => { setPass(e.target.value); setError(null); }} />
        </Field>
        )}
                {error ? <p className="text-sm text-danger" role="alert" data-sign-error>{error}</p> : missing ? <p className="text-xs text-muted-foreground" role="status" data-sign-missing>{missing.text}</p> : null}
      </form>
    </PromptWindow>
  );
}
