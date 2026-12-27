// SPDX-License-Identifier: MPL-2.0
// CM-UI3: the keystore's two sheets in the one modal (AppDialog): first use "Create your BattalionOS passphrase" (the length rule from
// os.json, a strength hint, confirm, the can't-be-recovered warning) and "Unlock" (asked when an action found the vault locked; the
// action goes on after). The phone sibling is KeystoreSheet.phone.tsx; both share the bodies and the form logic below. Theme tokens
// only, so light and dark follow the OS theme.
import { KeyRound, Lock, TriangleAlert } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import { AppDialog, Button, Field, Input, RefusalBanner } from "../kit";
import { createCheck, DEFAULT_MIN_CHARS, LOST_WARNING, passphraseStrength, unlockReason, vaultErrorText } from "./keystore";
import type { Keystore } from "./useKeystore";

export type KeystoreSheetProps = { ks: Keystore };

/** The form state of either sheet: the fields, busy while the host derives the key (~0.5 s), and the error it answered. */
export function useVaultForm(kind: "create" | "unlock", ks: Keystore) {
  const min = ks.status?.minPassphraseChars ?? DEFAULT_MIN_CHARS;
  const [pass, setPass] = useState("");
  const [confirm, setConfirm] = useState("");
  // KEEP-OPEN-1: starts from the box as the person last left it; only the choice is remembered (by the host), never the passphrase.
  const [stayOpen, setStayOpen] = useState(ks.status?.stayOpenChoice === true);
  const open = ks.sheet !== null;
  const choice = ks.status?.stayOpenChoice === true;
  useEffect(() => { if (open) setStayOpen(choice); }, [open, choice]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const check = createCheck(pass, confirm, min);
  const ready = kind === "create" ? check.ok : pass.length > 0;
  const submit = (e?: FormEvent) => {
    e?.preventDefault();
    if (!ready || busy) return;
    setBusy(true);
    setError(null);
    (kind === "create" ? ks.create(pass) : ks.unlock(pass, stayOpen)).then(
      () => setBusy(false),
      (err) => {
        setBusy(false);
        setError(vaultErrorText(err, min));
        if (kind === "unlock") setPass("");
      },
    );
  };
  return { kind, min, stayOpen, setStayOpen, pass, setPass, confirm, setConfirm, busy, error, clearError: () => setError(null), check, ready, submit };
}
export type VaultForm = ReturnType<typeof useVaultForm>;

const FORM_ID = "keystore-form";

function StrengthHint({ pass }: { pass: string }) {
  const s = passphraseStrength(pass);
  const fill = { danger: "bg-danger", warn: "bg-warn", ok: "bg-ok" }[s.tone];
  return (
    <div className="flex items-center gap-2" data-strength={s.score} aria-live="polite">
      <div className="flex flex-1 gap-1" aria-hidden>
        {[1, 2, 3, 4].map((i) => (
          <span key={i} className={`h-1.5 flex-1 rounded-full ${pass && i <= Math.max(1, s.score) ? fill : "bg-muted"}`} />
        ))}
      </div>
      <span className="w-24 text-right text-xs text-muted-foreground">{pass ? s.label : ""}</span>
    </div>
  );
}

/** First use: a new passphrase twice, the rule, the strength hint and the warning. */
export function CreateBody({ f, why, line }: { f: VaultForm; why: string | null; line?: string }) {
  return (
    <div className="flex flex-col gap-4 text-sm" data-keystore-sheet="create">
      <form id={FORM_ID} onSubmit={f.submit} className="flex flex-col gap-4">
      <p className="flex items-start gap-2">
        <KeyRound className="mt-0.5 size-4 shrink-0" />
        <span>{line ?? (why ? unlockReason(why) : "BattalionOS keeps the keys and secrets of your apps in a keystore on this device, sealed by a passphrase only you know. Apps never see the passphrase.")}</span>
      </p>
      <Field id="ks-new" label="Passphrase" hint={`At least ${f.min} characters. A few unrelated words are easy to remember and hard to guess.`}>
        <Input id="ks-new" type="password" autoComplete="new-password" autoFocus value={f.pass} disabled={f.busy} onChange={(e) => { f.setPass(e.target.value); f.clearError(); }} aria-describedby="ks-strength" />
      </Field>
      <div id="ks-strength">
        <StrengthHint pass={f.pass} />
      </div>
      <Field id="ks-confirm" label="Type it again">
        <Input id="ks-confirm" type="password" autoComplete="new-password" value={f.confirm} disabled={f.busy} onChange={(e) => { f.setConfirm(e.target.value); f.clearError(); }} aria-invalid={!!f.check.problem && f.confirm.length > 0} />
      </Field>
      {f.check.problem && <p className="text-xs text-danger" role="status" data-create-problem>{f.check.problem}</p>}
      <div role="note" className="flex gap-2 rounded-lg border border-warn/50 bg-warn/10 p-3 text-warn [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0" data-lost-warning>
        <TriangleAlert />
        <span>{LOST_WARNING}</span>
      </div>
      {/* TODO(CM-UI3, Q1): "Remember on this device" (TPM latch) stays hidden until the owner decides. */}
      </form>
      {/* Outside the form: its Dismiss button must not submit it. */}
      {f.error && <RefusalBanner text={f.error} onDismiss={f.clearError} />}
    </div>
  );
}

/** Unlock: the one passphrase field, and why it was asked. */
export function UnlockBody({ f, why, line }: { f: VaultForm; why: string | null; line?: string }) {
  return (
    <div className="flex flex-col gap-4 text-sm" data-keystore-sheet="unlock">
      <form id={FORM_ID} onSubmit={f.submit} className="flex flex-col gap-4">
      <p className="flex items-start gap-2">
        <Lock className="mt-0.5 size-4 shrink-0" />
        <span>{line ?? unlockReason(why)}</span>
      </p>
      <Field id="ks-pass" label="Passphrase">
        <Input id="ks-pass" type="password" autoComplete="current-password" autoFocus value={f.pass} disabled={f.busy} onChange={(e) => { f.setPass(e.target.value); f.clearError(); }} />
      </Field>
      <label htmlFor="ks-stay-open" className="flex items-start gap-2 text-sm" data-keystore-stay-open>
        <input id="ks-stay-open" type="checkbox" className="mt-0.5 size-4 shrink-0" checked={f.stayOpen} disabled={f.busy} onChange={(e) => f.setStayOpen(e.target.checked)} />
        <span>
          Stay open until I lock it or close BattalionOS
          <span className="block text-xs text-muted-foreground">Checked: it does not lock itself when idle. Lock still locks it, and so does closing. Unchecked: it locks after the idle time in Settings.</span>
        </span>
      </label>
      </form>
      {/* Outside the form: its Dismiss button must not submit it. */}
      {f.error && <RefusalBanner text={f.error} onDismiss={f.clearError} />}
    </div>
  );
}

export function SheetButtons({ f, cancel, className }: { f: VaultForm; cancel: () => void; className?: string }) {
  return (
    <div className={className ?? "flex gap-2"}>
      <Button variant="ghost" disabled={f.busy} onClick={cancel} data-keystore-cancel>
        Cancel
      </Button>
      <Button type="submit" form={FORM_ID} disabled={!f.ready || f.busy} data-keystore-submit>
        {f.busy ? (f.kind === "create" ? "Creating…" : "Unlocking…") : f.kind === "create" ? "Create keystore" : "Unlock"}
      </Button>
    </div>
  );
}

export const sheetTitle = (kind: "create" | "unlock") => (kind === "create" ? "Create your BattalionOS passphrase" : "Unlock the keystore");

export function KeystoreSheet({ ks }: KeystoreSheetProps) {
  const kind = ks.sheet?.kind ?? "unlock";
  const f = useVaultForm(kind, ks);
  if (!ks.sheet) return null;
  return (
    <AppDialog open onOpenChange={(open) => !open && !f.busy && ks.cancel()} title={sheetTitle(kind)} description={kind === "create" ? "First use: seal your keys" : "Your keys are locked"} footer={<SheetButtons f={f} cancel={ks.cancel} />}>
      {kind === "create" ? <CreateBody f={f} why={ks.sheet.why} line={ks.sheet.line} /> : <UnlockBody f={f} why={ks.sheet.why} line={ks.sheet.line} />}
    </AppDialog>
  );
}
